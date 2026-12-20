//! Timing for one trip of the panel into Windows display standby and back.
//!
//! Three things went wrong with a wake that was simply sent and checked:
//!
//! 1. A wake sent before Windows had reported the display off was "confirmed"
//!    by the old on, and the off then landed with nothing watching.
//! 2. The LED test monitor started waking, then fell back asleep after the
//!    wake had been confirmed.
//! 3. A monitor still on its way into standby can ignore the returning
//!    signal while Windows reports the display on.
//!
//! So a wake is held until the panel has had time to finish going down, is
//! confirmed only by a report that arrived after it was sent, and is watched
//! for a while afterwards. Pure timing: `Resolver::tick` does the sending.

use super::POWER_SETTLE;
use super::power::{Report, WakeWatch};
use std::time::{Duration, Instant};

pub(super) fn brightness_ready(now: Instant, last_io: Option<Instant>, pending: bool) -> bool {
    !pending && last_io.is_none_or(|at| now.saturating_duration_since(at) >= POWER_SETTLE)
}

/// Least time from the power-down to the wake. A panel still on its way into
/// standby can ignore the returning signal, and Windows cannot see that.
/// Windows reported off about 250 ms after the power-down on the owner's
/// monitor; the panel itself takes longer to settle.
pub const MIN_OFF_DWELL: Duration = Duration::from_secs(3);

/// How long after the power-down to wait for Windows to report the display
/// off before sending a held wake anyway. An off that has not arrived by
/// then is not coming, and the user is waiting at a black screen.
pub const OFF_REPORT_WAIT: Duration = Duration::from_secs(5);

/// How long after a confirmed wake an off report means the panel fell back
/// asleep. Short, so VISOR never fights Windows' own display timeout, which
/// is a minute or more of idle.
pub const GUARD: Duration = Duration::from_secs(30);

/// When the one extra wake input goes, after the first. It covers a panel
/// that ignored the first while Windows reported it on. The input is a
/// zero-distance mouse move, harmless on a screen that is already on.
pub const NUDGE_AFTER: Duration = Duration::from_secs(4);
const UNEXPECTED_WAKE_GRACE: Duration = Duration::from_secs(15);

/// What `Resolver::tick` should do on this pump turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StandbyStep {
    Wait,
    /// Send a wake input.
    Send,
    /// The panel turned on without a wake request and is still meant to be asleep.
    Sleep,
    /// The wake was confirmed or given up on: the power change has settled.
    Settled,
    /// Nothing left to watch. Drop this record.
    Over,
}

#[derive(Debug, Clone, Copy)]
enum Phase {
    Asleep,
    Queued {
        requested: Instant,
        for_camera: bool,
    },
    Waking {
        started: Instant,
        first_sent: Instant,
        last_sent: Instant,
        seq_at_send: u32,
        resent: bool,
    },
    Guard {
        started: Instant,
        first_sent: Instant,
        confirmed_at: Instant,
        seq_at_confirm: u32,
        nudged: bool,
    },
    Over,
}

#[derive(Debug, Clone, Copy)]
pub struct StandbyWake {
    down_at: Option<Instant>,
    /// The number of the last report before the power-down.
    seq_at_down: u32,
    /// Windows has reported the display off since the power-down.
    off_seen: bool,
    unexpected_on_since: Option<Instant>,
    phase: Phase,
}

fn seq(report: Option<Report>) -> u32 {
    report.map_or(0, |r| r.seq)
}

impl StandbyWake {
    /// The panel was put into standby at `now`; `report` is the latest
    /// display-state report at that moment.
    pub fn new(now: Instant, report: Option<Report>) -> Self {
        Self {
            down_at: Some(now),
            seq_at_down: seq(report),
            off_seen: report.is_some_and(|report| !report.on),
            unexpected_on_since: None,
            phase: Phase::Asleep,
        }
    }

    pub(super) fn from_windows_off(now: Instant, report: Report) -> Self {
        Self {
            down_at: None,
            seq_at_down: report.seq,
            off_seen: true,
            unexpected_on_since: None,
            phase: Phase::Queued {
                requested: now,
                for_camera: true,
            },
        }
    }

