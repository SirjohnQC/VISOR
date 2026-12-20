//! Records the first input near a blanked-display wake. Detailed input is kept
//! only long enough to correlate it with the wake and is discarded on camera wakes.

use std::cell::RefCell;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyNameTextW;
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

const BEFORE_WAKE: Duration = Duration::from_millis(500);
const AFTER_WAKE: Duration = Duration::from_millis(100);
const MOVEMENT_WINDOW: Duration = Duration::from_millis(150);
const REPORT_DELAY: Duration = Duration::from_millis(400);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Detail {
    Off,
    #[default]
    Summary,
    High,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WakeCause {
    Windows,
    Input,
    Camera,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Input {
    Keyboard,
    Mouse,
    Key {
        virtual_key: u16,
        scan_code: u16,
        extended: bool,
        released: bool,
    },
    Button {
        name: &'static str,
        released: bool,
    },
    Wheel {
        horizontal: bool,
        delta: i16,
    },
    Movement {
        relative: Option<(i32, i32)>,
    },
}

#[derive(Default)]
struct Movement {
    packets: u32,
    travel_counts: u64,
    cursor_peak_px: Option<f64>,
}

impl Movement {
    fn record(
        &mut self,
        relative: Option<(i32, i32)>,
        origin: Option<POINT>,
        position: Option<POINT>,
    ) {
        self.packets += 1;
        if let Some((dx, dy)) = relative {
            self.travel_counts += u64::from(dx.unsigned_abs()) + u64::from(dy.unsigned_abs());
        }
        if let Some((origin, position)) = origin.zip(position) {
            let dx = f64::from(position.x) - f64::from(origin.x);
            let dy = f64::from(position.y) - f64::from(origin.y);
            self.cursor_peak_px = Some(self.cursor_peak_px.unwrap_or(0.0).max(dx.hypot(dy)));
        }
    }
}

struct Candidate {
    at: Instant,
    first: Input,
    movement: Movement,
}

struct Pending {
    at: Instant,
    cause: WakeCause,
}

#[derive(Default)]
struct Tracker {
    detail: Detail,
    armed: bool,
    windows_off: bool,
    candidate: Option<Candidate>,
    cursor_origin: Option<POINT>,
    pending: Option<Pending>,
}

impl Tracker {
    fn interest(&self, now: Instant) -> Detail {
        let active = self.armed
            || self.pending.as_ref().is_some_and(|pending| {
                pending.cause != WakeCause::Camera
                    && now.saturating_duration_since(pending.at) <= REPORT_DELAY
            });
        if !active {
            return Detail::Off;
        }
        match &self.candidate {
            None if self
                .pending
                .as_ref()
                .is_none_or(|p| now.saturating_duration_since(p.at) <= AFTER_WAKE) =>
            {
                self.detail
            }
            Some(c) if self.armed && now.saturating_duration_since(c.at) > BEFORE_WAKE => {
                self.detail
            }
            Some(c)
                if matches!(c.first, Input::Movement { .. })
                    && now.saturating_duration_since(c.at) <= MOVEMENT_WINDOW =>
            {
                self.detail
            }
            _ => Detail::Off,
        }
    }

    fn observe(&mut self, now: Instant, input: Input, cursor: Option<POINT>) {
        if self.interest(now) == Detail::Off {
            return;
        }
        if self
            .candidate
            .as_ref()
            .is_none_or(|c| now.saturating_duration_since(c.at) > BEFORE_WAKE)
        {
            self.candidate = Some(Candidate {
                at: now,
                first: input,
                movement: Movement::default(),
            });
        }
        if let Some(candidate) = &mut self.candidate
            && matches!(candidate.first, Input::Movement { .. })
            && let Input::Movement { relative } = input
        {
            candidate
                .movement
                .record(relative, self.cursor_origin, cursor);
        }
    }

    fn wake(&mut self, now: Instant, cause: WakeCause) {
        if self.armed {
            self.armed = false;
            self.pending = Some(Pending { at: now, cause });
            self.candidate = self
                .candidate
                .take()
                .filter(|c| now.saturating_duration_since(c.at) <= BEFORE_WAKE);
        } else if let Some(pending) = &mut self.pending
            && pending.cause == WakeCause::Windows
            && now.saturating_duration_since(pending.at) <= REPORT_DELAY
        {
            pending.cause = cause;
        }
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.cause == WakeCause::Camera)
        {
            self.candidate = None;
        }
    }

    fn take_report(&mut self, now: Instant, force: bool) -> Option<(WakeCause, Option<Candidate>)> {
        if self.pending.is_none()
            && self
                .candidate
                .as_ref()
                .is_some_and(|c| now.saturating_duration_since(c.at) > BEFORE_WAKE)
        {
            self.candidate = None;
        }
        if self
            .pending
            .as_ref()
            .is_some_and(|p| force || now.saturating_duration_since(p.at) >= REPORT_DELAY)
        {
            let pending = self.pending.take()?;
            return Some((pending.cause, self.candidate.take()));
        }
        None
    }
}

thread_local! {
    // Power notifications, raw input and display actions use the same pump thread.
    static TRACKER: RefCell<Tracker> = RefCell::new(Tracker::default());
}

pub(crate) fn set_level(level: &str) {
    let detail = if crate::logging::high(level) {
        Detail::High
    } else if matches!(
        level.trim().to_ascii_lowercase().as_str(),
        "error" | "warn" | "off"
    ) {
        Detail::Off
    } else {
        Detail::Summary
    };
    TRACKER.with_borrow_mut(|tracker| {
        if tracker.detail != detail {
            tracker.detail = detail;
            tracker.candidate = None;
            tracker.pending = None;
            tracker.cursor_origin = (tracker.armed && detail == Detail::High)
                .then(cursor_position)
                .flatten();
        }
    });
}

pub(crate) fn sleep() {
    report(Instant::now(), true);
    TRACKER.with_borrow_mut(|tracker| {
        if !tracker.armed {
            tracker.armed = true;
            tracker.candidate = None;
            tracker.cursor_origin = (tracker.detail == Detail::High)
                .then(cursor_position)
                .flatten();
        }
    });
}

pub(crate) fn windows_display(on: bool) {
    let was_off =
        TRACKER.with_borrow_mut(|tracker| std::mem::replace(&mut tracker.windows_off, !on));
    if !on {
        sleep();
    } else if was_off {
        wake(WakeCause::Windows);
    }
}

pub(crate) fn wake(cause: WakeCause) {
    TRACKER.with_borrow_mut(|tracker| tracker.wake(Instant::now(), cause));
}

pub(crate) fn cancel_blank() {
    TRACKER.with_borrow_mut(|tracker| {
        if !tracker.windows_off && tracker.pending.is_none() {
            tracker.armed = false;
            tracker.candidate = None;
        }
    });
}

pub(super) fn interest(now: Instant, keyboard: bool) -> Detail {
    TRACKER.with_borrow(|tracker| {
        if keyboard
            && tracker
                .candidate
                .as_ref()
                .is_some_and(|candidate| now.saturating_duration_since(candidate.at) <= BEFORE_WAKE)
        {
            // Once the wake input is known, only mouse movement can add detail.
            return Detail::Off;
        }
        tracker.interest(now)
    })
}

pub(super) fn observe(now: Instant, input: Input) {
    let cursor = matches!(input, Input::Movement { .. })
        .then(cursor_position)
        .flatten();
    TRACKER.with_borrow_mut(|tracker| tracker.observe(now, input, cursor));
}

pub(crate) fn flush(now: Instant) {
    report(now, false);
}

fn cursor_position() -> Option<POINT> {
    let mut position = POINT::default();
    // SAFETY: the API writes into a live POINT. Only a displacement is logged.
    unsafe { GetCursorPos(&mut position) }
        .is_ok()
        .then_some(position)
}

fn report(now: Instant, force: bool) {
    let Some((cause, candidate)) =
        TRACKER.with_borrow_mut(|tracker| tracker.take_report(now, force))
    else {
        return;
    };
    let kind = match candidate.as_ref().map(|c| c.first) {
        Some(Input::Keyboard | Input::Key { .. }) => "keyboard",
        Some(_) => "mouse",
        None => "none observed",
    };
    tracing::info!(?cause, nearby_input = kind, "display wake");
    let Some(candidate) = candidate else { return };
    match candidate.first {
        Input::Key {
            virtual_key,
            scan_code,
            extended,
            released,
        } => {
            let mut name = [0u16; 64];
            let argument = (i32::from(scan_code & 0xff) << 16) | (i32::from(extended) << 24);
            // SAFETY: the buffer and its length are passed as one slice.
            let len = unsafe { GetKeyNameTextW(argument, &mut name) }.max(0) as usize;
            let name = String::from_utf16_lossy(&name[..len.min(name.len())]);
            tracing::debug!(?cause, key = %name, virtual_key, scan_code, extended, released, "wake keystroke");
        }
        Input::Button { name, released } => {
            tracing::debug!(?cause, button = name, released, "wake mouse button")
        }
        Input::Wheel { horizontal, delta } => {
            tracing::debug!(?cause, horizontal, delta, "wake mouse wheel")
        }
        Input::Movement { relative } => {
            tracing::debug!(?cause, first_relative_counts = ?relative, packets = candidate.movement.packets,
                raw_travel_counts = candidate.movement.travel_counts, cursor_peak_px = ?candidate.movement.cursor_peak_px.map(f64::round), "wake mouse movement");
        }
        Input::Keyboard | Input::Mouse => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wake_keeps_only_the_first_key_for_a_short_period() {
        let mut tracker = Tracker {
            detail: Detail::High,
            armed: true,
            ..Tracker::default()
        };
        let now = Instant::now();
        assert_eq!(tracker.interest(now), Detail::High);
        tracker.observe(
            now,
            Input::Key {
                virtual_key: 32,
                scan_code: 57,
                extended: false,
                released: false,
            },
            None,
        );
        tracker.wake(now + Duration::from_millis(20), WakeCause::Input);
        tracker.observe(
            now + Duration::from_millis(60),
            Input::Key {
                virtual_key: 65,
                scan_code: 30,
                extended: false,
                released: false,
            },
            None,
        );
        let (cause, input) = tracker
            .take_report(now + REPORT_DELAY + Duration::from_millis(20), false)
            .unwrap();
        assert_eq!(cause, WakeCause::Input);
        assert!(matches!(
            input.unwrap().first,
            Input::Key {
                virtual_key: 32,
                ..
            }
        ));
        assert_eq!(tracker.interest(now + REPORT_DELAY), Detail::Off);
    }

    #[test]
    fn a_camera_wake_discards_nearby_input_even_if_windows_reported_on_first() {
        let mut tracker = Tracker {
            detail: Detail::High,
            armed: true,
            ..Tracker::default()
        };
        let now = Instant::now();
        tracker.observe(now, Input::Keyboard, None);
        tracker.wake(now, WakeCause::Windows);
        tracker.wake(now, WakeCause::Camera);
        assert!(matches!(
            tracker.take_report(now + REPORT_DELAY, false),
            Some((WakeCause::Camera, None))
        ));
    }

    #[test]
    fn one_pixel_then_a_wiggle_keeps_first_delta_and_peak_displacement() {
        let mut tracker = Tracker {
            detail: Detail::High,
            armed: true,
            cursor_origin: Some(POINT { x: 400, y: 600 }),
            ..Tracker::default()
        };
        let now = Instant::now();
        tracker.observe(
            now,
            Input::Movement {
                relative: Some((1, 0)),
            },
            Some(POINT { x: 401, y: 600 }),
        );
        tracker.wake(now, WakeCause::Input);
        tracker.observe(
            now + Duration::from_millis(30),
            Input::Movement {
                relative: Some((19, 0)),
            },
            Some(POINT { x: 420, y: 600 }),
        );
        tracker.observe(
            now + Duration::from_millis(60),
            Input::Movement {
                relative: Some((-20, 0)),
            },
            Some(POINT { x: 400, y: 600 }),
        );
        tracker.observe(
            now + Duration::from_millis(160),
            Input::Movement {
                relative: Some((99, 0)),
            },
            Some(POINT { x: 499, y: 600 }),
        );
        let candidate = tracker
            .take_report(now + REPORT_DELAY, false)
            .unwrap()
            .1
            .unwrap();
        assert!(matches!(
            candidate.first,
            Input::Movement {
                relative: Some((1, 0))
            }
        ));
        assert_eq!(candidate.movement.packets, 3);
        assert_eq!(candidate.movement.travel_counts, 40);
        assert_eq!(candidate.movement.cursor_peak_px, Some(20.0));
    }
}
