use crate::config::PresenceConfig;
use crate::core::types::{Command, DisplayLevel, Effect, FaceResult, PresenceEvidence, State};
use degraded::Retry;
use std::time::{Duration, Instant};

mod degraded;

/// Probes a just-opened camera gets to deliver its first frame before its
/// Unknowns count as a fault. A stream that has just started often has no
/// frame ready for the first probe or two. Used on every open: going to
/// Watching, and each retry out of Degraded.
const START_PROBES: u8 = 5;

/// How long after a wake from `Deep` a camera dropout is not a camera fault.
/// A webcam on the monitor's USB hub blinked out for about 2 s as the test
/// monitor woke from standby.
const POWER_BLIP: Duration = Duration::from_secs(10);
const POWER_CAMERA_STALL: Duration = Duration::from_secs(2);
const POWER_CAMERA_RETRY: Duration = Duration::from_secs(8);

/// Spec §4.6 — a camera-triggered restore holds probation for
/// `wake_probation` until confirmed or expired. `fallback` is the rung the
/// machine returns to on expiry.
#[derive(Debug, Clone, Copy)]
struct Probation {
    since: Instant,
    fallback: State,
}

/// A camera wake taken at its word (`confirm_wakes = false`). It holds
/// nothing on screen; it is kept only to report the wake's confirmation and
/// to excuse the power blip after a wake from `Deep`.
#[derive(Debug, Clone, Copy)]
struct Sighting {
    at: Instant,
    from: State,
    confirmed: bool,
}

/// A camera wake's lifecycle, reported for the tick it happened on so that
/// things outside the machine (the greeting chime, for one) can follow it
/// without re-deriving the machine's own rules about what counts as a face.
///
/// `from` is the rung the wake left. A wake ended by input reports nothing:
/// input goes straight to `Active`, which callers can see from the state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeEvent {
    /// The display was restored and probation started.
    Woke { from: State },
    /// Probation was confirmed by `face_confirm` consecutive faces.
    Confirmed { from: State },
    /// Probation ran out unconfirmed; the machine fell back to `from`.
    Lapsed { from: State },
}

/// How far VISOR has got towards dimming, in the units of the tuning
/// window's rail: seconds since the last input, where once the camera is open
/// only time *without a face* counts. A marker on the rail is passed exactly
/// when the machine steps down that rung, which a plain idle timer would not
/// manage: it would sail past "Dim" while the user sat reading.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Progress {
    /// When `secs` was measured.
    pub at: Instant,
    pub secs: f32,
    /// Whether the clock is moving. False while a face is in view (the
    /// streak is cleared, so progress holds at "camera opens") and while it
    /// is pinned to the marker of a rung already reached.
    pub running: bool,
}

impl Progress {
    /// Where the bar should be drawn at `now`, extrapolated from the last
    /// measurement so it moves smoothly between engine ticks.
    pub fn secs_at(&self, now: Instant) -> f32 {
        if self.running {
            self.secs + now.saturating_duration_since(self.at).as_secs_f32()
        } else {
            self.secs
        }
    }

    /// Stopped where it is at `now`: what the window shows while the preview
    /// holds the machine still.
    pub fn frozen(self, now: Instant) -> Self {
        Progress {
            at: now,
            secs: self.secs_at(now),
            running: false,
        }
    }
}

pub struct Machine {
    cfg: PresenceConfig,
    dim_level: u8,
    state: State,
    miss_streak_start: Option<Instant>,
    face_run: u8,
    probation: Option<Probation>,
    /// The latest camera wake when `confirm_wakes` is off. Dropped as soon as
    /// the machine is anywhere but `Watching`.
    sighting: Option<Sighting>,
    /// What the most recent `step` did to a camera wake, if anything.
    wake_event: Option<WakeEvent>,
    unknown_run: u8,
    /// Probes left in the start-up window of a just-opened camera. Zero once
    /// the stream has delivered a frame.
    start_probes_left: u8,
    /// Whether the camera has delivered a frame since it was last opened. An
    /// Unknown after that is a dropped stream, which gets one restart.
    delivered: bool,
    power_camera_retry_at: Option<Instant>,
    /// Set by the engine while the display layer is still settling after a
    /// power change. See `set_display_settling`.
    display_settling: bool,
    /// The camera retry clock while `Degraded`. See `degraded`.
    retry: Option<Retry>,
    /// Spec §7 `hold_awake_while_present`. Off by default.
    awake_hold: bool,
    /// Last value of `SetAwakeHold` actually emitted, so the effect is only
    /// re-emitted on change (ruling F5(b)).
    awake_hold_asserted: bool,
}

