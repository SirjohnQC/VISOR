use super::*;
use crate::actions::SpyDisplay;
use crate::sense::camera::FakeCamera;
use crate::sense::idle::FakeIdle;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex};

#[test]
fn a_confirmed_sighting_while_watching_wakes_an_externally_slept_display_once() {
    use crate::app::wake_images::WakeFrame;
    use crate::sense::person::PersonBox;

    #[derive(Default)]
    struct WindowsDisplay {
        off: Arc<std::sync::atomic::AtomicU32>,
        wakes: Arc<Mutex<Vec<Option<WakeFrame>>>>,
    }
    impl DisplayControl for WindowsDisplay {
        fn apply(&mut self, _: DisplayLevel) {}

        fn windows_off(&self) -> Option<u32> {
            let seq = self.off.load(Ordering::Relaxed);
            (seq != 0).then_some(seq)
        }

        fn camera_wake(&mut self, frame: Option<WakeFrame>) {
            self.wakes.lock().unwrap().push(frame);
        }
    }

    #[derive(Default)]
    struct NumberedCamera {
        capture: bool,
        count: u8,
        frame: Option<WakeFrame>,
        people: Vec<PersonBox>,
    }
    impl Camera for NumberedCamera {
        fn open(&mut self) {}
        fn close(&mut self) {}
        fn probe(&mut self) -> FaceResult {
            self.count += 1;
            self.people = vec![PersonBox {
                x: 0.25,
                y: 0.25,
                w: 0.5,
                h: 0.5,
                score: f32::from(self.count) / 10.0,
            }];
            self.frame = self.capture.then(|| WakeFrame {
                width: 16,
                height: 16,
                luma: vec![self.count; 16 * 16],
                faces: Vec::new(),
                people: Vec::new(),
            });
            FaceResult::Face {
                count: 1,
                largest_ratio: 0.42,
            }
        }
        fn set_wake_capture(&mut self, on: bool) {
            self.capture = on;
        }
        fn take_wake_frame(&mut self) -> Option<WakeFrame> {
            self.frame.take()
        }
        fn person_boxes(&self) -> Option<&[PersonBox]> {
            Some(&self.people)
        }
    }

    fn exercise(level: &str) -> Vec<Option<WakeFrame>> {
        let mut cfg = Config::default();
        cfg.presence.wake_confirm = 2;
        cfg.log.level = level.into();
        cfg.presence.detector = "both".into();
        cfg.presence.person_min_score = 0.3;
        let display = WindowsDisplay::default();
        let off = Arc::clone(&display.off);
        let wakes = Arc::clone(&display.wakes);
        let idle = Arc::new(FakeIdle::new(Duration::from_secs(120)));
        let mut engine = Engine::new(
            cfg,
            idle.clone(),
            Box::<NumberedCamera>::default(),
            Box::new(display),
        );
        let now = Instant::now();
        assert_eq!(engine.tick(now), State::Watching);
        off.store(1, Ordering::Relaxed);
        for (seconds, expected) in [(1, 0), (2, 1), (3, 1), (4, 2)] {
            if seconds == 4 {
                off.store(3, Ordering::Relaxed);
            }
            assert_eq!(
                engine.tick(now + Duration::from_secs(seconds)),
                State::Watching
            );
            assert_eq!(wakes.lock().unwrap().len(), expected);
        }
        off.store(5, Ordering::Relaxed);
        idle.set(Duration::ZERO);
        assert_eq!(engine.tick(now + Duration::from_secs(5)), State::Active);
        std::mem::take(&mut *wakes.lock().unwrap())
    }
    assert_eq!(exercise("info"), [None, None]);
    let wakes = exercise("debug");
    let frames: Vec<u8> = wakes
        .iter()
        .map(|frame| frame.as_ref().unwrap().luma[0])
        .collect();
    assert_eq!(frames, [2, 4]);
    let detections: Vec<_> = wakes
        .iter()
        .map(|frame| {
            let mark = frame.as_ref().unwrap().people[0];
            (mark.x, mark.y, mark.w, mark.h, mark.score, mark.at_desk)
        })
        .collect();
    assert_eq!(
        detections,
        [(4, 4, 8, 8, 20, false), (4, 4, 8, 8, 40, true)]
    );
}

