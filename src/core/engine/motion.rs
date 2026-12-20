use super::{Engine, PREVIEW_CADENCE, wants_camera};
use crate::core::types::{Command, FaceResult, PresenceEvidence, State};
use crate::sense::motion::{MotionRegion, MotionSample};
use crate::sense::person::at_desk;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

const BURST_INTERVAL: Duration = Duration::from_millis(125);
const BURST_LIMIT: Duration = Duration::from_millis(900);
const DARK_RETRY_INTERVAL: Duration = Duration::from_millis(200);
const QUIET_TAIL: Duration = Duration::from_millis(300);
const FRAME_TIMEOUT: Duration = Duration::from_millis(1250);
const INPUT_POLL: Duration = Duration::from_millis(200);

struct Burst {
    started: Instant,
    last_motion: Instant,
    quiet_since: Option<Instant>,
}

#[derive(Default)]
pub(super) struct MotionSchedule {
    last_probe: Option<Instant>,
    last_probe_started: Option<Instant>,
    last_frame: Option<Instant>,
    evidence: PresenceEvidence,
    nearby_motion: bool,
    early_probe: bool,
    burst: Option<Burst>,
    dark_motion: Option<Instant>,
}

impl MotionSchedule {
    pub(super) fn start(&mut self, now: Instant) {
        self.last_probe.get_or_insert(now);
    }

    pub(super) fn probed(&mut self, now: Instant, evidence: PresenceEvidence) {
        self.last_probe = Some(now);
        self.last_probe_started = Some(now);
        self.evidence = evidence;
        self.nearby_motion = false;
        self.early_probe = false;
        if evidence == PresenceEvidence::Occupied {
            self.burst = None;
        }
        if evidence == PresenceEvidence::Unverified {
            self.last_frame = None;
        }
    }

    fn probe_deadline(&self, cadence: Duration, empty_cadence: Duration) -> Option<Instant> {
        let wait = if self.early_probe {
            cadence.min(QUIET_TAIL)
        } else if self.last_frame.is_some() && self.evidence == PresenceEvidence::Empty {
            empty_cadence
        } else if self.last_frame.is_some() && self.nearby_motion {
            cadence.saturating_mul(2)
        } else {
            cadence
        };
        self.last_probe.and_then(|last| last.checked_add(wait))
    }

    pub(super) fn timer_deadline(&self, cadence: Duration) -> Option<Instant> {
        // Wait for a full interval and allow a slow stream to deliver its next frame.
        // A healthy stream runs due checks as frames arrive.
        if let Some(last_frame) = self.last_frame {
            let normal_probe = self.last_probe?.checked_add(cadence)?;
            let stream_timeout = last_frame.checked_add(FRAME_TIMEOUT.max(cadence))?;
            Some(normal_probe.max(stream_timeout))
        } else {
            self.probe_deadline(cadence, cadence)
        }
    }

    pub(super) fn finish_processing(&mut self, started: Instant, finished: Instant) {
        // Time spent inside the detector does not mean the camera stopped streaming.
        if self.last_frame == Some(started) {
            self.last_frame = Some(finished);
        }
        if self.last_probe == Some(started) {
            self.last_probe = Some(finished);
        }
    }

    pub(super) fn frame(
        &mut self,
        now: Instant,
        sample: Option<MotionSample>,
        cadence: Duration,
        empty_cadence: Duration,
        display_dark: bool,
    ) -> bool {
        let was_supported = self.last_frame.is_some();
        self.last_frame = sample.map(|_| now);
        if display_dark {
            self.burst = None;
        } else {
            self.dark_motion = None;
        }
        let recent = |at: Instant| now.saturating_duration_since(at) < QUIET_TAIL;
        let burst_probe = match sample {
            Some(motion) if display_dark => {
                self.dark_probe(now, motion.last_motion.filter(|at| recent(*at)))
            }
            Some(motion) if self.evidence == PresenceEvidence::Occupied => {
                self.early_probe |= motion.last_large_change_in_region.is_some_and(recent);
                self.nearby_motion |= motion.last_motion_in_region.is_some_and(recent);
                false
            }
            Some(motion) => self.burst_probe(now, motion.last_motion.is_some_and(recent)),
            None => {
                self.early_probe |= was_supported && self.evidence == PresenceEvidence::Occupied;
                self.nearby_motion = false;
                false
            }
        };
        burst_probe
            || self
                .probe_deadline(cadence, empty_cadence)
                .is_some_and(|deadline| now >= deadline)
    }

    fn dark_probe(&mut self, now: Instant, motion: Option<Instant>) -> bool {
        let previous = self.dark_motion;
        let last = previous.max(motion);
        self.dark_motion = last.filter(|last| now.saturating_duration_since(*last) < QUIET_TAIL);
        let Some(last) = self.dark_motion else {
            return false;
        };

        let new_burst = previous.is_none_or(|at| last.saturating_duration_since(at) >= QUIET_TAIL);
        new_burst
            || self
                .last_probe_started
                .is_none_or(|start| now.saturating_duration_since(start) >= DARK_RETRY_INTERVAL)
    }

