//! Whether Windows has the display on, and how long to keep waking it.
//!
//! A wake command returning is not a wake. On the LED test monitor the
//! display-on broadcast started the panel waking and then let it fall back
//! asleep, and a DDC power-on was ignored outright. So every wake is checked
//! against what Windows reports, and resent until it holds or VISOR gives up.
//!
//! Windows reports the display state through `GUID_CONSOLE_DISPLAY_STATE`
//! power-setting notifications. They need no DDC traffic, which matters: DDC
//! polling while that monitor was in standby hung it until it was unplugged.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM};
use windows::Win32::System::Power::{POWERBROADCAST_SETTING, RegisterPowerSettingNotification};
use windows::Win32::UI::WindowsAndMessaging::DEVICE_NOTIFY_WINDOW_HANDLE;
use windows::core::GUID;

/// `GUID_CONSOLE_DISPLAY_STATE`, written out so this module needs no extra
/// `windows` feature for one constant.
const CONSOLE_DISPLAY_STATE: GUID = GUID::from_u128(0x6fe69556_704a_47a0_8f24_c28d936fda47);

/// No notification has arrived yet. Windows sends the current state as soon
/// as a window registers, so this only lasts until then.
const UNKNOWN: u8 = u8::MAX;

/// The notification number in the high bits, and in the low byte the state:
/// 0 off, 1 on, 2 dimmed (Windows' own dimming, which still counts as on).
/// Published together so the engine thread reads a matching pair.
static DISPLAY_REPORT: AtomicU64 = AtomicU64::new(UNKNOWN as u64);

/// One display-state notification: whether it said on, and its number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Report {
    pub on: bool,
    pub seq: u32,
}

/// Ask Windows to tell `hwnd` whenever the display turns on or off.
pub fn register(hwnd: HWND) {
    // SAFETY: `hwnd` is a live window owned by this thread, and the GUID is a
    // constant that outlives the call.
    let result = unsafe {
        RegisterPowerSettingNotification(
            HANDLE(hwnd.0),
            &CONSOLE_DISPLAY_STATE,
            DEVICE_NOTIFY_WINDOW_HANDLE,
        )
    };
    if let Err(e) = result {
        tracing::warn!(error = %e, "cannot watch the display state; wakes go unconfirmed");
    }
}

/// Handle a `PBT_POWERSETTINGCHANGE`.
///
/// # Safety
/// `lparam` must be the `POWERBROADCAST_SETTING` pointer Windows passed with
/// that message.
pub unsafe fn on_power_setting(lparam: LPARAM) {
    // SAFETY: the caller passes the pointer Windows supplied, valid for the
    // duration of the message.
    let Some(s) = (unsafe { (lparam.0 as *const POWERBROADCAST_SETTING).as_ref() }) else {
        return;
    };
    if s.PowerSetting == CONSOLE_DISPLAY_STATE && s.DataLength >= 1 {
        let seq = ((DISPLAY_REPORT.load(Ordering::Relaxed) >> 8) as u32).wrapping_add(1);
        DISPLAY_REPORT.store(
            (u64::from(seq) << 8) | u64::from(s.Data[0]),
            Ordering::Release,
        );
        tracing::info!(state = s.Data[0], "Windows display state");
        crate::sense::idle::wake_input::windows_display(s.Data[0] != 0);
    }
}

/// The latest display-state report. `None` until Windows has sent one.
pub fn display_report() -> Option<Report> {
    let report = DISPLAY_REPORT.load(Ordering::Acquire);
    let on = match report as u8 {
        UNKNOWN => return None,
        0 => false,
        _ => true,
    };
    Some(Report {
        on,
        seq: (report >> 8) as u32,
    })
}

/// What a wake in progress should do on this pump iteration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeStep {
    /// The display is confirmed on.
    Done,
    /// Not confirmed yet, and the last attempt was long enough ago: send again.
    Resend,
    /// Not confirmed yet; give the last attempt time to land.
    Wait,
    /// Never confirmed. Stop sending, so a broken notification cannot make
    /// VISOR jiggle the input forever.
    GaveUp,
}

/// Retry timing for one wake.
#[derive(Debug, Clone, Copy)]
pub struct WakeWatch {
    started: Instant,
    last_sent: Instant,
}

impl WakeWatch {
    /// The test monitor took about 2 s to report on after a wake.
    pub(super) const RETRY: Duration = Duration::from_secs(3);
    pub(super) const GIVE_UP: Duration = Duration::from_secs(60);

    pub fn new(sent: Instant) -> Self {
        Self {
            started: sent,
            last_sent: sent,
        }
    }

    pub fn step(&mut self, now: Instant, confirmed_on: Option<bool>) -> WakeStep {
        if confirmed_on == Some(true) {
            return WakeStep::Done;
        }
        if now.saturating_duration_since(self.started) >= Self::GIVE_UP {
            return WakeStep::GaveUp;
        }
        if now.saturating_duration_since(self.last_sent) >= Self::RETRY {
            self.last_sent = now;
            return WakeStep::Resend;
        }
        WakeStep::Wait
    }

    pub fn elapsed(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.started)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_confirmed_display_ends_the_wake() {
        let t0 = Instant::now();
        let mut w = WakeWatch::new(t0);
        assert_eq!(
            w.step(t0 + Duration::from_millis(500), Some(true)),
            WakeStep::Done
        );
    }

    #[test]
    fn an_unconfirmed_wake_is_resent_every_few_seconds() {
        // The case that left the monitor asleep: it started to wake, then
        // Windows still reported it off.
        let t0 = Instant::now();
        let mut w = WakeWatch::new(t0);
        assert_eq!(
            w.step(t0 + Duration::from_secs(1), Some(false)),
            WakeStep::Wait
        );
        assert_eq!(
            w.step(t0 + Duration::from_secs(3), Some(false)),
            WakeStep::Resend
        );
        assert_eq!(
            w.step(t0 + Duration::from_secs(4), Some(false)),
            WakeStep::Wait
        );
        assert_eq!(w.step(t0 + Duration::from_secs(6), None), WakeStep::Resend);
    }

    #[test]
    fn a_wake_that_never_confirms_stops_after_a_minute() {
        let t0 = Instant::now();
        let mut w = WakeWatch::new(t0);
        assert_eq!(
            w.step(t0 + Duration::from_secs(60), Some(false)),
            WakeStep::GaveUp
        );
    }
}