#[test]
fn a_camera_check_from_active_leaves_the_camera_closed_again() {
    // The common case: the user asks from Active, where the camera is
    // deliberately off. Checking must not leave it running afterwards --
    // that would quietly break the promise that the lens stays shut while
    // the user is present.
    let cam = FakeCamera::new(vec![
        FaceResult::Face {
            count: 1,
            largest_ratio: 0.42
        };
        16
    ]);
    let opens = cam.open_count();
    let closes = cam.close_count();
    let mut engine = Engine::new(
        Config::default(),
        Arc::new(FakeIdle::new(Duration::ZERO)),
        Box::new(cam),
        Box::new(SpyDisplay::new()),
    );

    let verdict = engine.check_camera();
    assert!(
        verdict.is_ok(),
        "a 0.42 face clears the 0.15 default: {verdict:?}"
    );
    assert_eq!(opens.load(Ordering::Relaxed), 1);
    assert_eq!(closes.load(Ordering::Relaxed), 1, "must close it again");
    assert_eq!(
        engine.state(),
        State::Active,
        "checking is not a state change"
    );
}

#[test]
fn a_camera_check_reports_a_face_that_is_too_small_to_count() {
    // The failure this whole feature exists for: the camera works and sees
    // the user, but below min_face_ratio the machine treats them as away,
    // and nothing else in VISOR would ever tell them why.
    let cam = FakeCamera::new(vec![
        FaceResult::Face {
            count: 1,
            largest_ratio: 0.08
        };
        16
    ]);
    let mut engine = Engine::new(
        Config::default(),
        Arc::new(FakeIdle::new(Duration::ZERO)),
        Box::new(cam),
        Box::new(SpyDisplay::new()),
    );

    let verdict = engine.check_camera();
    assert!(!verdict.is_ok());
    let msg = verdict.message();
    assert!(msg.contains("0.080"), "reports what it saw: {msg}");
    assert!(msg.contains("min_face_ratio"), "names the setting: {msg}");
}

#[test]
fn a_camera_check_while_watching_leaves_the_camera_open() {
    // Checking from a state that legitimately has the camera open must not
    // close it and strip the machine of its input.
    let idle = Arc::new(FakeIdle::new(Duration::from_secs(30)));
    let cam = FakeCamera::new(vec![FaceResult::NoFace; 16]);
    let closes = cam.close_count();
    let mut engine = Engine::new(
        Config::default(),
        idle,
        Box::new(cam),
        Box::new(SpyDisplay::new()),
    );
    engine.tick(Instant::now());
    assert_eq!(engine.state(), State::Watching);

    engine.check_camera();
    assert_eq!(closes.load(Ordering::Relaxed), 0, "must leave it open");
}

#[test]
fn preview_hold_opens_the_camera_and_ships_frames() {
    // The window cannot show a preview from a shut camera, and the machine
    // shuts it whenever the user is at the keyboard -- which is exactly
    // when someone tuning a threshold is sitting there.
    let cam = FakeCamera::new(vec![FaceResult::NoFace; 8]);
    let opens = cam.open_count();
    let frames = cam.frame_count();
    let (tx, rx) = std::sync::mpsc::channel();
    let mut engine = Engine::new(
        Config::default(),
        Arc::new(FakeIdle::new(Duration::ZERO)), // user is right here
        Box::new(cam),
        Box::new(SpyDisplay::new()),
    )
    .with_preview(tx);

    engine.set_preview_hold(true);
    assert_eq!(opens.load(Ordering::Relaxed), 1, "hold must open the lens");

    engine.tick(Instant::now());
    assert_eq!(frames.load(Ordering::Relaxed), 1);
    let frame = rx.try_recv().expect("a frame should have been sent");
    assert_eq!(frame.largest_ratio(), Some(0.5));
}

