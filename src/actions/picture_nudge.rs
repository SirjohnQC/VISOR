//! Redraw the screen once, a moment after a brightness restore.
//!
//! On the owner's Samsung Odyssey G80SH, with Windows HDR on, a DDC
//! brightness restore reached the monitor's register (readback 50 of 50) but
//! the backlight stayed dim while the desktop did not change. Mouse movement
//! did not help; a small window appearing did, at once. So after a restore
//! VISOR gives the monitor a changed picture to latch the new brightness on.

use std::time::{Duration, Instant};

/// Time for the monitor to take the brightness write before the redraw.
pub(super) const NUDGE_AFTER: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(super) struct PictureNudge {
    due: Option<Instant>,
}

impl PictureNudge {
    pub(super) fn schedule(&mut self, now: Instant) {
        self.due = Some(now + NUDGE_AFTER);
    }

    /// Whether the redraw is due at `now`. Clears the schedule when it is.
    pub(super) fn take_due(&mut self, now: Instant) -> bool {
        let due = self.due.is_some_and(|at| now >= at);
        if due {
            self.due = None;
        }
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_redraw_runs_once_after_the_delay_and_a_new_restore_pushes_it_back() {
        let start = Instant::now();
        let mut nudge = PictureNudge::default();
        assert!(!nudge.take_due(start + NUDGE_AFTER));

        nudge.schedule(start);
        assert!(!nudge.take_due(start + NUDGE_AFTER / 2));
        nudge.schedule(start + Duration::from_secs(1));
        assert!(!nudge.take_due(start + NUDGE_AFTER));
        assert!(nudge.take_due(start + Duration::from_secs(1) + NUDGE_AFTER));
        assert!(!nudge.take_due(start + Duration::from_secs(10)));
    }
}
