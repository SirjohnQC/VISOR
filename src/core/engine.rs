use crate::actions::DisplayControl;
use crate::actions::chime::{Chime, NoChime};
use crate::actions::speaker_standby::SpeakerStandby;
use crate::config::{ChimeConfig, Config, SpeakerStandbyConfig};
use crate::core::check::{CameraVerdict, camera_verdict};
use crate::core::machine::{Machine, Progress, WakeEvent};
use crate::core::types::{Command, DisplayLevel, Effect, FaceResult, State};
use crate::sense::camera::Camera;
use crate::sense::idle::IdleSource;
use crate::sense::person::{DeskRule, at_desk};
use crate::sense::preview::PreviewFrame;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod motion;

use motion::MotionSchedule;

impl State {
    pub fn as_u8(self) -> u8 {
        match self {
            State::Active => 0,
            State::Watching => 1,
            State::Dimmed => 2,
            State::Away => 3,
            State::Deep => 4,
            State::Paused => 5,
            State::Degraded => 6,
        }
    }
    pub fn from_u8(v: u8) -> State {
        match v {
            1 => State::Watching,
            2 => State::Dimmed,
            3 => State::Away,
            4 => State::Deep,
            5 => State::Paused,
            6 => State::Degraded,
            _ => State::Active,
        }
    }
}

/// Where the engine publishes the result of a `CheckCamera` run for the tray
/// to display. The engine owns the camera, so only it can run the probe.
pub type CheckSlot = Arc<Mutex<Option<String>>>;

/// Where the engine publishes its progress towards dimming, for the tuning
/// window's rail. `None` while nothing is counting down (paused, degraded).
pub type ProgressSlot = Arc<Mutex<Option<Progress>>>;

/// Set by the message pump while the display is still settling after VISOR
/// powered it down or woke it (`Resolver::in_power_change`). The `Resolver`
/// lives on the pump thread, so this flag is how the engine learns of it.
pub type SettlingFlag = Arc<AtomicBool>;

/// How many frames a camera check samples, and how long it waits between them.
/// Two seconds total: long enough for exposure to settle and for the user to be
/// looking at the screen, short enough that blocking the tick loop is harmless.
/// Tick interval while the tuning preview is held: about 10 frames a second.
/// Each tick runs face detection (and the person model when it is on), so
/// faster would cost real CPU for little visible gain.
const PREVIEW_CADENCE: Duration = Duration::from_millis(100);

/// How often to ask again for a camera wake while Windows still reports the
/// display off and someone is in view. A wake still being tried ignores the
/// request, so this only restarts one that gave up.
const CAMERA_WAKE_REPEAT: Duration = Duration::from_secs(10);

const CHECK_SAMPLES: usize = 10;
const CHECK_INTERVAL: Duration = Duration::from_millis(200);

pub struct Engine {
    machine: Machine,
    idle: Arc<dyn IdleSource + Sync>,
    camera: Box<dyn Camera>,
    display: Box<dyn DisplayControl>,
    last_windows_wake: Option<u32>,
    /// When the engine last asked the display to wake for the camera.
    last_camera_wake: Option<Instant>,
    wake_images_enabled: bool,
    camera_open: bool,
    cadence: Duration,
    away_cadence: Duration,
    frame_pending: Option<Arc<AtomicBool>>,
    motion: MotionSchedule,
    /// Kept alongside the machine so `check_camera` can judge against the same
    /// threshold the machine uses. Updated on reload.
    min_face_ratio: f32,
    /// While set, the camera is held open for the tuning window and VISOR does
    /// not act on what it sees. See `set_preview_hold`.
    preview_hold: bool,
    preview_tx: Option<Sender<PreviewFrame>>,
    progress_slot: Option<ProgressSlot>,
    display_settling: Option<SettlingFlag>,
    /// The last progress published, kept so a preview hold can freeze it.
    progress: Option<Progress>,
    chime: Box<dyn Chime>,
    chime_cfg: ChimeConfig,
    speaker_standby: Option<SpeakerStandby>,
    speaker_standby_cfg: SpeakerStandbyConfig,
    /// When the greeting last played, for `ChimeConfig::cooldown`. Survives
    /// a reload: rewriting the config is not a reason to greet again.
    last_chime: Option<Instant>,
    /// `PresenceConfig::detector` and the desk rule built from its
    /// `person_*` numbers.
    detector: String,
    desk_rule: DeskRule,
}

