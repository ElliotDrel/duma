//! Mute only the output device Duma found audible when recording began.
use std::ptr::{NonNull, null};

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

fn set_mute(device: u32, value: u32) -> bool {
    // SAFETY: Core Audio reads the live UInt32 only during this call.
    let status = unsafe {
        AudioObjectSetPropertyData(
            device,
            NonNull::from(&MUTE),
            0,
            null(),
            4,
            NonNull::from(&value).cast(),
        )
    };
    if status != 0 {
        log::warn!("setting output mute to {value} failed on device {device}: {status}");
    }
    status == 0
}

struct Muted(u32);

impl Drop for Muted {
    fn drop(&mut self) {
        set_mute(self.0, 0);
    }
}

/// Release this guard when the mic stops, before transcription or paste.
#[must_use]
pub fn mute_output() -> Option<impl Drop> {
    let device = read(kAudioObjectSystemObject.cast_unsigned(), OUTPUT)?;
    (read(device, MUTE) == Some(0) && set_mute(device, 1)).then(|| Muted(device))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "briefly mutes the Mac's real output device"]
    fn output_mutes_only_for_the_recording() {
        let device = read(kAudioObjectSystemObject.cast_unsigned(), OUTPUT).unwrap();
        let original = read(device, MUTE).unwrap();
        {
            let guard = mute_output();
            std::thread::sleep(std::time::Duration::from_millis(80));
            assert_eq!(guard.is_some(), original == 0);
            assert_eq!(read(device, MUTE), Some(1));
            assert!(mute_output().is_none());
            assert_eq!(read(device, MUTE), Some(1));
        }
        std::thread::sleep(std::time::Duration::from_millis(80));
        assert_eq!(read(device, MUTE), Some(original));
        println!("Restored original mute state {original} on device {device}");
    }
}