    fn burst_probe(&mut self, now: Instant, moving: bool) -> bool {
        let Some(burst) = self.burst.as_mut() else {
            if moving {
                self.burst = Some(Burst {
                    started: now,
                    last_motion: now,
                    quiet_since: None,
                });
            }
            return moving;
        };

        if moving {
            burst.last_motion = now;
            burst.quiet_since = None;
        } else {
            let quiet_since = *burst.quiet_since.get_or_insert(now);
            // Gaps between processed frames can include motion.
            if now.saturating_duration_since(quiet_since) >= QUIET_TAIL {
                self.burst = None;
                return false;
            }
        }
        now.saturating_duration_since(burst.started) < BURST_LIMIT
            && now.saturating_duration_since(burst.last_motion) <= QUIET_TAIL
            && self
                .last_probe
                .is_none_or(|last| now.saturating_duration_since(last) >= BURST_INTERVAL)
    }
}

impl Engine {
    pub fn with_frame_events(mut self, tx: Weak<Sender<Command>>) -> Self {
        let pending = Arc::new(AtomicBool::new(false));
        let queued = pending.clone();
        self.camera.set_frame_notifier(Arc::new(move || {
            if !queued.swap(true, Ordering::AcqRel)
                && let Some(tx) = tx.upgrade()
            {
                let _ = tx.send(Command::CameraFrame);
            }
        }));
        self.frame_pending = Some(pending);
        self
    }

    fn motion_active(&self) -> bool {
        self.frame_pending.is_some()
            && self.camera_open
            && !self.preview_hold
            && wants_camera(self.state())
    }

    fn empty_cadence(&self) -> Duration {
        if matches!(self.state(), State::Away | State::Deep) {
            self.away_cadence.saturating_mul(2)
        } else {
            self.cadence
        }
    }

    pub(super) fn motion_deadline(&self) -> Option<Instant> {
        if self.motion_active() {
            self.motion.timer_deadline(self.cadence)
        } else {
            None
        }
    }

    pub(super) fn tick_interval(&self) -> Duration {
        if self.preview_hold {
            PREVIEW_CADENCE
        } else if self.state() == State::Active || self.motion_active() {
            self.cadence.min(INPUT_POLL)
        } else {
            self.cadence
        }
    }

    pub(super) fn scheduled_tick(&mut self, now: Instant) -> State {
        if self.frame_pending.is_none() || self.preview_hold || self.state() == State::Degraded {
            return self.tick(now);
        }
        let idle = self.idle.idle_for();
        if !self.camera_open || self.machine.input_active(idle) {
            return self.step_machine(idle, None, now);
        }
        self.motion.start(now);
        if self
            .motion_deadline()
            .is_some_and(|deadline| now >= deadline)
        {
            self.motion.last_frame = None;
            self.arm_wake_capture();
            if let Some(face) = self.camera.probe_for_presence() {
                return self.step_machine(self.idle.idle_for(), Some(face), now);
            }
            self.motion.last_probe = Some(now);
        }
        self.state()
    }

    pub(super) fn on_camera_frame(&mut self, now: Instant) -> State {
        if let Some(pending) = &self.frame_pending {
            pending.store(false, Ordering::Release);
        }
        if !self.motion_active() {
            return self.state();
        }
        let idle = self.idle.idle_for();
        if self.machine.input_active(idle) {
            return self.step_machine(idle, None, now);
        }

        self.motion.start(now);
        self.arm_wake_capture();
        let cadence = self.cadence;
        let empty_cadence = self.empty_cadence();
        let display_dark =
            matches!(self.state(), State::Away | State::Deep) || self.new_windows_sleep().is_some();
        let face = self.camera.probe_motion(now, &mut |sample| {
            self.motion
                .frame(now, sample, cadence, empty_cadence, display_dark)
        });
        match face {
            Some(face) => self.step_machine(self.idle.idle_for(), Some(face), now),
            None => self.state(),
        }
    }

    pub(super) fn record_motion_probe(
        &mut self,
        now: Instant,
        face: Option<FaceResult>,
        person: bool,
    ) {
        if !self.motion_active() {
            return;
        }
        self.motion.start(now);
        let Some(face) = face else { return };
        let body_counts = self.detector == "person" && person;
        let evidence = if face == FaceResult::Unknown && !body_counts {
            PresenceEvidence::Unverified
        } else {
            self.machine.presence_evidence()
        };
        let region = (evidence == PresenceEvidence::Occupied)
            .then(|| self.motion_region(body_counts))
            .flatten();
        self.camera.set_motion_region(region);
        self.motion.probed(now, evidence);
    }

    fn motion_region(&self, body_counts: bool) -> Option<MotionRegion> {
        if body_counts
            && let Some(person) = self
                .camera
                .person_boxes()
                .into_iter()
                .flatten()
                .filter(|b| at_desk(std::slice::from_ref(*b), &self.desk_rule))
                .max_by(|a, b| a.area().total_cmp(&b.area()))
        {
            return Some(MotionRegion {
                x: person.x,
                y: person.y,
                width: person.w,
                height: person.h,
            });
        }
        self.camera.last_face_region()
    }
}
