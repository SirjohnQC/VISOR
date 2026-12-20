use super::*;

// --- The greeting chime ---

const SEEN: FaceResult = FaceResult::Face {
    count: 1,
    largest_ratio: 0.4,
};

fn chiming_engine(
    cfg: Config,
    script: Vec<FaceResult>,
) -> (Engine, Arc<std::sync::atomic::AtomicUsize>) {
    let plays = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let engine = Engine::new(
        cfg,
        Arc::new(FakeIdle::new(Duration::from_secs(999))),
        Box::new(FakeCamera::new(script)),
        Box::new(SpyDisplay::new()),
    )
    .with_chime(Box::new(crate::actions::chime::SpyChime {
        plays: plays.clone(),
    }));
    (engine, plays)
}

fn chime_on() -> Config {
    let mut cfg = Config::default();
    cfg.chime.enabled = true;
    cfg
}

/// Ticks that walk the default ladder down to the given rung. The first
/// tick opens the camera; misses start on the second.
fn walk_down(engine: &mut Engine, t0: Instant, to: State) -> Instant {
    let at = |s: u64| t0 + Duration::from_secs(s);
    let mut last = t0;
    for s in [0, 1, 25, 50, 902] {
        last = at(s);
        engine.tick(last);
        if engine.state() == to {
            break;
        }
    }
    assert_eq!(engine.state(), to);
    last
}

#[test]
fn seeing_you_return_to_a_powered_off_monitor_plays_the_chime() {
    let script = vec![
        FaceResult::NoFace,
        FaceResult::NoFace,
        FaceResult::NoFace,
        FaceResult::NoFace,
        SEEN,
    ];
    let (mut engine, plays) = chiming_engine(chime_on(), script);
    let t = walk_down(&mut engine, Instant::now(), State::Deep);
    assert_eq!(plays.load(Ordering::Relaxed), 0, "silent on the way down");

    engine.tick(t + Duration::from_secs(1));
    assert_eq!(engine.state(), State::Watching);
    assert_eq!(plays.load(Ordering::Relaxed), 1);
}

#[test]
fn returning_to_a_dimmed_or_black_screen_is_silent() {
    for (rung, misses) in [(State::Dimmed, 2), (State::Away, 3)] {
        let mut script = vec![FaceResult::NoFace; misses];
        script.push(SEEN);
        let (mut engine, plays) = chiming_engine(chime_on(), script);
        let t = walk_down(&mut engine, Instant::now(), rung);
        engine.tick(t + Duration::from_secs(1));
        assert_eq!(engine.state(), State::Watching, "woke from {rung:?}");
        assert_eq!(plays.load(Ordering::Relaxed), 0, "no chime from {rung:?}");
    }
}

#[test]
fn the_chime_is_off_unless_enabled() {
    let script = vec![
        FaceResult::NoFace,
        FaceResult::NoFace,
        FaceResult::NoFace,
        FaceResult::NoFace,
        SEEN,
    ];
    let (mut engine, plays) = chiming_engine(Config::default(), script);
    let t = walk_down(&mut engine, Instant::now(), State::Deep);
    engine.tick(t + Duration::from_secs(1));
    assert_eq!(engine.state(), State::Watching);
    assert_eq!(plays.load(Ordering::Relaxed), 0);
}

#[test]
fn a_second_wake_inside_the_cooldown_is_silent() {
    // A false wake (a cat, a shadow) can follow a real one. That must not
    // become a doorbell.
    let mut cfg = chime_on();
    cfg.chime.cooldown = Duration::from_secs(3600);
    let n = FaceResult::NoFace;
    // Down, seen; one probe on the tick input arrives; down again, seen.
    let script = vec![n, n, n, n, SEEN, n, n, n, n, n, SEEN];
    let idle = Arc::new(FakeIdle::new(Duration::from_secs(999)));
    let plays = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut engine = Engine::new(
        cfg,
        idle.clone(),
        Box::new(FakeCamera::new(script)),
        Box::new(SpyDisplay::new()),
    )
    .with_chime(Box::new(crate::actions::chime::SpyChime {
        plays: plays.clone(),
    }));

    let t = walk_down(&mut engine, Instant::now(), State::Deep);
    engine.tick(t + Duration::from_secs(1));
    assert_eq!(plays.load(Ordering::Relaxed), 1);

    idle.set(Duration::ZERO);
    engine.tick(t + Duration::from_secs(2));
    assert_eq!(engine.state(), State::Active);
    idle.set(Duration::from_secs(999));

    let t = walk_down(&mut engine, t + Duration::from_secs(3), State::Deep);
    engine.tick(t + Duration::from_secs(1));
    assert_eq!(engine.state(), State::Watching);
    assert_eq!(plays.load(Ordering::Relaxed), 1, "inside the hour");
}

#[test]
fn coming_back_by_touching_the_mouse_is_silent() {
    // Input from Deep goes straight to Active. You know you are here.
    let idle = Arc::new(FakeIdle::new(Duration::from_secs(999)));
    let plays = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut engine = Engine::new(
        chime_on(),
        idle.clone(),
        Box::new(FakeCamera::new(vec![FaceResult::NoFace; 8])),
        Box::new(SpyDisplay::new()),
    )
    .with_chime(Box::new(crate::actions::chime::SpyChime {
        plays: plays.clone(),
    }));
    let t = walk_down(&mut engine, Instant::now(), State::Deep);
    idle.set(Duration::ZERO);
    engine.tick(t + Duration::from_secs(1));
    assert_eq!(engine.state(), State::Active);
    assert_eq!(plays.load(Ordering::Relaxed), 0);
}

#[test]
fn a_person_at_the_desk_waking_deep_is_greeted_at_once() {
    // In person mode a person at the desk counts as a face, so its wake is
    // greeted like one. The arrival detector's wake used to wait for a face
    // because a change in the light could set it off; a recognised person
    // cannot be a lamp.
    let mut cfg = chime_on();
    cfg.presence.detector = "person".to_string();
    let torso = crate::sense::person::PersonBox {
        x: 0.2,
        y: 0.3,
        w: 0.6,
        h: 0.7,
        score: 0.85,
    };
    let nobody: Vec<Vec<crate::sense::person::PersonBox>> = vec![Vec::new(); 4];
    let mut people = nobody;
    people.push(vec![torso]);
    let plays = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut engine = Engine::new(
        cfg,
        Arc::new(FakeIdle::new(Duration::from_secs(999))),
        Box::new(FakeCamera::new(vec![FaceResult::NoFace; 8]).with_person(people)),
        Box::new(SpyDisplay::new()),
    )
    .with_chime(Box::new(crate::actions::chime::SpyChime {
        plays: plays.clone(),
    }));
    let t = walk_down(&mut engine, Instant::now(), State::Deep);
    engine.tick(t + Duration::from_secs(1));
    assert_eq!(engine.state(), State::Watching);
    assert_eq!(plays.load(Ordering::Relaxed), 1);
}
