//! Spec §4.7 — getting out of `Degraded`.
//!
//! `Degraded` closes the camera, and a closed camera only ever reports
//! `Unknown`. So the machine has to reopen it itself to find out whether it
//! works again; waiting for a good result with the lens shut never ends.

use super::{Machine, START_PROBES};
use crate::core::types::{Effect, FaceResult, State};
use std::time::{Duration, Instant};

/// The wait before each retry, counted from entering `Degraded` or from the
/// last failed retry. Short at first, so a brief fault (another app holding
/// the camera, a USB blip) clears in seconds. The last wait repeats forever.
pub(super) const RETRY_BACKOFF: [Duration; 4] = [
    Duration::from_secs(30),
    Duration::from_secs(60),
    Duration::from_secs(2 * 60),
    Duration::from_secs(5 * 60),
];

#[derive(Debug, Clone, Copy)]
pub(super) struct Retry {
    /// When the current wait began.
    since: Instant,
    /// Retries that have failed since entering `Degraded`.
    failed: u8,
    /// Probes left in the retry under way. `None` while the camera is closed.
    probes_left: Option<u8>,
}

impl Retry {
    pub(super) fn new(now: Instant) -> Self {
        Self {
            since: now,
            failed: 0,
            probes_left: None,
        }
    }

    fn wait(&self) -> Duration {
        RETRY_BACKOFF[usize::from(self.failed).min(RETRY_BACKOFF.len() - 1)]
    }
}

impl Machine {
    pub(super) fn step_degraded(&mut self, face: FaceResult, now: Instant) -> (State, Vec<Effect>) {
        let retry = self.retry.get_or_insert_with(|| Retry::new(now));
        let attempt = retry.failed + 1;
        let Some(left) = retry.probes_left else {
            if now.saturating_duration_since(retry.since) < retry.wait() {
                return (self.state, Vec::new());
            }
            retry.probes_left = Some(START_PROBES);
            tracing::info!(attempt, result = "reopening", "camera retry");
            return (self.state, vec![Effect::OpenCamera]);
        };
        if !matches!(face, FaceResult::Unknown) {
            tracing::info!(attempt, result = "recovered", ?face, "camera retry");
            let mut fx = self.recover_from_fault();
            // Active keeps the lens shut; the next idle tick reopens it.
            fx.push(Effect::CloseCamera);
            return (self.state, fx);
        }
        if left > 1 {
            retry.probes_left = Some(left - 1);
            return (self.state, Vec::new());
        }
        *retry = Retry {
            since: now,
            failed: retry.failed.saturating_add(1),
            probes_left: None,
        };
        tracing::info!(
            attempt,
            result = "failed",
            next_in_secs = retry.wait().as_secs(),
            "camera retry"
        );
        (self.state, vec![Effect::CloseCamera])
    }
}