/// Whether a state legitimately has the camera open.
///
/// Used only to decide whether dropping a preview hold should shut the lens:
/// closing one the machine still needs would strip it of its input, and
/// leaving one open that it never wanted would quietly break the promise the
/// camera LED makes.
fn wants_camera(state: State) -> bool {
    matches!(
        state,
        State::Watching | State::Dimmed | State::Away | State::Deep
    )
}

impl Engine {
    pub fn new(
        cfg: Config,
        idle: Arc<dyn IdleSource + Sync>,
        camera: Box<dyn Camera>,
        display: Box<dyn DisplayControl>,
    ) -> Self {
        let mut engine = Self {
            machine: Self::build_machine(&cfg),
            idle,
            camera,
            display,
            last_windows_wake: None,
            last_camera_wake: None,
            wake_images_enabled: crate::logging::high(&cfg.log.level),
            camera_open: false,
            cadence: Duration::from_secs(1),
            away_cadence: cfg.presence.away_sample,
            frame_pending: None,
            motion: MotionSchedule::default(),
            min_face_ratio: cfg.presence.min_face_ratio,
            preview_hold: false,
            preview_tx: None,
            progress_slot: None,
            display_settling: None,
            progress: None,
            chime: Box::new(NoChime),
            chime_cfg: cfg.chime.clone(),
            speaker_standby: None,
            speaker_standby_cfg: cfg.speaker_standby,
            last_chime: None,
            detector: cfg.presence.detector.clone(),
            desk_rule: cfg.presence.desk_rule(),
        };
        engine
            .camera
            .set_face_detection(engine.detector != "person");
        engine.camera.set_person_detector(engine.detector != "face");
        engine
    }

    /// What plays the greeting. Without this the engine stays silent, which
    /// is what every test that is not about the chime wants.
    pub fn with_chime(mut self, chime: Box<dyn Chime>) -> Self {
        self.chime = chime;
        self
    }

    pub fn with_speaker_standby(mut self, standby: SpeakerStandby) -> Self {
        self.speaker_standby = Some(standby);
        self
    }

    fn update_speaker_standby(&mut self, deep: bool) {
        if let Some(speaker) = self.speaker_standby.as_mut() {
            speaker.update(deep.then_some(&self.speaker_standby_cfg));
        }
    }

    /// Greet a wake from `Deep`, the powered-off panel. Only `Deep`: the other
    /// rungs restore so quickly that a sound would be noise.
    ///
    /// Every camera wake is a face now, or in person mode a person at the
    /// desk counted as one, so it is greeted at once. The old arrival wake
    /// waited for a face because a lighting change could set it off; the
    /// person detector recognises a body, not a change in the picture.
    fn greet_on_wake(&mut self, event: Option<WakeEvent>, now: Instant) {
        if let Some(WakeEvent::Woke { from: State::Deep }) = event {
            self.greet(now);
        }
    }

    /// Play the greeting, unless it is off or played too recently.
    fn greet(&mut self, now: Instant) {
        if !self.chime_cfg.enabled {
            return;
        }
        if let Some(last) = self.last_chime
            && now.saturating_duration_since(last) < self.chime_cfg.cooldown
        {
            tracing::debug!("chime skipped: inside cooldown");
            return;
        }
        self.last_chime = Some(now);
        self.chime.play(&self.chime_cfg);
    }

    /// Where preview frames go. The window lives on the pump thread, so this
    /// is the same shape as `ChannelDisplay` in the other direction: plain
    /// data crosses, the `!Send` camera stays here.
    pub fn with_preview(mut self, tx: Sender<PreviewFrame>) -> Self {
        self.preview_tx = Some(tx);
        self
    }

    pub fn with_progress(mut self, slot: ProgressSlot) -> Self {
        self.progress_slot = Some(slot);
        self
    }

    pub fn with_display_settling(mut self, flag: SettlingFlag) -> Self {
        self.display_settling = Some(flag);
        self
    }

    fn publish_progress(&mut self, progress: Option<Progress>) {
        self.progress = progress;
        if let Some(slot) = self.progress_slot.as_ref()
            && let Ok(mut p) = slot.lock()
        {
            *p = progress;
        }
    }

