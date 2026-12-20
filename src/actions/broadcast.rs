use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    HWND_BROADCAST, SC_MONITORPOWER, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SYSCOMMAND,
};

const MONITOR_ON: isize = -1;
const MONITOR_OFF: isize = 2;

/// Spec §6.3 — the quarantined mechanism of last resort.
///
/// Limit the time spent waiting on each window so a stalled recipient cannot
/// block startup or the tray message pump indefinitely.
pub fn set_power(on: bool) {
    // SAFETY: a broadcast WM_SYSCOMMAND with well-formed parameters; no
    // out-parameters and no pointers are passed.
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SYSCOMMAND,
            WPARAM(SC_MONITORPOWER as usize),
            LPARAM(if on { MONITOR_ON } else { MONITOR_OFF }),
            SMTO_ABORTIFHUNG,
            200,
            None,
        );
    }
}

/// Wake a display that Windows has put in standby, the way a mouse wiggle does.
///
/// `set_power(true)` is not enough on Windows 10 and 11: the monitor starts to
/// wake, but Windows still counts the display as off, sends no picture, and the
/// monitor goes back to sleep. Real input is what Windows turns the display on
/// for, so this sends a mouse move of zero distance. The pointer does not move.
///
/// Give the event an explicit timestamp so the idle source can ignore this
/// exact input, while still accepting device input around the wake.
pub fn wake() {
    send_wake_moves(&[(0, 0)]);
}

/// A resend, after a wake went unconfirmed. On 15 and 16 Dec 2026 Windows
/// ignored every zero-distance move for a minute at a time while a real mouse
/// move worked, and the moves never reached VISOR's own raw input either. So
/// a resend also uses the two display-on requests that are not input, and a
/// 1-pixel move there and back in case a move of no distance is what was
/// dropped.
pub fn wake_harder() {
    use windows::Win32::System::Power::{ES_DISPLAY_REQUIRED, SetThreadExecutionState};
    set_power(true);
    // SAFETY: a one-shot request with no out-parameters. Without
    // ES_CONTINUOUS it only resets the display idle timer once.
    unsafe {
        SetThreadExecutionState(ES_DISPLAY_REQUIRED);
    }
    send_wake_moves(&[(0, 0), (1, 0), (-1, 0)]);
}

fn send_wake_moves(moves: &[(i32, i32)]) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_MOVE, MOUSEINPUT, SendInput,
    };
    // SAFETY: GetTickCount has no preconditions. Zero asks Windows to choose a time.
    let tick = unsafe { windows::Win32::System::SystemInformation::GetTickCount() }.max(1);
    let inputs: Vec<INPUT> = moves
        .iter()
        .map(|&(dx, dy)| INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    mouseData: 0,
                    dwFlags: MOUSEEVENTF_MOVE,
                    time: tick,
                    dwExtraInfo: 0,
                },
            },
        })
        .collect();
    // Keep the previous wake too, in case Windows still reports its timestamp
    // while a retry is being sent. Publish before sending the new events.
    let previous = WAKE_TICKS.load(Ordering::Relaxed);
    let wakes = (previous << 32) | u64::from(tick);
    WAKE_TICKS.store(wakes, Ordering::Release);
    // SAFETY: fully initialised INPUTs, and the size passed is one INPUT's.
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        let _ = WAKE_TICKS.compare_exchange(wakes, previous, Ordering::AcqRel, Ordering::Acquire);
        tracing::warn!(sent, "SendInput did not accept the wake moves");
    }
}
/// Most recent two timestamps passed to SendInput. Zero means no wake sent.
static WAKE_TICKS: AtomicU64 = AtomicU64::new(0);

pub fn wake_ticks() -> [u32; 2] {
    let ticks = WAKE_TICKS.load(Ordering::Acquire);
    [ticks as u32, (ticks >> 32) as u32]
}
use std::sync::atomic::{AtomicU64, Ordering};
