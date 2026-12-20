use super::*;
use std::sync::atomic::AtomicBool;

// --- A dropped stream is restarted, not left to degrade ---

const PRESENT: FaceResult = FaceResult::Face {
    count: 1,
    largest_ratio: 0.3,
};

/// A webcam on the monitor's USB hub, as the owner's log of 2026-11-29
/// 17:54 shows it: it streams until `dropped` is set, then reports Unknown
/// and stays dead until it is closed and reopened. A reopened stream needs
/// `WARMUP` probes before frames flow again.
struct HubCamera {
    face: Arc<Mutex<FaceResult>>,
    dropped: Arc<AtomicBool>,
    dead: bool,
    warming: usize,
    opens: Arc<AtomicUsize>,
}

const WARMUP: usize = 2;

impl Camera for HubCamera {
    fn open(&mut self) {
        self.opens.fetch_add(1, Ordering::Relaxed);
        self.dead = false;
        self.dropped.store(false, Ordering::Relaxed);
        self.warming = WARMUP;
    }
    fn close(&mut self) {}
    fn probe(&mut self) -> FaceResult {
        self.dead |= self.dropped.load(Ordering::Relaxed);
        if self.dead {
            return FaceResult::Unknown;
        }
        if self.warming > 0 {
            self.warming -= 1;
            return FaceResult::Unknown;
        }
        *self.face.lock().unwrap()
    }
}

/// The short presence settings used to reproduce the standby dropout.
fn short_ladder() -> Config {
    let mut cfg = Config::default();
    cfg.presence.idle_grace = Duration::from_secs(5);
    cfg.presence.dim_after = Duration::from_secs(1);
    cfg.presence.away_after = Duration::from_secs(6);
    cfg.presence.deep_after = Duration::from_secs(11);
    cfg.presence.wake_probation = Duration::from_secs(10);
    cfg
}

#[test]
fn the_logged_dropout_after_a_wake_from_deep_never_degrades() {
    let dropped = Arc::new(AtomicBool::new(false));
    let opens = Arc::new(AtomicUsize::new(0));
    let face = Arc::new(Mutex::new(FaceResult::NoFace));
    let cam = HubCamera {
        face: face.clone(),
        dropped: dropped.clone(),
        dead: false,
        warming: 0,
        opens: opens.clone(),
    };
    let settling = Arc::new(AtomicBool::new(false));
    let mut engine = Engine::new(
        short_ladder(),
        Arc::new(FakeIdle::new(Duration::from_secs(999))),
        Box::new(cam),
        Box::new(SpyDisplay::new()),
    )
    .with_display_settling(settling.clone());
    let t0 = Instant::now();
    let at = |s: u64| t0 + Duration::from_secs(s);

    // Down the ladder to Deep, with the camera streaming an empty room.
    for s in 0..=20 {
        engine.tick(at(s));
    }
    assert_eq!(engine.state(), State::Deep);
    assert_eq!(opens.load(Ordering::Relaxed), 1);

    // 17:54:47.6: someone wakes the screen. One empty frame follows at +2 s.
    *face.lock().unwrap() = PRESENT;
    assert_eq!(engine.tick(at(21)), State::Watching);
    *face.lock().unwrap() = FaceResult::NoFace;
    engine.tick(at(23));

    // +4 s: the monitor re-enumerates and the hub drops the camera. Probes
    // every 2 s, as at `sample_interval`, while the display settles. The
    // person who woke it sits down meanwhile.
    settling.store(true, Ordering::Relaxed);
    dropped.store(true, Ordering::Relaxed);
    *face.lock().unwrap() = PRESENT;
    let mut s = 25;
    while opens.load(Ordering::Relaxed) == 1 {
        assert_ne!(engine.tick(at(s)), State::Degraded, "at +{}s", s - 21);
        s += 2;
        assert!(s < 60, "the dropped stream was never restarted");
    }
    assert!(s <= 31, "recovery began before the 10 s probation expired");

    // The restarted stream warms up, then two faces confirm the wake.
    for _ in 0..WARMUP + 2 {
        assert_eq!(engine.tick(at(s)), State::Watching, "at +{}s", s - 21);
        s += 2;
    }
    assert_eq!(opens.load(Ordering::Relaxed), 2, "one restart");
    settling.store(false, Ordering::Relaxed);
    assert_eq!(engine.tick(at(s)), State::Watching);

    // Another stalled stream during standby must recover before the next arrival.
    *face.lock().unwrap() = FaceResult::NoFace;
    for time in s + 1..=s + 15 {
        engine.tick(at(time));
    }
    assert_eq!(engine.state(), State::Deep);
    dropped.store(true, Ordering::Relaxed);
    *face.lock().unwrap() = PRESENT;
    for time in s + 16..=s + 24 {
        engine.tick(at(time));
    }
    assert_eq!(opens.load(Ordering::Relaxed), 3);
    assert_eq!(engine.state(), State::Watching);
}
