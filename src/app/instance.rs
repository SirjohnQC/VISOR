//! One VISOR per user session. Two would fight over the same camera, the
//! same monitor and the same config file.
//!
//! The marker is a named auto-reset event rather than a mutex, because the
//! same object then carries the second launch's request: it sets the event,
//! and the running VISOR opens its tuning window, so starting VISOR again
//! shows it instead of doing nothing visible.

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0,
};
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};
use windows::core::HSTRING;

/// `Local\`: one per logon session, so two users on one PC each get theirs.
pub const INSTANCE_NAME: &str = r"Local\VISOR-single-instance";

/// What claiming the instance found.
pub enum Claim {
    /// This is the only VISOR. Keep it alive for the whole run.
    First(Instance),
    /// Another VISOR runs, and has been asked to show its window.
    AlreadyRunning,
    /// The marker could not be made. Run anyway: a second VISOR is a lesser
    /// harm than none.
    Unknown,
}

pub struct Instance(HANDLE);

// SAFETY: an event handle may be used from any thread.
unsafe impl Send for Instance {}

impl Instance {
    /// Whether a second launch asked for the window since the last call.
    pub fn show_requested(&self) -> bool {
        // SAFETY: a valid event handle owned by `self`; zero timeout.
        unsafe { WaitForSingleObject(self.0, 0) == WAIT_OBJECT_0 }
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        // SAFETY: the handle was created by `claim` and is closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

pub fn claim() -> Claim {
    // SAFETY: an unnamed-security, auto-reset, initially clear event; the
    // name outlives the call.
    let made = unsafe { CreateEventW(None, false, false, &HSTRING::from(INSTANCE_NAME)) };
    let Ok(handle) = made else {
        return Claim::Unknown;
    };
    // SAFETY: read straight after the call that set it.
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        // SAFETY: the handle refers to the running VISOR's event. This launch
        // came from the user, so it may hand its right to take the
        // foreground on: without that the window would open behind others.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(
                windows::Win32::UI::WindowsAndMessaging::ASFW_ANY,
            );
            let _ = SetEvent(handle);
            let _ = CloseHandle(handle);
        }
        return Claim::AlreadyRunning;
    }
    Claim::First(Instance(handle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_is_per_session() {
        assert!(INSTANCE_NAME.starts_with(r"Local\"));
        assert!(
            !INSTANCE_NAME[6..].contains('\\'),
            "one name, no namespaces"
        );
    }
}
