use super::*;

// --- Person detector: a body at the desk with no face in view ---

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn machine_with(detector: &str) -> Machine {
    let cfg = crate::config::PresenceConfig {
        detector: detector.to_string(),
        ..Default::default()
    };
    Machine::new(cfg, 20)
}

#[test]
fn in_person_mode_a_person_at_the_desk_keeps_the_screen_on_past_every_timeout() {
    // Ironing at the desk: no input, no face, but a torso in view.
    let mut m = machine_with("person");
    let t0 = into_watching(&mut m);
    for t in 1..=1000 {
        let (s, fx) = m.step_sensed(secs(30 + t), FaceResult::NoFace, true, t0 + secs(t));
        assert_eq!(s, State::Watching, "at {t}s");
        assert!(fx.is_empty(), "at {t}s: {fx:?}");
    }
}

#[test]
fn in_person_mode_a_person_wakes_from_every_rung_and_is_confirmed() {
    for rung in [State::Dimmed, State::Away, State::Deep] {
        let mut m = machine_with("person");
        let t0 = into_rung(&mut m, rung);
        let t = t0 + secs(902);
        let (s, fx) = m.step_sensed(secs(999), FaceResult::NoFace, true, t);
        assert_eq!(s, State::Watching, "woke from {rung:?}");
        assert!(fx.contains(&Effect::SetDisplay(DisplayLevel::Full)));
        assert_eq!(m.wake_event(), Some(WakeEvent::Woke { from: rung }));
        m.step_sensed(secs(1000), FaceResult::NoFace, true, t + secs(1));
        assert_eq!(m.wake_event(), Some(WakeEvent::Confirmed { from: rung }));
    }
}

#[test]
fn in_person_mode_no_person_and_no_face_still_steps_down() {
    let mut m = machine_with("person");
    let t0 = into_watching(&mut m);
    m.step_sensed(secs(31), FaceResult::NoFace, false, t0 + secs(1));
    let (s, _) = m.step_sensed(secs(52), FaceResult::NoFace, false, t0 + secs(22));
    assert_eq!(s, State::Dimmed);
}

#[test]
fn in_face_and_both_modes_person_results_never_change_the_state() {
    // Shadow mode: the same ticks with and without a person must lead to the
    // same states and effects, all the way down the ladder and back.
    for detector in ["face", "both"] {
        let mut with = machine_with(detector);
        let mut without = machine_with(detector);
        let t0 = into_watching(&mut with);
        into_watching(&mut without);
        for t in 1..=1000 {
            let face = if t == 950 {
                PRESENT
            } else {
                FaceResult::NoFace
            };
            let now = t0 + secs(t);
            let a = with.step_sensed(secs(30 + t), face, true, now);
            let b = without.step_sensed(secs(30 + t), face, false, now);
            assert_eq!(a, b, "{detector} at {t}s");
        }
        assert_eq!(with.state(), State::Deep, "{detector}");
    }
}
#[test]
fn a_face_alone_does_not_wake_person_mode() {
    let mut m = machine_with("person");
    let t0 = into_rung(&mut m, State::Away);
    let (state, effects) = m.step_sensed(secs(999), PRESENT, false, t0 + secs(47));
    assert_eq!(state, State::Away);
    assert!(!effects.contains(&Effect::SetDisplay(DisplayLevel::Full)));
}