#[test]
fn progress_is_published_and_freezes_while_the_preview_holds() {
    let slot: ProgressSlot = Arc::new(Mutex::new(None));
    let mut engine = Engine::new(
        Config::default(),
        Arc::new(FakeIdle::new(Duration::from_secs(10))),
        Box::new(FakeCamera::new(vec![])),
        Box::new(SpyDisplay::new()),
    )
    .with_progress(Arc::clone(&slot));
    let t0 = Instant::now();
    engine.tick(t0);
    let p = slot.lock().unwrap().expect("active is counting");
    assert_eq!((p.secs, p.running), (10.0, true));

    engine.set_preview_hold(true);
    let later = t0 + Duration::from_secs(3);
    engine.tick(later);
    let held = slot.lock().unwrap().unwrap();
    assert!(
        !held.running,
        "nothing dims during a preview, so nothing moves"
    );
    assert_eq!(held.secs_at(later + Duration::from_secs(60)), 13.0);
}

#[test]
fn visor_does_not_act_on_what_the_preview_sees() {
    // Tuning must not dim the screen you are tuning on. With the hold on,
    // an idle timer and a face-free camera would normally march down the
    // ladder; here nothing may move at all.
    let display = SpyDisplay::new();
    let seen = display.log();
    let mut engine = Engine::new(
        Config::default(),
        Arc::new(FakeIdle::new(Duration::from_secs(600))),
        Box::new(FakeCamera::new(vec![FaceResult::NoFace; 64])),
        Box::new(display),
    );
    engine.set_preview_hold(true);
    seen.lock().unwrap().clear();

    let t0 = Instant::now();
    for i in 0..40 {
        engine.tick(t0 + Duration::from_secs(i * 30));
    }
    assert_eq!(engine.state(), State::Active, "no transitions while held");
    assert!(
        seen.lock().unwrap().is_empty(),
        "nothing may touch the display while the preview is up: {:?}",
        seen.lock().unwrap()
    );
}

#[test]
fn turning_the_preview_on_puts_the_screen_back() {
    // Opening the preview from a dimmed screen must undo the dim, or the
    // user tunes against a display VISOR is still holding down.
    let idle = Arc::new(FakeIdle::new(Duration::from_secs(30)));
    let display = SpyDisplay::new();
    let seen = display.log();
    let mut engine = Engine::new(
        Config::default(),
        idle,
        Box::new(FakeCamera::new(vec![FaceResult::NoFace; 64])),
        Box::new(display),
    );
    let t0 = Instant::now();
    engine.tick(t0);
    engine.tick(t0 + Duration::from_secs(1));
    engine.tick(t0 + Duration::from_secs(22));
    assert_eq!(engine.state(), State::Dimmed);

    engine.set_preview_hold(true);
    assert_eq!(seen.lock().unwrap().last(), Some(&DisplayLevel::Full));
}

#[test]
fn dropping_the_hold_shuts_a_lens_the_machine_never_wanted_open() {
    // Active never has the camera open. If the hold left it running the
    // window would have quietly broken the promise the LED makes.
    let cam = FakeCamera::new(vec![FaceResult::NoFace; 8]);
    let closes = cam.close_count();
    let mut engine = Engine::new(
        Config::default(),
        Arc::new(FakeIdle::new(Duration::ZERO)),
        Box::new(cam),
        Box::new(SpyDisplay::new()),
    );
    engine.set_preview_hold(true);
    engine.set_preview_hold(false);
    assert_eq!(closes.load(Ordering::Relaxed), 1);
    assert_eq!(engine.state(), State::Active);
}

#[test]
fn dropping_the_hold_leaves_a_lens_the_machine_still_needs() {
    // Watching legitimately has the camera open; closing it here would
    // strip the machine of its input for a tick.
    let cam = FakeCamera::new(vec![FaceResult::NoFace; 16]);
    let closes = cam.close_count();
    let mut engine = Engine::new(
        Config::default(),
        Arc::new(FakeIdle::new(Duration::from_secs(30))),
        Box::new(cam),
        Box::new(SpyDisplay::new()),
    );
    engine.tick(Instant::now());
    assert_eq!(engine.state(), State::Watching);

    engine.set_preview_hold(true);
    engine.set_preview_hold(false);
    assert_eq!(closes.load(Ordering::Relaxed), 0, "must stay open");
}