impl Machine {
    pub fn new(cfg: PresenceConfig, dim_level: u8) -> Self {
        Self {
            cfg,
            dim_level,
            state: State::Active,
            miss_streak_start: None,
            face_run: 0,
            probation: None,
            sighting: None,
            wake_event: None,
            unknown_run: 0,
            start_probes_left: 0,
            delivered: false,
            power_camera_retry_at: None,
            display_settling: false,
            retry: None,
            awake_hold: false,
            awake_hold_asserted: false,
        }
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub(super) fn input_active(&self, idle: Duration) -> bool {
        idle < self.cfg.idle_grace
    }

    pub(super) fn camera_wake_ready(&self) -> bool {
        self.state == State::Watching && self.face_run >= self.cfg.wake_confirm
    }

    pub(super) fn presence_evidence(&self) -> PresenceEvidence {
        if self.probation.is_some() || self.sighting.is_some_and(|s| !s.confirmed) {
            PresenceEvidence::Acquiring
        } else if self.state == State::Watching && self.face_run >= self.cfg.face_confirm {
            PresenceEvidence::Occupied
        } else if self.face_run > 0 {
            PresenceEvidence::Acquiring
        } else {
            PresenceEvidence::Empty
        }
    }

    /// Where the machine is on the rail. `None` while paused or degraded,
    /// when nothing is counting down at all.
    ///
    /// A rung already reached sets a floor: the ladder only moves down, so a
    /// face that clears the streak without waking the screen must not drag
    /// the bar back left of a marker the screen has already passed.
    pub fn progress(&self, idle: Duration, now: Instant) -> Option<Progress> {
        let grace = self.cfg.idle_grace.as_secs_f32();
        let (secs, running) = match self.state {
            State::Paused | State::Degraded => return None,
            State::Active => (idle.as_secs_f32().min(grace), true),
            state => {
                let reached = match state {
                    State::Dimmed => self.cfg.dim_after,
                    State::Away => self.cfg.away_after,
                    State::Deep => self.cfg.deep_after,
                    _ => Duration::ZERO,
                };
                let floor = grace + reached.as_secs_f32();
                match self.miss_streak_start {
                    Some(start) => {
                        let along = grace + now.saturating_duration_since(start).as_secs_f32();
                        (along.max(floor), along >= floor)
                    }
                    None => (floor, false),
                }
            }
        };
        Some(Progress {
            at: now,
            secs,
            running,
        })
    }

    /// What the most recent `step` did to a camera wake: started one,
    /// confirmed one, or let one lapse. `None` on every other tick.
    pub fn wake_event(&self) -> Option<WakeEvent> {
        self.wake_event
    }

    /// Enable spec §7 hold_awake_while_present.
    pub fn set_awake_hold(&mut self, enabled: bool) {
        self.awake_hold = enabled;
    }

    /// Whether the display is still settling after VISOR powered it down or
    /// woke it. The monitor re-enumerates then, and a webcam on its USB hub
    /// drops out with it, for longer than `POWER_BLIP` on the test monitor.
    pub fn set_display_settling(&mut self, settling: bool) {
        self.display_settling = settling;
    }

    /// Spec §7 — `SetAwakeHold` is emitted only when the presence-derived
    /// value actually changes, never on every tick (ruling F5(b)); otherwise
    /// it would break the `assert!(fx.is_empty())` tests from Tasks 2-4
    /// whenever the hold is enabled.
    fn awake_hold_effect(&mut self, new_state: State) -> Option<Effect> {
        if !self.awake_hold {
            return None;
        }
        let present = matches!(new_state, State::Active | State::Watching);
        if present == self.awake_hold_asserted {
            return None;
        }
        self.awake_hold_asserted = present;
        Some(Effect::SetAwakeHold(present))
    }

    fn recover_from_fault(&mut self) -> Vec<Effect> {
        self.state = State::Active;
        self.miss_streak_start = None;
        self.face_run = 0;
        self.unknown_run = 0;
        self.probation = None;
        self.retry = None;
        Vec::new()
    }

    pub fn command(&mut self, cmd: Command, _now: Instant) -> (State, Vec<Effect>) {
        match cmd {
            Command::Pause if self.state != State::Paused => {
                self.state = State::Paused;
                self.miss_streak_start = None;
                self.face_run = 0;
                self.probation = None;
                // `step` returns immediately while Paused, so this is the only
                // chance to release the hold. Without it, pausing VISOR would
                // keep the system awake for the whole duration of the pause.
                let mut fx = vec![Effect::SetDisplay(DisplayLevel::Full), Effect::CloseCamera];
                if let Some(e) = self.awake_hold_effect(self.state) {
                    fx.push(e);
                }
                (self.state, fx)
            }
            Command::Resume if self.state == State::Paused => {
                self.state = State::Active;
                let mut fx = Vec::new();
                if let Some(e) = self.awake_hold_effect(self.state) {
                    fx.push(e);
                }
                (self.state, fx)
            }
            _ => (self.state, Vec::new()),
        }
    }

    /// Spec §4.2 — a face smaller than `min_face_ratio` is not presence.
    fn normalise(&self, face: FaceResult) -> FaceResult {
        match face {
            FaceResult::Face { largest_ratio, .. } if largest_ratio < self.cfg.min_face_ratio => {
                FaceResult::NoFace
            }
            other => other,
        }
    }

    /// Spec §4.3 — maintain the miss streak.
    fn update_streak(&mut self, face: FaceResult, now: Instant) {
        match face {
            FaceResult::Face { .. } => {
                self.face_run = self.face_run.saturating_add(1);
                // On a lit screen, what is enough to wake it is enough to hold
                // it. Holding only on `face_confirm` sightings in a row let a
                // flickering detector run the countdown out on someone it
                // kept seeing (16 Dec 2026), then wake them seconds later.
                // A wake on probation still needs `face_confirm`, so a false
                // sighting on a dark screen does not restart the countdown.
                let holds = if self.state == State::Watching && self.probation.is_none() {
                    self.cfg.face_confirm.min(self.cfg.wake_confirm)
                } else {
                    self.cfg.face_confirm
                };
                if self.face_run >= holds {
                    self.miss_streak_start = None;
                }
            }
            FaceResult::Unknown => {
                self.face_run = 0;
                self.miss_streak_start = None;
            }
            FaceResult::NoFace => {
                self.face_run = 0;
                if self.miss_streak_start.is_none() {
                    self.miss_streak_start = Some(now);
                }
            }
        }
    }

    fn streak_for(&self, now: Instant) -> Duration {
        self.miss_streak_start
            .map(|s| now.saturating_duration_since(s))
            .unwrap_or(Duration::ZERO)
    }

    /// The state the ladder says we should be in for a given streak length.
    fn rung_for(&self, streak: Duration) -> State {
        if streak >= self.cfg.deep_after {
            State::Deep
        } else if streak >= self.cfg.away_after {
            State::Away
        } else if streak >= self.cfg.dim_after {
            State::Dimmed
        } else {
            State::Watching
        }
    }

    /// Position on the reduction ladder; larger means further down (darker).
    /// States that are not ladder rungs (Active, Paused, Degraded) have no ordinal.
    fn rung_ordinal(state: State) -> Option<u8> {
        match state {
            State::Watching => Some(0),
            State::Dimmed => Some(1),
            State::Away => Some(2),
            State::Deep => Some(3),
            _ => None,
        }
    }

    fn effects_for_rung(&self, rung: State) -> Vec<Effect> {
        match rung {
            State::Watching => vec![Effect::SetDisplay(DisplayLevel::Full)],
            State::Dimmed => vec![Effect::SetDisplay(DisplayLevel::Dim(self.dim_level))],
            State::Away => vec![
                Effect::SetDisplay(DisplayLevel::Black),
                Effect::SetSampleInterval(self.cfg.away_sample),
            ],
            State::Deep => vec![Effect::SetDisplay(DisplayLevel::Off)],
            _ => Vec::new(),
        }
    }

    pub fn step(&mut self, idle: Duration, face: FaceResult, now: Instant) -> (State, Vec<Effect>) {
        self.step_sensed(idle, face, false, now)
    }

    /// `step`, plus whether the person detector saw someone at the
    /// desk on this tick (see `sense::person`).
    ///
    /// Only `detector = "person"` acts on it, and then it counts exactly as a
    /// face would: it wakes, confirms and holds the screen. In `"both"` it is
    /// logged by the engine and ignored here, so shadow mode cannot change
    /// what VISOR does.
    pub fn step_sensed(
        &mut self,
        idle: Duration,
        face: FaceResult,
        person: bool,
        now: Instant,
    ) -> (State, Vec<Effect>) {
        self.wake_event = None;
        if self.state == State::Paused {
            return (self.state, Vec::new());
        }
        if self.state != State::Watching {
            self.sighting = None;
        }

        if self.state == State::Degraded {
            // Spec §4.7 — the camera is retried on a backing-off clock; a
            // non-Unknown result on a retry returns to Active.
            //
            // Ruling: this check sits ahead of the `input_active` and
            // `state == State::Active` blocks below, so returning input does
            // NOT itself lift Degraded. That is intentional: input does not
            // repair a broken camera, and Degraded has already restored the
            // display to full and closed the camera, so there is nothing for
            // input to fix.
            return self.step_degraded(face, now);
        }

        let face = if self.cfg.detector == "person" {
            match (person, face) {
                // The desk rule already checked the size of the body.
                (true, _) => FaceResult::Face {
                    count: 1,
                    largest_ratio: 1.0,
                },
                (false, FaceResult::Unknown) => FaceResult::Unknown,
                (false, _) => FaceResult::NoFace,
            }
        } else {
            self.normalise(face)
        };
        let mut fx = Vec::new();

        if self.input_active(idle) {
            if self.state != State::Active {
                self.state = State::Active;
                self.miss_streak_start = None;
                self.face_run = 0;
                self.probation = None;
                fx.push(Effect::SetDisplay(DisplayLevel::Full));
                fx.push(Effect::CloseCamera);
            }
            if let Some(e) = self.awake_hold_effect(self.state) {
                fx.push(e);
            }
            return (self.state, fx);
        }

        if self.state == State::Active {
            self.state = State::Watching;
            self.miss_streak_start = None;
            self.face_run = 0;
            self.probation = None;
            self.start_probes_left = START_PROBES;
            self.delivered = false;
            self.power_camera_retry_at = None;
            fx.push(Effect::OpenCamera);
            fx.push(Effect::SetSampleInterval(self.cfg.sample_interval));
            if let Some(e) = self.awake_hold_effect(self.state) {
                fx.push(e);
            }
            return (self.state, fx);
        }

        // Spec §4.7 — three consecutive Unknowns mean we can no longer tell.
        // Leaving the screen dark would be the harmful outcome.
        // Ruling F4: this must sit below the Active early-return above. A
        // closed camera (the common case, in Active) reports Unknown by
        // design, and counting those ticks would degrade every run by its
        // third tick. Placing it here means unknown_run only accumulates
        // while the camera is genuinely open (Watching/Dimmed/Away/Deep).
        //
        // Not counted while the panel is powered down, or just after waking
        // it: a webcam on the monitor's USB hub can vanish with the panel and
        // blink out as it wakes. That is no camera fault, and input still
        // wakes the screen, so giving up on the camera would only lose the
        // camera wakes.
        //
        // Nor counted inside a just-opened camera's start-up window
        // (`START_PROBES`): no frame yet is a slow start, not a fault.
        //
        // A stream that has delivered frames and then goes Unknown has
        // dropped, and does not come back by itself. It is restarted once
        // (with a fresh start-up window) before anything counts. One that
        // never delivers again then degrades as before.
        let deep_wake = self.probation.filter(|p| p.fallback == State::Deep);
        let deep_sighting = self.sighting.filter(|s| s.from == State::Deep);
        let power_blip = self.state == State::Deep
            || self.display_settling
            || deep_wake.is_some_and(|p| now.saturating_duration_since(p.since) < POWER_BLIP)
            || deep_sighting.is_some_and(|s| now.saturating_duration_since(s.at) < POWER_BLIP);
        let starting = self.start_probes_left > 0;
        if face == FaceResult::Unknown
            && power_blip
            && (self.state == State::Deep || deep_wake.is_some())
        {
            // A detached capture stream may stay stalled after the hub comes back.
            let retry_at = self
                .power_camera_retry_at
                .get_or_insert(now + POWER_CAMERA_STALL);
            if now >= *retry_at {
                *retry_at = now + POWER_CAMERA_RETRY;
                self.start_probes_left = START_PROBES;
                self.delivered = false;
                tracing::info!(state = ?self.state, "camera restart during display power change");
                fx.extend([Effect::CloseCamera, Effect::OpenCamera]);
            }
        } else if matches!(face, FaceResult::Unknown) && !power_blip && starting {
            self.start_probes_left -= 1;
        } else if matches!(face, FaceResult::Unknown) && !power_blip && self.delivered {
            self.delivered = false;
            self.start_probes_left = START_PROBES;
            tracing::info!(state = ?self.state, "camera restart");
            self.update_streak(face, now);
            return (self.state, vec![Effect::CloseCamera, Effect::OpenCamera]);
        } else if matches!(face, FaceResult::Unknown) && !power_blip {
            self.unknown_run = self.unknown_run.saturating_add(1);
            if self.unknown_run >= 3 {
                self.state = State::Degraded;
                // The retry clock measures time since VISOR gave up, so it
                // starts here, at the tick that enters Degraded and closes
                // the camera.
                self.retry = Some(Retry::new(now));
                self.probation = None;
                self.miss_streak_start = None;
                let mut fx = vec![Effect::SetDisplay(DisplayLevel::Full), Effect::CloseCamera];
                if let Some(e) = self.awake_hold_effect(self.state) {
                    fx.push(e);
                }
                return (self.state, fx);
            }
        } else if !matches!(face, FaceResult::Unknown) {
            self.power_camera_retry_at = None;
            self.unknown_run = 0;
            self.start_probes_left = 0;
            self.delivered = true;
        }

        self.update_streak(face, now);

        // A sighting is reported confirmed by the same faces that would have
        // confirmed a probation, so the chime treats both modes alike.
        if let Some(s) = self.sighting.as_mut()
            && !s.confirmed
            && self.face_run >= self.cfg.face_confirm
        {
            s.confirmed = true;
            self.wake_event = Some(WakeEvent::Confirmed { from: s.from });
        }

        // Spec §4.6 — a camera-triggered restore is on probation until a
        // second hit confirms it.
        if let Some(p) = self.probation {
            let confirmed = self.face_run >= self.cfg.face_confirm;
            let elapsed = now.saturating_duration_since(p.since);
            // A slow panel can still be settling when a short wake trial ends.
            let settling = p.fallback == State::Deep
                && self.display_settling
                && elapsed < self.cfg.wake_probation.saturating_add(POWER_BLIP);
            if confirmed {
                self.probation = None;
                self.wake_event = Some(WakeEvent::Confirmed { from: p.fallback });
            } else if elapsed >= self.cfg.wake_probation && !settling {
                self.probation = None;
                self.wake_event = Some(WakeEvent::Lapsed { from: p.fallback });
                self.state = p.fallback;
                fx.extend(self.effects_for_rung(p.fallback));
                if let Some(e) = self.awake_hold_effect(self.state) {
                    fx.push(e);
                }
                return (self.state, fx);
            } else {
                if let Some(e) = self.awake_hold_effect(self.state) {
                    fx.push(e);
                }
                return (self.state, fx);
            }
        }

        let reduced = matches!(self.state, State::Dimmed | State::Away | State::Deep);
        let waking =
            matches!(face, FaceResult::Face { .. }) && self.face_run >= self.cfg.wake_confirm;

        // Spec §4.5 — restore to Full in a single step from any rung.
        if reduced && waking {
            if self.cfg.confirm_wakes {
                self.probation = Some(Probation {
                    since: now,
                    fallback: self.state,
                });
            } else {
                // A normal return: the ladder starts again from the top, so
                // a sighting of nobody dims before it goes dark.
                self.miss_streak_start = None;
                self.sighting = Some(Sighting {
                    at: now,
                    from: self.state,
                    confirmed: false,
                });
            }
            self.wake_event = Some(WakeEvent::Woke { from: self.state });
            self.state = State::Watching;
            fx.push(Effect::SetDisplay(DisplayLevel::Full));
            fx.push(Effect::SetSampleInterval(self.cfg.sample_interval));
            if let Some(e) = self.awake_hold_effect(self.state) {
                fx.push(e);
            }
            return (self.state, fx);
        }

        // Ladder fall-through — downward-only, per ruling F3 (Task 3). Do NOT
        // replace this with `if rung != self.state`.
        let rung = self.rung_for(self.streak_for(now));
        let deeper = match (Self::rung_ordinal(self.state), Self::rung_ordinal(rung)) {
            (Some(current), Some(next)) => next > current,
            _ => false,
        };
        if deeper {
            self.state = rung;
            fx.extend(self.effects_for_rung(rung));
        }
        if let Some(e) = self.awake_hold_effect(self.state) {
            fx.push(e);
        }
        (self.state, fx)
    }
}

#[cfg(test)]
mod tests;