    pub(super) fn is_external(&self) -> bool {
        self.down_at.is_none()
    }

    /// VISOR wants the panel back. Queued until the dwell is over.
    pub fn request_wake(&mut self, now: Instant, for_camera: bool) {
        if matches!(self.phase, Phase::Asleep) {
            self.phase = Phase::Queued {
                requested: now,
                for_camera,
            };
        }
    }

    /// VISOR wants the panel off again before its queued wake was sent. The
    /// panel never left standby, so nothing needs sending. Returns whether
    /// that was the case.
    pub fn cancel_queued(&mut self) -> bool {
        let queued = matches!(self.phase, Phase::Queued { .. });
        if queued {
            self.phase = Phase::Asleep;
            self.unexpected_on_since = None;
        }
        queued
    }

    /// Between the wake request and its confirmation (or giving up).
    pub fn in_progress(&self) -> bool {
        matches!(self.phase, Phase::Queued { .. } | Phase::Waking { .. })
    }

    /// The wake just returned by `step` is a resend: an earlier one went
    /// unconfirmed, or the panel fell back asleep.
    pub(super) fn is_resending(&self) -> bool {
        matches!(self.phase, Phase::Waking { resent: true, .. })
    }

    pub fn step(&mut self, now: Instant, report: Option<Report>) -> StandbyStep {
        let fresh = report.filter(|r| r.seq > self.seq_at_down);
        if fresh.is_some_and(|r| !r.on) {
            self.off_seen = true;
            self.unexpected_on_since = None;
        }
        match self.phase {
            Phase::Queued {
                for_camera: false, ..
            } if self.off_seen && fresh.is_some_and(|report| report.on) => {
                // Windows has already woken the display, usually after real
                // input. Guard the wake without injecting any extra input.
                self.phase = Phase::Guard {
                    started: now,
                    first_sent: now,
                    confirmed_at: now,
                    seq_at_confirm: seq(report),
                    nudged: true,
                };
                tracing::info!("Windows already woke the display");
                StandbyStep::Settled
            }
            Phase::Asleep | Phase::Queued { .. } if !self.dwell_over(now) => StandbyStep::Wait,
            Phase::Asleep if self.off_seen && fresh.is_some_and(|report| report.on) => {
                let since = *self.unexpected_on_since.get_or_insert(now);
                if now.saturating_duration_since(since) >= UNEXPECTED_WAKE_GRACE {
                    StandbyStep::Sleep
                } else {
                    StandbyStep::Wait
                }
            }
            Phase::Asleep => StandbyStep::Wait,
            Phase::Queued { requested, .. } => {
                tracing::info!(
                    held_ms = now.saturating_duration_since(requested).as_millis() as u64,
                    off_reported = self.off_seen,
                    "waking the display"
                );
                self.phase = Phase::Waking {
                    started: now,
                    first_sent: now,
                    last_sent: now,
                    seq_at_send: seq(report),
                    resent: false,
                };
                StandbyStep::Send
            }
            Phase::Waking {
                started,
                first_sent,
                last_sent,
                seq_at_send,
                resent,
            } => {
                // Without an off report since the power-down, Windows never
                // saw the display go off (or cannot say), so its on is not a
                // stale one: accept it once the wake has been sent.
                let confirmed =
                    report.is_some_and(|r| r.on && (r.seq > seq_at_send || !self.off_seen));
                if confirmed {
                    tracing::info!(
                        after_ms = now.saturating_duration_since(started).as_millis() as u64,
                        "display confirmed on"
                    );
                    self.phase = Phase::Guard {
                        started,
                        first_sent,
                        confirmed_at: now,
                        seq_at_confirm: seq(report),
                        nudged: resent,
                    };
                    return StandbyStep::Settled;
                }
                if now.saturating_duration_since(started) >= WakeWatch::GIVE_UP {
                    tracing::warn!("display never confirmed on; stopped trying");
                    self.phase = Phase::Over;
                    return StandbyStep::Settled;
                }
                if now.saturating_duration_since(last_sent) >= WakeWatch::RETRY {
                    tracing::info!("display not confirmed on yet; waking again");
                    self.phase = Phase::Waking {
                        started,
                        first_sent,
                        last_sent: now,
                        seq_at_send,
                        resent: true,
                    };
                    return StandbyStep::Send;
                }
                StandbyStep::Wait
            }
            Phase::Guard {
                started,
                first_sent,
                confirmed_at,
                seq_at_confirm,
                nudged,
            } => {
                if now.saturating_duration_since(confirmed_at) >= GUARD {
                    self.phase = Phase::Over;
                    return StandbyStep::Over;
                }
                if report.is_some_and(|r| !r.on && r.seq > seq_at_confirm) {
                    if now.saturating_duration_since(started) >= WakeWatch::GIVE_UP {
                        tracing::warn!("display fell back asleep; stopped trying");
                        self.phase = Phase::Over;
                        return StandbyStep::Over;
                    }
                    tracing::warn!("display fell back asleep after VISOR woke it; waking again");
                    self.phase = Phase::Waking {
                        started,
                        first_sent,
                        last_sent: now,
                        seq_at_send: seq(report),
                        resent: true,
                    };
                    return StandbyStep::Send;
                }
                if !nudged && now.saturating_duration_since(first_sent) >= NUDGE_AFTER {
                    tracing::info!("second wake input, in case the panel missed the first");
                    self.phase = Phase::Guard {
                        started,
                        first_sent,
                        confirmed_at,
                        seq_at_confirm,
                        nudged: true,
                    };
                    return StandbyStep::Send;
                }
                StandbyStep::Wait
            }
            Phase::Over => StandbyStep::Over,
        }
    }