#[test]
fn the_state_byte_round_trips_for_every_state() {
    for s in [
        State::Active,
        State::Watching,
        State::Dimmed,
        State::Away,
        State::Deep,
        State::Paused,
        State::Degraded,
    ] {
        assert_eq!(State::from_u8(s.as_u8()), s, "round trip failed for {s:?}");
    }
    // Anything the tray could not have written maps to the safest row:
    // camera closed, display full.
    assert_eq!(State::from_u8(200), State::Active);
}

#[test]
fn entering_a_rung_updates_the_tick_cadence() {
    let idle = Arc::new(FakeIdle::new(Duration::ZERO));
    let mut engine = Engine::new(
        Config::default(),
        idle.clone(),
        Box::new(FakeCamera::new(vec![FaceResult::NoFace; 64])),
        Box::new(SpyDisplay::new()),
    );
    let t0 = Instant::now();

    // `cadence` seeds at 1s and is only ever changed by SetSampleInterval.
    assert_eq!(engine.cadence, Duration::from_secs(1));

    idle.set(Duration::from_secs(30));
    engine.tick(t0 + Duration::from_secs(30)); // -> Watching
    assert_eq!(
        engine.cadence,
        Duration::from_secs(2),
        "Watching must adopt sample_interval"
    );

    engine.tick(t0 + Duration::from_secs(31)); // streak starts
    engine.tick(t0 + Duration::from_secs(52)); // -> Dimmed
    engine.tick(t0 + Duration::from_secs(76)); // -> Away
    assert_eq!(engine.state(), State::Away);
    assert_eq!(
        engine.cadence,
        Duration::from_secs(1),
        "Away must adopt away_sample"
    );
}

#[test]
fn quit_restores_the_display_and_reports_the_last_state() {
    let idle = Arc::new(FakeIdle::new(Duration::from_secs(30)));
    let display = SpyDisplay::new();
    let seen = display.log();
    let engine = Engine::new(
        Config::default(),
        idle,
        Box::new(FakeCamera::new(vec![FaceResult::NoFace; 8])),
        Box::new(display),
    );
    let status = Arc::new(AtomicU8::new(255));

    let (tx, rx) = std::sync::mpsc::channel();
    tx.send(Command::Quit).unwrap();
    engine.run(rx, status.clone(), Arc::new(Mutex::new(None)));

    assert_eq!(
        seen.lock().unwrap().last(),
        Some(&DisplayLevel::Full),
        "spec §2.1: never exit with the screen dark"
    );
    assert_eq!(
        State::from_u8(status.load(Ordering::Relaxed)),
        State::Watching,
        "status reflects the tick that ran before Quit"
    );
}

#[test]
fn a_dropped_sender_also_restores_the_display() {
    // Regression: the Disconnected arm used to `return` without restoring,
    // so a tray that died mid-run would leave the panel black on exit.
    let idle = Arc::new(FakeIdle::new(Duration::from_secs(30)));
    let display = SpyDisplay::new();
    let seen = display.log();
    let engine = Engine::new(
        Config::default(),
        idle,
        Box::new(FakeCamera::new(vec![FaceResult::NoFace; 8])),
        Box::new(display),
    );

    let (tx, rx) = std::sync::mpsc::channel::<Command>();
    drop(tx);
    engine.run(rx, Arc::new(AtomicU8::new(0)), Arc::new(Mutex::new(None)));

    assert_eq!(
        seen.lock().unwrap().last(),
        Some(&DisplayLevel::Full),
        "a dropped Sender must not strand the screen dark"
    );
}