    /// Hold the camera open for the tuning window, or let it go.
    ///
    /// Turning it on restores the display first. `min_face_ratio` cannot be
    /// tuned on a screen VISOR is still holding dim, and the machine dims
    /// precisely when nobody is at the keyboard -- which is not true of
    /// someone dragging a slider, but the machine has no way to know that.
    ///
    /// While held, `tick` does not step the machine at all: VISOR watches
    /// without acting. That is the honest reading of "the preview is open",
    /// and it is what the scrim across the plate promises the user.
    pub fn set_preview_hold(&mut self, on: bool) {
        if self.preview_hold == on {
            return;
        }
        self.preview_hold = on;
        self.motion = MotionSchedule::default();
        self.camera.set_preview(on);
        if on {
            self.update_speaker_standby(false);
            self.display.apply(DisplayLevel::Full);
            if !self.camera_open {
                self.camera.open();
                self.camera_open = true;
            }
        } else if self.camera_open && !wants_camera(self.machine.state()) {
            self.camera.close();
            self.camera_open = false;
        }
        tracing::info!(hold = on, "preview hold");
    }

    fn build_machine(cfg: &Config) -> Machine {
        let mut machine = Machine::new(cfg.presence.clone(), cfg.display.dim_level);
        machine.set_awake_hold(cfg.display.hold_awake_while_present);
        machine
    }

    pub fn state(&self) -> State {
        self.machine.state()
    }

    /// Rebuild the machine from a new config, preserving nothing — a reload
    /// is a deliberate reset, and it always leaves the display lit (spec
    /// §2.1). The camera is closed too: the fresh machine starts in `Active`,
    /// which never has the camera open, so leaving it running would be a
    /// stale effect the new machine never asked for.
    pub fn reload(&mut self, cfg: Config) {
        self.update_speaker_standby(false);
        self.display.apply(DisplayLevel::Full);
        self.machine = Self::build_machine(&cfg);
        self.away_cadence = cfg.presence.away_sample;
        self.wake_images_enabled = crate::logging::high(&cfg.log.level);
        self.motion = MotionSchedule::default();
        self.min_face_ratio = cfg.presence.min_face_ratio;
        self.chime_cfg = cfg.chime.clone();
        self.speaker_standby_cfg = cfg.speaker_standby;
        self.detector = cfg.presence.detector.clone();
        self.desk_rule = cfg.presence.desk_rule();
        self.camera.set_face_detection(self.detector != "person");
        self.camera.set_person_detector(self.detector != "face");
        // The tuning window saves and reloads on every drag release, while the
        // preview is holding the camera open. Closing it here would blank the
        // preview under the user's hand, so a held camera stays open.
        if self.camera_open && !self.preview_hold {
            self.camera.close();
            self.camera_open = false;
        }
        tracing::info!("config reloaded");
    }

    /// One iteration. Separated from `run` so tests can drive it with a
    /// simulated clock instead of sleeping.
    pub fn tick(&mut self, now: Instant) -> State {
        if self.preview_hold {
            // Watch without acting. No machine step, so no transitions and
            // nothing touches the display.
            let _ = self.camera.probe();
            if let Some(mut frame) = self.camera.take_preview()
                && let Some(tx) = self.preview_tx.as_ref()
            {
                // Empty in face mode: the camera has no person detector then.
                if let Some(boxes) = self.camera.person_boxes() {
                    frame.mark_people(boxes, &self.desk_rule);
                }
                // A closed receiver just means the window went away.
                let _ = tx.send(frame);
            }
            // Nothing counts down while the preview holds the machine still,
            // so the bar must not creep towards a dim that will not come.
            self.publish_progress(self.progress.map(|p| p.frozen(now)));
            return self.machine.state();
        }
        let idle = self.idle.idle_for();
        let face = if self.camera_open {
            self.arm_wake_capture();
            let face = self.camera.probe_for_presence();
            if face.is_none() && !self.machine.input_active(idle) {
                return self.state();
            }
            face
        } else {
            None
        };
        self.step_machine(idle, face, now)
    }

    fn arm_wake_capture(&mut self) {
        let capture = self.wake_images_enabled
            && (matches!(self.state(), State::Away | State::Deep)
                || self.new_windows_sleep().is_some());
        self.camera.set_wake_capture(capture);
    }

    fn new_windows_sleep(&self) -> Option<u32> {
        self.display
            .windows_off()
            .filter(|seq| Some(*seq) != self.last_windows_wake)
    }

