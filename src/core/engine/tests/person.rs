use super::*;
use crate::sense::person::PersonBox;

// --- The person detector: when it is loaded and what it may change ---

/// A torso at arm's length, cut off by the bottom of the frame.
const TORSO: PersonBox = PersonBox {
    x: 0.2,
    y: 0.3,
    w: 0.6,
    h: 0.7,
    score: 0.85,
};

fn config(detector: &str) -> Config {
    let mut cfg = Config::default();
    cfg.presence.detector = detector.to_string();
    cfg
}

fn engine(cfg: Config, cam: FakeCamera) -> Engine {
    Engine::new(
        cfg,
        Arc::new(FakeIdle::new(Duration::from_secs(999))),
        Box::new(cam),
        Box::new(SpyDisplay::new()),
    )
}

#[test]
fn the_model_is_loaded_only_when_the_detector_is_not_face() {
    let cam = FakeCamera::new(Vec::new());
    let loaded = cam.person_loaded();
    let mut engine = engine(Config::default(), cam);
    assert!(!loaded.load(Ordering::Relaxed), "face mode never loads it");

    engine.reload(config("both"));
    assert!(loaded.load(Ordering::Relaxed));
    engine.reload(config("person"));
    assert!(loaded.load(Ordering::Relaxed));
    engine.reload(config("face"));
    assert!(!loaded.load(Ordering::Relaxed), "dropped again");

    let cam = FakeCamera::new(Vec::new());
    let loaded = cam.person_loaded();
    let _engine = engine_with("person", cam);
    assert!(loaded.load(Ordering::Relaxed), "loaded from the start");
}

fn engine_with(detector: &str, cam: FakeCamera) -> Engine {
    engine(config(detector), cam)
}

/// Tick once a second for `secs` seconds; returns the final state.
fn run_for(engine: &mut Engine, t0: Instant, secs: u64) -> State {
    (0..=secs)
        .map(|s| engine.tick(t0 + Duration::from_secs(s)))
        .last()
        .unwrap()
}

#[test]
fn in_person_mode_a_torso_without_a_face_keeps_the_screen_lit() {
    let cam = FakeCamera::new(vec![FaceResult::NoFace; 200]).with_person(vec![vec![TORSO]; 200]);
    let mut engine = engine_with("person", cam);
    assert_eq!(run_for(&mut engine, Instant::now(), 120), State::Watching);
}

#[test]
fn in_both_mode_a_torso_changes_nothing() {
    let cam = FakeCamera::new(vec![FaceResult::NoFace; 200]).with_person(vec![vec![TORSO]; 200]);
    let mut engine = engine_with("both", cam);
    assert_eq!(run_for(&mut engine, Instant::now(), 120), State::Away);
}

/// One preview frame from an engine holding the preview open.
fn preview_people(detector: &str) -> Vec<crate::sense::preview::PersonMark> {
    let cam = FakeCamera::new(vec![FaceResult::NoFace; 4]).with_person(vec![vec![TORSO]; 4]);
    let (tx, rx) = std::sync::mpsc::channel();
    let mut engine = engine_with(detector, cam).with_preview(tx);
    engine.set_preview_hold(true);
    engine.tick(Instant::now());
    rx.try_recv().expect("a preview frame").people
}

#[test]
fn preview_frames_carry_people_only_when_the_detector_runs() {
    for detector in ["person", "both"] {
        let people = preview_people(detector);
        assert_eq!(people.len(), 1, "{detector}");
        assert!(people[0].at_desk, "{detector}: the torso passes the rule");
        assert_eq!(people[0].score, 85);
    }
    assert!(preview_people("face").is_empty());
}
#[test]
fn the_camera_check_reports_person_mode_using_the_desk_rule() {
    let cam = FakeCamera::new(vec![FaceResult::NoFace; 10]).with_person(vec![vec![TORSO]]);
    let mut engine = engine_with("person", cam);
    assert_eq!(engine.check_camera(), CameraVerdict::PersonAtDesk);
}