#[test]
fn the_engine_drives_the_full_ladder_and_records_display_changes() {
    let idle = Arc::new(FakeIdle::new(Duration::ZERO));
    let cam = FakeCamera::new(vec![FaceResult::NoFace; 64]);
    let display = SpyDisplay::new();
    let seen = display.log();

    let mut engine = Engine::new(
        Config::default(),
        idle.clone(),
        Box::new(cam),
        Box::new(display),
    );

    // Simulated clock: the engine's tick takes `now` as a parameter so
    // tests can drive it without sleeping.
    let t0 = Instant::now();
    engine.tick(t0); // Active
    idle.set(Duration::from_secs(30));
    engine.tick(t0 + Duration::from_secs(30)); // -> Watching, camera opens
    engine.tick(t0 + Duration::from_secs(31)); // first NoFace: streak starts
    engine.tick(t0 + Duration::from_secs(52)); // -> Dimmed
    engine.tick(t0 + Duration::from_secs(76)); // -> Away
    engine.tick(t0 + Duration::from_secs(940)); // -> Deep

    assert_eq!(engine.state(), State::Deep);
    assert_eq!(
        *seen.lock().unwrap(),
        vec![
            DisplayLevel::Dim(20),
            DisplayLevel::Black,
            DisplayLevel::Off
        ]
    );
}

#[test]
fn the_camera_is_opened_only_while_input_is_idle() {
    let idle = Arc::new(FakeIdle::new(Duration::ZERO));
    let cam = FakeCamera::new(vec![FaceResult::NoFace; 8]);
    let opens = cam.open_count();
    let closes = cam.close_count();

    let mut engine = Engine::new(
        Config::default(),
        idle.clone(),
        Box::new(cam),
        Box::new(SpyDisplay::new()),
    );

    let t0 = Instant::now();
    engine.tick(t0);
    assert_eq!(opens.load(Ordering::Relaxed), 0, "closed while active");

    idle.set(Duration::from_secs(30));
    engine.tick(t0 + Duration::from_secs(30));
    assert_eq!(opens.load(Ordering::Relaxed), 1);

    idle.set(Duration::ZERO);
    engine.tick(t0 + Duration::from_secs(31));
    assert_eq!(closes.load(Ordering::Relaxed), 1, "closed on return");
}

#[test]
fn a_failing_camera_degrades_and_restores_the_display() {
    let idle = Arc::new(FakeIdle::new(Duration::from_secs(30)));
    let cam = FakeCamera::new(vec![FaceResult::Unknown; 8]);
    let display = SpyDisplay::new();
    let seen = display.log();

    let mut engine = Engine::new(Config::default(), idle, Box::new(cam), Box::new(display));

    // One tick opens the camera; the 5 start-up probes plus 3 more degrade.
    let t0 = Instant::now();
    for i in 0..9 {
        engine.tick(t0 + Duration::from_secs(30 + i));
    }
    assert_eq!(engine.state(), State::Degraded);
    assert_eq!(*seen.lock().unwrap(), vec![DisplayLevel::Full]);
}

/// An engine whose camera never delivers a frame, ticked into `Degraded` at
/// `t0 + 38s` (the start-up window plus 3), which it returns. The rest of
/// `script` is what the camera reports once reopened.
fn degraded_engine(
    script: Vec<FaceResult>,
) -> (Engine, Arc<AtomicUsize>, Arc<AtomicUsize>, Instant) {
    let mut faces = vec![FaceResult::Unknown; 8];
    faces.extend(script);
    let cam = FakeCamera::new(faces);
    let (opens, closes) = (cam.open_count(), cam.close_count());
    let idle = Arc::new(FakeIdle::new(Duration::from_secs(30)));
    let mut engine = Engine::new(
        Config::default(),
        idle,
        Box::new(cam),
        Box::new(SpyDisplay::new()),
    );
    let t0 = Instant::now();
    for i in 30..=38 {
        engine.tick(t0 + Duration::from_secs(i));
    }
    assert_eq!(engine.state(), State::Degraded);
    assert_eq!(closes.load(Ordering::Relaxed), 1);
    (engine, opens, closes, t0 + Duration::from_secs(38))
}

