//! Keep asking a panel to come back to the user's brightness, for longer than
//! the pump can afford to block, and never let a rescan adopt a dim value as
//! the user's. From visor-v1 (9988dfa, 55cde6f), fitted to this branch's
//! power handling: no DDC while the panel is down or in a standby wake.

use super::Resolver;
use std::time::{Duration, Instant};

/// How long to keep re-attempting a brightness restore that did not confirm.
///
/// Sized against an OLED compensation cycle, not against a busy panel. The
/// inline retry in `restore` covers 1.55s, which is right for a display that is
/// momentarily occupied; a panel waking from a DDC power-off can refuse VCP
/// writes for minutes while it runs pixel cleaning. Measured on the creator's
/// machine: refused at +2s, accepted at +107s.
pub(super) const RESTORE_RETRY_FOR: Duration = Duration::from_secs(300);

/// How often to re-attempt within that window. Not faster: every attempt is a
/// blocking DDC round trip on the message-pump thread.
pub(super) const RESTORE_RETRY_EVERY: Duration = Duration::from_secs(5);

/// Whether to re-attempt now, given how long the restore has been
/// outstanding and how long since the last attempt.
pub(super) fn retry_now(outstanding: Duration, since_last: Duration) -> bool {
    outstanding < RESTORE_RETRY_FOR && since_last >= RESTORE_RETRY_EVERY
}

/// What a rescan should keep as the restore point for a monitor.
///
/// `DdcMonitor::open` reads the panel's current brightness and treats it as the
/// user's. That is only true when the panel is actually at the user's
/// brightness. When the restore did not confirm, the panel is still dim and
/// the fresh read is a dim value, so the value known before the rescan is the
/// better answer. Keeping it also matters because `restore_attempts` returns 0
/// when nothing is saved: a lost brightness disables every future restore.
pub fn brightness_to_keep(
    previous: Option<u32>,
    restore_confirmed: bool,
    fresh: Option<u32>,
) -> Option<u32> {
    if restore_confirmed {
        fresh.or(previous)
    } else {
        previous.or(fresh)
    }
}

impl Resolver {
    /// Arm or disarm the re-attempt after a restore. The window is measured
    /// from the FIRST failure, so a panel that refuses every attempt stops
    /// being asked after `RESTORE_RETRY_FOR` rather than forever.
    pub(super) fn note_restore(&mut self, confirmed: bool, now: Instant) {
        if confirmed {
            if self.restore_failed_at.is_some() {
                tracing::info!("brightness restore confirmed; stopping re-attempts");
            }
            self.restore_failed_at = None;
            self.last_retry = None;
        } else if self.restore_failed_at.is_none() {
            self.restore_failed_at = Some(now);
            self.last_retry = Some(now);
        }
    }

    /// Re-attempt a brightness restore that never confirmed. Called from
    /// `tick`. Holds off while the panel is down or a standby wake is under
    /// way: DDC traffic around standby is what hung the test monitor.
    pub(super) fn retry_restore(&mut self, now: Instant) {
        let Some(failed_at) = self.restore_failed_at else {
            return;
        };
        if self.powered_off.is_some()
            || self.ddc_waking.is_some()
            || self.standby.as_ref().is_some_and(|s| s.in_progress())
            || super::power::display_report().is_some_and(|report| !report.on)
        {
            return;
        }
        let since_last = self
            .last_retry
            .map_or(Duration::MAX, |t| now.saturating_duration_since(t));
        if !retry_now(now.saturating_duration_since(failed_at), since_last) {
            if now.saturating_duration_since(failed_at) >= RESTORE_RETRY_FOR {
                tracing::warn!(
                    "brightness restore never confirmed after {}s; giving up",
                    RESTORE_RETRY_FOR.as_secs()
                );
                self.restore_failed_at = None;
                self.last_retry = None;
            }
            return;
        }
        self.last_retry = Some(now);
        let mut confirmed = true;
        for t in &mut self.targets {
            let Some(d) = t.ddc.as_mut() else { continue };
            if !d.brightness_restore_pending() {
                continue;
            }
            let restored = d.restore_brightness();
            self.last_brightness_io = Some(Instant::now());
            if restored {
                tracing::info!(monitor = %t.description, "brightness restore confirmed on retry");
                // A panel that takes a brightness write can be dimmed over DDC
                // again; whatever refused the write had cleared the capability.
                t.cap.brightness_confirmed = true;
            } else {
                confirmed = false;
            }
        }
        if confirmed {
            self.restore_failed_at = None;
            self.last_retry = None;
            self.picture_nudge.schedule(now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_restore_must_not_let_a_rescan_capture_the_dim() {
        // Capturing the dim makes 20% the new "full", and the next dim takes
        // 20% of it: the 100 -> 20 -> 4 -> 1 walk-down `rescan` warns about.
        assert_eq!(brightness_to_keep(Some(80), false, Some(16)), Some(80));
        // A confirmed restore means the fresh read is the truth.
        assert_eq!(brightness_to_keep(Some(80), true, Some(90)), Some(90));
        // A refused read after a failed restore must not lose what is known.
        assert_eq!(brightness_to_keep(Some(80), false, None), Some(80));
        // Nothing saved before: never dimmed over DDC, so the read is safe.
        assert_eq!(brightness_to_keep(None, true, Some(75)), Some(75));
        assert_eq!(brightness_to_keep(None, false, Some(75)), Some(75));
        assert_eq!(brightness_to_keep(None, false, None), None);
    }

    #[test]
    fn a_restore_is_retried_past_the_panels_wake_window() {
        // Refused at +2s and accepted at +107s on the creator's panel.
        assert!(retry_now(Duration::from_secs(107), RESTORE_RETRY_EVERY));
        // Not on the tick that scheduled it, or it would run at pump rate.
        assert!(!retry_now(Duration::ZERO, Duration::ZERO));
        assert!(!retry_now(Duration::from_secs(10), RESTORE_RETRY_EVERY / 2));
        // Gives up rather than writing VCP forever.
        assert!(!retry_now(RESTORE_RETRY_FOR, RESTORE_RETRY_EVERY));
        assert!(retry_now(
            RESTORE_RETRY_FOR - Duration::from_secs(1),
            RESTORE_RETRY_EVERY
        ));
    }
}
