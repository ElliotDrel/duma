//! The system processes a short Globe tap separately from the keyboard event tap.
//! Change the live action only while Duma owns Fn. Preserve an unset preference.
use core_foundation::{base::TCFType, number::CFNumber, string::CFString};
use core_foundation_sys::preferences::{
    CFPreferencesAppSynchronize, CFPreferencesGetAppIntegerValue, CFPreferencesSetAppValue,
};
use std::sync::Mutex;

const SYSTEM: &str = "com.apple.HIToolbox";
const ACTION: &str = "AppleFnUsageType";
const DUMA: &str = "app.duma.desktop";
const RESTORE: &str = "RestoreGlobeAction";
const UNSET: i32 = -1;
const EMOJI: i32 = 2;
static OWNS_FN: Mutex<bool> = Mutex::new(false);

// HIToolbox exports these on this Mac. Writing defaults alone leaves the old
// action active in the current login session.
#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn TISGetFnUsageType() -> i32;
    fn TISUpdateFnUsageType(action: i32);
}

fn current() -> i32 {
    // SAFETY: This reads the current user's keyboard action without arguments.
    unsafe { TISGetFnUsageType() }
}

fn read(domain: &str, key: &str) -> Option<i32> {
    let domain = CFString::new(domain);
    let key = CFString::new(key);
    let mut valid = 0;
    // SAFETY: The domain is a live CFString.
    unsafe { CFPreferencesAppSynchronize(domain.as_concrete_TypeRef()) };
    // SAFETY: Both strings and the output Boolean live through this call.
    let n = unsafe {
        CFPreferencesGetAppIntegerValue(
            key.as_concrete_TypeRef(),
            domain.as_concrete_TypeRef(),
            &raw mut valid,
        )
    };
    (valid != 0).then(|| i32::try_from(n).ok()).flatten()
}

fn save(domain: &str, key: &str, value: Option<i32>) -> bool {
    let domain = CFString::new(domain);
    let key = CFString::new(key);
    let number = value.map(CFNumber::from);
    // SAFETY: All objects stay alive for the call. A null value deletes the key.
    unsafe {
        CFPreferencesSetAppValue(
            key.as_concrete_TypeRef(),
            number
                .as_ref()
                .map_or(std::ptr::null(), TCFType::as_CFTypeRef),
            domain.as_concrete_TypeRef(),
        );
    }
    // SAFETY: The domain is a live CFString.
    unsafe { CFPreferencesAppSynchronize(domain.as_concrete_TypeRef()) != 0 }
}

/// Reserve the Globe key once, even as Duma switches between idle and recording.
pub fn acquire() {
    let Ok(mut active) = OWNS_FN.lock() else {
        return;
    };
    if std::mem::replace(&mut *active, true) || current() != EMOJI {
        return;
    }
    let old = read(SYSTEM, ACTION).unwrap_or(UNSET);
    if !matches!(old, EMOJI | UNSET) || !save(DUMA, RESTORE, Some(old)) {
        log::warn!("could not preserve the Globe action");
        return;
    }
    // SAFETY: Zero is HIToolbox's Do Nothing action.
    unsafe { TISUpdateFnUsageType(0) };
    if current() != 0 {
        log::warn!("could not suspend the Globe emoji action");
    }
}

/// Never overwrite a manual change made while Duma was open.
pub fn release() {
    if let Ok(mut active) = OWNS_FN.lock()
        && std::mem::take(&mut *active)
    {
        restore();
    }
}

/// Also called on startup if a previous process exited without cleanup.
pub fn restore() {
    let Some(old @ (EMOJI | UNSET)) = read(DUMA, RESTORE) else {
        return;
    };
    if current() == 0 && read(SYSTEM, ACTION) == Some(0) {
        // SAFETY: Only the original emoji action can be restored here.
        unsafe { TISUpdateFnUsageType(EMOJI) };
        if current() != EMOJI {
            log::warn!("could not restore Globe");
            return;
        }
        if old == UNSET && read(SYSTEM, ACTION) == Some(EMOJI) {
            save(SYSTEM, ACTION, None);
        }
    }
    save(DUMA, RESTORE, None);
}

#[test]
#[ignore = "temporarily changes the real Globe action on this Mac"]
fn globe_round_trip() {
    assert_eq!(current(), EMOJI);
    assert_eq!(read(DUMA, RESTORE), None);
    let before = read(SYSTEM, ACTION);
    acquire();
    let during = current();
    acquire();
    release();
    assert_eq!(during, 0);
    assert_eq!(current(), EMOJI);
    assert_eq!(read(SYSTEM, ACTION), before);
    assert_eq!(read(DUMA, RESTORE), None);
}