    fn dwell_over(&self, now: Instant) -> bool {
        self.down_at.is_none_or(|down_at| {
            let since = now.saturating_duration_since(down_at);
            since >= MIN_OFF_DWELL && (self.off_seen || since >= OFF_REPORT_WAIT)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_off_report_allows_a_wake_without_waiting_for_a_second_off_report() {
        let now = Instant::now();
        let off = Report { on: false, seq: 8 };
        let mut wake = StandbyWake::from_windows_off(now, off);
        assert_eq!(wake.step(now, Some(off)), StandbyStep::Send);
        assert_eq!(wake.step(now, Some(off)), StandbyStep::Wait);
        let on = Report { on: true, seq: 9 };
        assert_eq!(wake.step(now, Some(on)), StandbyStep::Settled);
    }

    #[test]
    fn standby_requires_restored_and_settled_brightness() {
        let now = Instant::now();
        assert!(brightness_ready(now, None, false));
        assert!(!brightness_ready(now, None, true));
        assert!(!brightness_ready(now, Some(now), false));
        assert!(!brightness_ready(now + POWER_SETTLE, Some(now), true));
        assert!(brightness_ready(now + POWER_SETTLE, Some(now), false));
    }

    const ON: bool = true;
    const OFF: bool = false;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    fn report(on: bool, seq: u32) -> Option<Report> {
        Some(Report { on, seq })
    }

    /// Down at `t0` with Windows last reporting on (#1), off reported at
    /// 250 ms (#2), and a wake requested at `wake_at`.
    fn asleep_then_woken(wake_at: Duration) -> (StandbyWake, Instant) {
        let t0 = Instant::now();
        let mut w = StandbyWake::new(t0, report(ON, 1));
        assert_eq!(w.step(t0 + ms(250), report(OFF, 2)), StandbyStep::Wait);
        w.request_wake(t0 + wake_at, true);
        (w, t0)
    }

    /// Drive a woken record to its confirmation: sent at the dwell, on (#3)
    /// reported 1 s later. Returns the time of the confirmation.
    fn confirmed(w: &mut StandbyWake, t0: Instant) -> Instant {
        assert_eq!(
            w.step(t0 + MIN_OFF_DWELL, report(OFF, 2)),
            StandbyStep::Send
        );
        let at = t0 + MIN_OFF_DWELL + secs(1);
        assert_eq!(w.step(at, report(ON, 3)), StandbyStep::Settled);
        at
    }

    #[test]
    fn a_wake_just_after_the_power_down_is_held_until_the_dwell() {
        let (mut w, t0) = asleep_then_woken(ms(100));
        assert!(w.in_progress());
        for t in [ms(100), ms(1000), MIN_OFF_DWELL - ms(1)] {
            assert_eq!(
                w.step(t0 + t, report(OFF, 2)),
                StandbyStep::Wait,
                "at {t:?}"
            );
        }
        assert_eq!(
            w.step(t0 + MIN_OFF_DWELL, report(OFF, 2)),
            StandbyStep::Send
        );
    }

    #[test]
    fn a_held_wake_waits_for_the_off_report_or_gives_up_waiting() {
        // Windows has not reported off yet: its on is the old one.
        let t0 = Instant::now();
        let mut w = StandbyWake::new(t0, report(ON, 1));
        w.request_wake(t0 + ms(100), true);
        assert_eq!(w.step(t0 + MIN_OFF_DWELL, report(ON, 1)), StandbyStep::Wait);
        assert_eq!(
            w.step(t0 + OFF_REPORT_WAIT - ms(1), report(ON, 1)),
            StandbyStep::Wait
        );
        assert_eq!(
            w.step(t0 + OFF_REPORT_WAIT, report(ON, 1)),
            StandbyStep::Send
        );
    }

    #[test]
    fn the_on_from_before_the_power_down_never_confirms() {
        // Hole 1: the off lands after the wake is sent. Neither the old on
        // nor that off confirms; the on after it does.
        let t0 = Instant::now();
        let mut w = StandbyWake::new(t0, report(ON, 1));
        w.request_wake(t0, true);
        assert_eq!(
            w.step(t0 + MIN_OFF_DWELL, report(OFF, 2)),
            StandbyStep::Send
        );
        assert_eq!(w.step(t0 + secs(4), report(OFF, 2)), StandbyStep::Wait);
        assert_eq!(w.step(t0 + secs(5), report(ON, 3)), StandbyStep::Settled);
        assert!(!w.in_progress());
    }

    #[test]
    fn an_on_reported_before_the_wake_was_sent_does_not_confirm_it() {
        // The panel blinked on by itself during the dwell; that on predates
        // the wake, so the wake is still sent and still needs its own report.
        let (mut w, t0) = asleep_then_woken(ms(100));
        assert_eq!(w.step(t0 + secs(2), report(ON, 3)), StandbyStep::Wait);
        assert_eq!(w.step(t0 + MIN_OFF_DWELL, report(ON, 3)), StandbyStep::Send);
        assert_eq!(w.step(t0 + secs(4), report(ON, 3)), StandbyStep::Wait);
        assert_eq!(w.step(t0 + secs(5), report(ON, 4)), StandbyStep::Settled);
    }

    #[test]
    fn with_no_off_ever_reported_the_current_on_confirms() {
        // Windows never saw the display go off, so no new report will come.
        // Its on is current, not stale: waiting for another would give up.
        let t0 = Instant::now();
        let mut w = StandbyWake::new(t0, report(ON, 1));
        w.request_wake(t0, true);
        assert_eq!(
            w.step(t0 + OFF_REPORT_WAIT, report(ON, 1)),
            StandbyStep::Send
        );
        assert_eq!(
            w.step(t0 + OFF_REPORT_WAIT + ms(250), report(ON, 1)),
            StandbyStep::Settled
        );
    }

    #[test]
    fn an_off_inside_the_guard_window_wakes_again() {
        let (mut w, t0) = asleep_then_woken(ms(100));
        let at = confirmed(&mut w, t0);
        assert_eq!(w.step(at + secs(10), report(OFF, 4)), StandbyStep::Send);
        assert!(w.in_progress());
        assert_eq!(w.step(at + secs(12), report(ON, 5)), StandbyStep::Settled);
    }

    #[test]
    fn an_off_after_the_guard_window_is_left_alone() {
        // That is Windows' own display timeout, not the panel failing.
        let (mut w, t0) = asleep_then_woken(ms(100));
        let at = confirmed(&mut w, t0);
        assert_eq!(w.step(at + GUARD, report(OFF, 4)), StandbyStep::Over);
        assert_eq!(
            w.step(at + GUARD + secs(1), report(OFF, 4)),
            StandbyStep::Over
        );
    }

    #[test]
    fn one_extra_wake_input_follows_a_confirmed_wake() {
        let (mut w, t0) = asleep_then_woken(ms(100));
        let at = confirmed(&mut w, t0);
        let first_sent = t0 + MIN_OFF_DWELL;
        assert!(at < first_sent + NUDGE_AFTER);
        assert_eq!(
            w.step(first_sent + NUDGE_AFTER, report(ON, 3)),
            StandbyStep::Send
        );
        assert_eq!(
            w.step(first_sent + secs(10), report(ON, 3)),
            StandbyStep::Wait
        );
    }

    #[test]
    fn a_display_that_windows_already_woke_needs_no_injected_input() {
        let t0 = Instant::now();
        let mut w = StandbyWake::new(t0, report(ON, 1));
        let _ = w.step(t0 + ms(250), report(OFF, 2));
        w.request_wake(t0 + secs(2), false);
        assert_eq!(w.step(t0 + secs(2), report(ON, 3)), StandbyStep::Settled);
        assert_eq!(w.step(t0 + secs(10), report(ON, 3)), StandbyStep::Wait);
    }

    #[test]
    fn an_unattended_display_that_wakes_by_itself_goes_back_to_standby() {
        let t0 = Instant::now();
        let mut w = StandbyWake::new(t0, report(ON, 1));
        assert_eq!(w.step(t0 + secs(5), report(ON, 1)), StandbyStep::Wait);
        assert_eq!(w.step(t0 + secs(6), report(OFF, 2)), StandbyStep::Wait);
        let woke = t0 + secs(300);
        assert_eq!(w.step(woke, report(ON, 3)), StandbyStep::Wait);
        assert_eq!(w.step(woke + secs(14), report(ON, 3)), StandbyStep::Wait);
        assert_eq!(
            w.step(woke + UNEXPECTED_WAKE_GRACE, report(ON, 3)),
            StandbyStep::Sleep
        );
    }

    #[test]
    fn a_display_already_off_when_visor_requests_standby_is_still_watched() {
        let t0 = Instant::now();
        let mut w = StandbyWake::new(t0, report(OFF, 2));
        let woke = t0 + secs(300);
        assert_eq!(w.step(woke, report(ON, 3)), StandbyStep::Wait);
        assert_eq!(
            w.step(woke + UNEXPECTED_WAKE_GRACE, report(ON, 3)),
            StandbyStep::Sleep
        );
    }

    #[test]
    fn an_input_wake_takes_priority_over_returning_to_standby() {
        let t0 = Instant::now();
        let mut w = StandbyWake::new(t0, report(ON, 1));
        let _ = w.step(t0 + secs(6), report(OFF, 2));
        let woke = t0 + secs(300);
        assert_eq!(w.step(woke, report(ON, 3)), StandbyStep::Wait);
        w.request_wake(woke + UNEXPECTED_WAKE_GRACE, false);
        assert_eq!(
            w.step(woke + UNEXPECTED_WAKE_GRACE, report(ON, 3)),
            StandbyStep::Settled
        );
    }

    #[test]
    fn an_unconfirmed_wake_is_resent_then_given_up_after_a_minute() {
        let (mut w, t0) = asleep_then_woken(ms(100));
        let sent = t0 + MIN_OFF_DWELL;
        assert_eq!(w.step(sent, report(OFF, 2)), StandbyStep::Send);
        assert!(!w.is_resending());
        assert_eq!(w.step(sent + secs(1), report(OFF, 2)), StandbyStep::Wait);
        assert_eq!(
            w.step(sent + WakeWatch::RETRY, report(OFF, 2)),
            StandbyStep::Send
        );
        assert!(w.is_resending());
        assert_eq!(
            w.step(sent + WakeWatch::GIVE_UP, report(OFF, 2)),
            StandbyStep::Settled
        );
        assert_eq!(
            w.step(sent + WakeWatch::GIVE_UP + secs(1), report(OFF, 2)),
            StandbyStep::Over
        );
    }

    #[test]
    fn a_power_down_before_the_held_wake_went_cancels_it() {
        let (mut w, t0) = asleep_then_woken(ms(100));
        assert!(w.cancel_queued());
        assert_eq!(w.step(t0 + secs(10), report(OFF, 2)), StandbyStep::Wait);
        assert!(!w.in_progress());
    }
}
