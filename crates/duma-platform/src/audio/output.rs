//! Follow output changes during dictation and undo only successful mute writes.
use std::ptr::{NonNull, null};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use objc2_core_audio::{
    AudioObjectGetPropertyData, AudioObjectPropertyAddress, AudioObjectSetPropertyData,
    kAudioDevicePropertyMute, kAudioHardwarePropertyDefaultOutputDevice,
    kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeGlobal,
    kAudioObjectPropertyScopeOutput, kAudioObjectSystemObject,
};

const OUTPUT: AudioObjectPropertyAddress = AudioObjectPropertyAddress {
    mSelector: kAudioHardwarePropertyDefaultOutputDevice,
    mScope: kAudioObjectPropertyScopeGlobal,
    mElement: kAudioObjectPropertyElementMain,
};
const MUTE: AudioObjectPropertyAddress = AudioObjectPropertyAddress {
    mSelector: kAudioDevicePropertyMute,
    mScope: kAudioObjectPropertyScopeOutput,
    mElement: kAudioObjectPropertyElementMain,
};

fn read(device: u32, address: AudioObjectPropertyAddress) -> Option<u32> {
    let mut value = 0_u32;
    let mut size = 4;
    // SAFETY: Both properties return a single UInt32 and take no qualifier.
    let status = unsafe {
        AudioObjectGetPropertyData(
            device,
            NonNull::from(&address),
            0,
            null(),
            NonNull::from(&mut size),
            NonNull::from(&mut value).cast(),
        )
    };
    (status == 0 && size == 4).then_some(value)
}

fn set_mute(device: u32, value: u32) -> i32 {
    // SAFETY: Core Audio reads the live UInt32 only during this call.
    unsafe {
        AudioObjectSetPropertyData(
            device,
            NonNull::from(&MUTE),
            0,
            null(),
            4,
            NonNull::from(&value).cast(),
        )
    }
}

// A headset can change profiles after capture starts, or the user may
// switch outputs mid-sentence. Keep track of the devices we actually muted.
#[derive(Default)]
struct Muted {
    devices: Vec<u32>,
    failed: Option<u32>,
}

impl Muted {
    fn observe(&mut self, device: u32, muted: Option<u32>, mute: impl FnOnce() -> i32) {
        // A route can be temporarily unreadable during a profile change. Keep
        // trying, but report a continuous failure only once.
        let write = (muted == Some(0)).then(mute);
        if muted.is_none() || write.is_some_and(|status| status != 0) {
            if self.failed != Some(device) {
                log::warn!(
                    "output mute unavailable on device {device}: read={muted:?}, write={write:?}"
                );
            }
            self.failed = Some(device);
            return;
        }
        self.failed = None;
        if write == Some(0) && !self.devices.contains(&device) {
            self.devices.push(device);
        }
    }

    fn refresh(&mut self) {
        if let Some(device) = read(kAudioObjectSystemObject.cast_unsigned(), OUTPUT) {
            self.observe(device, read(device, MUTE), || set_mute(device, 1));
        }
    }
}

impl Drop for Muted {
    fn drop(&mut self) {
        for &device in &self.devices {
            let status = set_mute(device, 0);
            if status != 0 {
                log::warn!("restoring output on device {device} failed: {status}");
            }
        }
    }
}

struct Monitor {
    stop: mpsc::Sender<()>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Drop for Monitor {
    fn drop(&mut self) {
        // Don't let a late restore unmute the next recording.
        let _ = self.stop.send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Hold from before microphone open until just before input device close.
#[must_use]
pub fn mute_output() -> impl Drop {
    let mut muted = Muted::default();
    muted.refresh();
    let (stop, rx) = mpsc::channel();
    let worker = thread::Builder::new()
        .name("duma-output".into())
        .spawn(move || {
            // Only active while recording. Keep Core Audio calls off the capture thread.
            while let Err(mpsc::RecvTimeoutError::Timeout) =
                rx.recv_timeout(Duration::from_millis(75))
            {
                muted.refresh();
            }
        })
        .inspect_err(|e| log::warn!("couldn't monitor output changes: {e}"))
        .ok();
    Monitor { stop, worker }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_successful_mutes_are_owned_across_route_changes() {
        // Never run the hardware restore for synthetic device IDs, even on panic.
        let mut muted = std::mem::ManuallyDrop::new(Muted::default());
        muted.observe(10, Some(0), || 0);
        muted.observe(10, Some(1), || unreachable!());
        muted.observe(20, Some(1), || unreachable!());
        muted.observe(30, None, || unreachable!());
        assert_eq!(muted.failed, Some(30));
        muted.observe(40, Some(0), || -2);
        assert_eq!(muted.failed, Some(40));
        muted.observe(50, Some(0), || 0);
        // A profile reset may clear mute without changing the device ID.
        let mut reset = false;
        muted.observe(50, Some(0), || {
            reset = true;
            0
        });
        assert!(reset);
        assert_eq!(muted.failed, None);
        assert_eq!(std::mem::take(&mut muted.devices), [10, 50]);
    }

    #[test]
    #[ignore = "briefly mutes the Mac's real output device"]
    fn output_mutes_only_for_the_recording() {
        let device = read(kAudioObjectSystemObject.cast_unsigned(), OUTPUT).unwrap();
        let original = read(device, MUTE).unwrap();
        {
            let _guard = mute_output();
            std::thread::sleep(std::time::Duration::from_millis(80));
            assert_eq!(read(device, MUTE), Some(1));
        }
        std::thread::sleep(std::time::Duration::from_millis(80));
        assert_eq!(read(device, MUTE), Some(original));
        println!("Restored original mute state {original} on device {device}");
    }
}