    fn step_machine(&mut self, idle: Duration, face: Option<FaceResult>, now: Instant) -> State {
        // At `debug` this is the only window into what the camera actually
        // sees, tick by tick -- the difference between "it saw you and stayed
        // put" and "it never saw anything". Log only actual probes to avoid
        // reporting `Unknown` for every second spent Active with the lens
        // deliberately shut.
        if let Some(face) = face {
            tracing::debug!(?face, state = ?self.machine.state(), "probe");
        }
        let person = face.is_some_and(|face| self.person_at_desk(face));
        let sensed = face.unwrap_or(FaceResult::Unknown);
        if let Some(flag) = self.display_settling.as_ref() {
            self.machine
                .set_display_settling(flag.load(Ordering::Relaxed));
        }
        let before = self.machine.state();
        let (state, mut effects) = self.machine.step_sensed(idle, sensed, person, now);
        let event = self.machine.wake_event();
        if state != before {
            tracing::info!(?before, after = ?state, face = ?sensed, person, idle_secs = idle.as_secs(), "state");
        }
        self.update_speaker_standby(state == State::Deep);
        let windows_sleep = self.new_windows_sleep();
        let mut frame = self.camera.take_wake_frame();
        // A wake that failed leaves the display off with no new report. On
        // 16 Dec 2026 the camera then saw the owner for 2 minutes while
        // nothing asked again, so ask again while someone is in view.
        let still_dark = self.display.windows_off().is_some()
            && self
                .last_camera_wake
                .is_some_and(|at| now.saturating_duration_since(at) >= CAMERA_WAKE_REPEAT);
        if matches!(event, Some(WakeEvent::Woke { .. }))
            || (face.is_some()
                && (windows_sleep.is_some() || still_dark)
                && self.machine.camera_wake_ready())
        {
            self.last_camera_wake = Some(now);
            if let Some(report) = windows_sleep {
                self.last_windows_wake = Some(report);
            }
            effects.retain(|e| *e != Effect::SetDisplay(DisplayLevel::Full));
            if let Some(frame) = &mut frame
                && let Some(boxes) = self.camera.person_boxes()
            {
                frame.mark_people(boxes, &self.desk_rule);
            }
            tracing::info!(?state, "camera requested full display");
            self.display.camera_wake(frame);
        } else if wants_camera(before) && state == State::Active && self.machine.input_active(idle)
        {
            effects.retain(|e| *e != Effect::SetDisplay(DisplayLevel::Full));
            self.display.input_wake();
        }
        self.apply(effects, state);
        self.record_motion_probe(now, face, person);
        self.greet_on_wake(event, now);
        self.publish_progress(self.machine.progress(idle, now));
        state
    }

    /// The person detector's verdict on this tick's frame, logged beside the
    /// face verdict so the two can be compared from the log. `false` when
    /// there is no verdict: no detector, or it could not run.
    fn person_at_desk(&self, face: FaceResult) -> bool {
        if self.detector == "face" {
            return false;
        }
        let state = self.machine.state();
        let Some(boxes) = self.camera.person_boxes() else {
            tracing::info!(?face, ?state, "person: no verdict");
            return false;
        };
        let at = at_desk(boxes, &self.desk_rule);
        match boxes.first() {
            Some(b) => tracing::info!(
                ?face,
                ?state,
                at_desk = at,
                score = b.score,
                area = b.area(),
                bottom_edge = b.touches_bottom(),
                "person"
            ),
            None => tracing::info!(?face, ?state, at_desk = at, "person: nobody"),
        }
        at
    }

    fn apply(&mut self, effects: Vec<Effect>, state: State) {
        for e in effects {
            match e {
                Effect::OpenCamera => {
                    if !self.camera_open {
                        // Logged so a user who wants to audit when the lens
                        // opens can read it off the log rather than take it
                        // on trust. This line is the request; the camera
                        // logs "camera stream started" once frames flow, or
                        // "camera open failed" if they never do.
                        tracing::info!(?state, "requesting camera");
                        self.camera.open();
                        self.camera_open = true;
                    }
                }
                Effect::CloseCamera => {
                    if self.camera_open {
                        self.camera.close();
                        self.camera_open = false;
                        self.motion = MotionSchedule::default();
                        tracing::info!(?state, "camera closed");
                    }
                }
                Effect::SetSampleInterval(d) => self.cadence = d,
                Effect::SetDisplay(level) => {
                    tracing::info!(?state, ?level, "display");
                    self.display.apply(level);
                }
                Effect::SetAwakeHold(on) => crate::actions::set_awake_hold(on),
            }
        }
    }

    /// Spec §2.1 — the process must never exit with the screen dark. Goes
    /// through `apply` so the shutdown transition is logged like every other
    /// one and the camera-close guard is not duplicated.
    fn shutdown(&mut self, state: State) {
        self.update_speaker_standby(false);
        self.apply(
            vec![Effect::SetDisplay(DisplayLevel::Full), Effect::CloseCamera],
            state,
        );
    }