#[test]
fn degraded_reopens_the_camera_and_recovers_once_it_works() {
    // The camera starts slowly: no frame on the first probe, then a frame of
    // an empty room, which proves it works.
    let (mut engine, opens, closes, since) =
        degraded_engine(vec![FaceResult::Unknown, FaceResult::NoFace]);
    let at = |s: u64| since + Duration::from_secs(s);

    engine.tick(at(29));
    assert_eq!(opens.load(Ordering::Relaxed), 1, "too early to retry");
    engine.tick(at(30));
    assert_eq!(opens.load(Ordering::Relaxed), 2, "the retry reopens it");
    assert_eq!(engine.tick(at(31)), State::Degraded);
    assert_eq!(engine.tick(at(32)), State::Active);
    assert_eq!(closes.load(Ordering::Relaxed), 2, "Active shuts the lens");

    // Still idle, so VISOR goes back to watching as normal.
    assert_eq!(engine.tick(at(33)), State::Watching);
    assert_eq!(opens.load(Ordering::Relaxed), 3);
}

#[test]
fn a_retry_that_still_fails_closes_the_camera_and_waits_longer() {
    let (mut engine, opens, closes, since) = degraded_engine(vec![FaceResult::Unknown; 5]);
    let at = |s: u64| since + Duration::from_secs(s);

    for s in 30..=35 {
        engine.tick(at(s));
    }
    assert_eq!(engine.state(), State::Degraded);
    assert_eq!(
        closes.load(Ordering::Relaxed),
        2,
        "the failed retry closes it"
    );

    // The next wait is a minute, not 30 s.
    engine.tick(at(35 + 59));
    assert_eq!(opens.load(Ordering::Relaxed), 2);
    engine.tick(at(35 + 60));
    assert_eq!(opens.load(Ordering::Relaxed), 3);
    // The script has run out, so the camera now reports an empty room.
    assert_eq!(engine.tick(at(35 + 61)), State::Active);
}

#[test]
fn reload_applies_new_thresholds_without_restarting() {
    let idle = Arc::new(FakeIdle::new(Duration::from_secs(30)));
    let mut engine = Engine::new(
        Config::default(),
        idle,
        Box::new(FakeCamera::new(vec![FaceResult::NoFace; 32])),
        Box::new(SpyDisplay::new()),
    );
    let t0 = Instant::now();
    engine.tick(t0);

    let mut cfg = Config::default();
    cfg.presence.dim_after = Duration::from_secs(5);
    engine.reload(cfg);

    engine.tick(t0 + Duration::from_secs(1)); // Active -> Watching, camera opens
    engine.tick(t0 + Duration::from_secs(2)); // first NoFace: streak STARTS here
    let s = engine.tick(t0 + Duration::from_secs(8)); // streak 6s >= new dim_after 5s
    assert_eq!(s, State::Dimmed, "new dim_after took effect");
}

#[test]
fn reload_always_leaves_the_display_lit() {
    let idle = Arc::new(FakeIdle::new(Duration::from_secs(30)));
    let display = SpyDisplay::new();
    let seen = display.log();
    let mut engine = Engine::new(
        Config::default(),
        idle,
        Box::new(FakeCamera::new(vec![FaceResult::NoFace; 64])),
        Box::new(display),
    );
    let t0 = Instant::now();
    engine.tick(t0);
    engine.tick(t0 + Duration::from_secs(1));
    engine.tick(t0 + Duration::from_secs(22)); // -> Dimmed
    assert_eq!(engine.state(), State::Dimmed);

    engine.reload(Config::default());
    assert_eq!(seen.lock().unwrap().last(), Some(&DisplayLevel::Full));
    assert_eq!(engine.state(), State::Active);
}

#[test]
fn saving_from_the_tuning_window_keeps_the_preview_running() {
    // Every drag release saves and reloads. Reload used to close the
    // camera, which blanked the preview under the user's hand.
    let cam = FakeCamera::new(vec![FaceResult::NoFace; 8]);
    let closes = cam.close_count();
    let mut engine = Engine::new(
        Config::default(),
        Arc::new(FakeIdle::new(Duration::ZERO)),
        Box::new(cam),
        Box::new(SpyDisplay::new()),
    );
    engine.set_preview_hold(true);

    let mut cfg = Config::default();
    cfg.presence.min_face_ratio = 0.4;
    engine.reload(cfg);
    assert_eq!(
        closes.load(Ordering::Relaxed),
        0,
        "the held camera stays open"
    );
    assert_eq!(engine.min_face_ratio, 0.4, "the new threshold is in use");
}

mod chime;
mod person;
mod restart;

#[test]
fn a_held_preview_streams_several_frames_a_second() {
    // The tuning window's video. At the presence cadence (1-2 s) it was a
    // slideshow; it has to move like video for the user to judge it.
    let (tx, rx) = std::sync::mpsc::channel();
    let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
    let engine = std::thread::spawn(move || {
        let engine = Engine::new(
            Config::default(),
            Arc::new(FakeIdle::new(Duration::ZERO)),
            Box::new(FakeCamera::new(Vec::new())),
            Box::new(SpyDisplay::new()),
        )
        .with_preview(tx);
        engine.run(
            cmd_rx,
            Arc::new(std::sync::atomic::AtomicU8::new(0)),
            Arc::new(Mutex::new(None)),
        );
    });
    cmd_tx.send(Command::SetPreview(true)).unwrap();
    let start = Instant::now();
    let mut frames = 0;
    while start.elapsed() < Duration::from_secs(1) {
        if rx.recv_timeout(Duration::from_millis(50)).is_ok() {
            frames += 1;
        }
    }
    cmd_tx.send(Command::Quit).unwrap();
    engine.join().unwrap();
    println!("preview frames in 1 s: {frames}");
    assert!(frames >= 8, "only {frames} frames in a second");
}
mod motion;

#[test]
fn a_camera_wake_is_asked_for_again_while_the_display_stays_off() {
    // 16 Dec 2026: a wake gave up after a minute, Windows still reported the
    // display off, and the camera saw the owner for 2 minutes with nothing
    // asking again.
    use crate::app::wake_images::WakeFrame;

    struct DarkDisplay(Arc<AtomicUsize>);
    impl DisplayControl for DarkDisplay {
        fn apply(&mut self, _: DisplayLevel) {}

        fn windows_off(&self) -> Option<u32> {
            Some(1)
        }

        fn camera_wake(&mut self, _: Option<WakeFrame>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    let mut cfg = Config::default();
    cfg.presence.detector = "face".into();
    let wakes = Arc::new(AtomicUsize::new(0));
    let present = FaceResult::Face {
        count: 1,
        largest_ratio: 0.42,
    };
    let mut engine = Engine::new(
        cfg,
        Arc::new(FakeIdle::new(Duration::from_secs(120))),
        Box::new(FakeCamera::new(vec![present; 40])),
        Box::new(DarkDisplay(Arc::clone(&wakes))),
    );
    let now = Instant::now();
    assert_eq!(engine.tick(now), State::Watching);
    let mut asked_at = Vec::new();
    for second in 1..=25 {
        let before = wakes.load(Ordering::Relaxed);
        engine.tick(now + Duration::from_secs(second));
        if wakes.load(Ordering::Relaxed) > before {
            asked_at.push(second);
        }
    }
    assert_eq!(asked_at, [1, 11, 21]);
}

#[test]
fn pausing_does_not_close_a_camera_the_preview_is_holding() {
    let status = Arc::new(AtomicU8::new(0));
    let (tx, rx) = std::sync::mpsc::channel();
    let (closes_tx, closes_rx) = std::sync::mpsc::channel();
    let thread_status = status.clone();
    // `Engine` is not `Send`, so it is built on the thread that runs it.
    let handle = std::thread::spawn(move || {
        let cam = FakeCamera::new(vec![FaceResult::NoFace; 8]);
        closes_tx.send(cam.close_count()).unwrap();
        let engine = Engine::new(
            Config::default(),
            Arc::new(FakeIdle::new(Duration::ZERO)),
            Box::new(cam),
            Box::new(SpyDisplay::new()),
        );
        engine.run(rx, thread_status, Arc::new(Mutex::new(None)));
    });
    let closes = closes_rx.recv().unwrap();

    tx.send(Command::SetPreview(true)).unwrap();
    tx.send(Command::Pause).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while State::from_u8(status.load(Ordering::Relaxed)) != State::Paused {
        assert!(Instant::now() < deadline, "engine never paused");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        closes.load(Ordering::Relaxed),
        0,
        "the held camera stays open"
    );
    tx.send(Command::Quit).unwrap();
    handle.join().unwrap();
}