    /// Blocking loop. Returns when a `Quit` command arrives or the channel
    /// closes.
    /// Probe the camera a few times and report what it can see.
    ///
    /// Opens the camera if it is closed and closes it again afterwards, so a
    /// check from `Active` -- the common case, where the camera is deliberately
    /// off -- does not leave it running. Blocks the tick loop for about two
    /// seconds; that is acceptable because this only ever runs when the user
    /// explicitly asks for it from the tray.
    pub fn check_camera(&mut self) -> CameraVerdict {
        self.motion = MotionSchedule::default();
        let was_open = self.camera_open;
        if !was_open {
            self.camera.open();
            self.camera_open = true;
        }

        let mut samples = Vec::with_capacity(CHECK_SAMPLES);
        let person_only = self.detector == "person";
        let mut person_verdict = CameraVerdict::Unavailable;
        for i in 0..CHECK_SAMPLES {
            if i > 0 {
                std::thread::sleep(CHECK_INTERVAL);
            }
            let face = self.camera.probe();
            if !person_only {
                samples.push(face);
            } else if let Some(boxes) = self.camera.person_boxes() {
                if at_desk(boxes, &self.desk_rule) {
                    person_verdict = CameraVerdict::PersonAtDesk;
                } else if !person_verdict.is_ok() {
                    person_verdict = CameraVerdict::NoPersonAtDesk;
                }
            }
        }

        if !was_open {
            self.camera.close();
            self.camera_open = false;
        }

        let verdict = if person_only {
            person_verdict
        } else {
            camera_verdict(&samples, self.min_face_ratio)
        };
        tracing::info!(?verdict, "camera check: {}", verdict.message());
        verdict
    }

    pub fn run(mut self, rx: Receiver<Command>, status: Arc<AtomicU8>, check: CheckSlot) {
        let mut next_tick = Some(Instant::now());
        loop {
            let deadline = next_tick.into_iter().chain(self.motion_deadline()).min();
            let now = Instant::now();
            if deadline.is_some_and(|due| now >= due) {
                let state = self.scheduled_tick(now);
                let finished = Instant::now();
                self.motion.finish_processing(now, finished);
                status.store(state.as_u8(), Ordering::Relaxed);
                next_tick = finished.checked_add(self.tick_interval());
            }
            let deadline = next_tick.into_iter().chain(self.motion_deadline()).min();
            let command = match deadline {
                Some(due) => rx.recv_timeout(due.saturating_duration_since(Instant::now())),
                None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match command {
                Ok(Command::CameraFrame) => {
                    let started = Instant::now();
                    let state = self.on_camera_frame(started);
                    self.motion.finish_processing(started, Instant::now());
                    status.store(state.as_u8(), Ordering::Relaxed);
                    continue;
                }
                Ok(Command::Quit) => {
                    self.shutdown(self.state());
                    return;
                }
                Ok(Command::SetPreview(on)) => {
                    self.set_preview_hold(on);
                    status.store(self.state().as_u8(), Ordering::Relaxed);
                }
                Ok(Command::TestChime) => {
                    tracing::info!(speaker = %self.chime_cfg.speaker, "chime test");
                    self.chime.play(&self.chime_cfg);
                }
                Ok(Command::CheckCamera) => {
                    let verdict = self.check_camera();
                    if let Ok(mut slot) = check.lock() {
                        *slot = Some(verdict.message());
                    }
                }
                Ok(Command::Reload) => {
                    // Config lives on disk, not in the message: re-read it
                    // here rather than plumbing its contents through the
                    // channel. `Resolver::rescan` is NOT called from here —
                    // ruling F8 keeps the `Resolver` on the main thread, so
                    // the pump calls `rescan` itself when it forwards this
                    // same `Command::Reload` (see `ui::tray::run`).
                    let cfg = Config::load_or_default(&Config::default_path());
                    self.reload(cfg);
                    status.store(self.state().as_u8(), Ordering::Relaxed);
                }
                Ok(cmd) => {
                    let (state, effects) = self.machine.command(cmd, Instant::now());
                    self.update_speaker_standby(!self.preview_hold && state == State::Deep);
                    self.apply(effects, state);
                    status.store(state.as_u8(), Ordering::Relaxed);
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    // The command channel is gone — whoever owned the Sender
                    // died or dropped it. Exiting is right, but exiting with a
                    // black screen is the one outcome spec §2.1 forbids, so
                    // this path restores the display exactly like Quit does.
                    self.shutdown(self.state());
                    return;
                }
            }
            next_tick = Some(Instant::now());
        }
    }
}

#[cfg(test)]
mod tests;
