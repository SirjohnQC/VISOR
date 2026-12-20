use super::*;

// --- confirm_wakes = false: a camera wake is a normal return, no probation ---

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn trusting() -> Machine {
    let cfg = crate::config::PresenceConfig {
        confirm_wakes: false,
        ..Default::default()
    };
    Machine::new(cfg, 20)
}

#[test]
fn a_face_wake_then_nobody_dims_before_it_goes_dark() {
    // Wake from Away at `t0 + 50`, then see nobody once a second. The screen
    // must dim from the top of the ladder.
    let mut m = trusting();
    let t0 = into_rung(&mut m, State::Away);
    let (s, fx) = m.step(secs(999), PRESENT, t0 + secs(50));
    assert_eq!(s, State::Watching);
    assert_eq!(
        fx,
        vec![
            Effect::SetDisplay(DisplayLevel::Full),
            Effect::SetSampleInterval(secs(2)),
        ]
    );

    // The miss streak starts again at t0 + 51; dim_after is 20 s.
    for t in 51..71 {
        let (s, fx) = m.step(secs(999), FaceResult::NoFace, t0 + secs(t));
        assert_eq!(s, State::Watching, "at t0 + {t}s");
        assert!(fx.is_empty(), "no lapse back to Away at t0 + {t}s: {fx:?}");
    }
    let (s, fx) = m.step(secs(999), FaceResult::NoFace, t0 + secs(71));
    assert_eq!(s, State::Dimmed);
    assert_eq!(fx, vec![Effect::SetDisplay(DisplayLevel::Dim(20))]);
}

#[test]
fn the_power_blip_after_a_wake_from_deep_is_still_exempt() {
    let mut m = trusting();
    let t0 = into_rung(&mut m, State::Deep);
    m.step(secs(999), PRESENT, t0 + secs(902));
    for t in 903..912 {
        let (s, fx) = m.step(secs(999), FaceResult::Unknown, t0 + secs(t));
        assert_eq!(s, State::Watching, "at t0 + {t}s");
        assert!(fx.is_empty(), "no restart inside the blip: {fx:?}");
    }
    // Once the 10 s blip is over, a still-dead stream is restarted.
    let (_, fx) = m.step(secs(999), FaceResult::Unknown, t0 + secs(913));
    assert_eq!(fx, vec![Effect::CloseCamera, Effect::OpenCamera]);
}

#[test]
fn a_wake_from_deep_reports_its_confirmation() {
    let mut m = trusting();
    let t0 = into_rung(&mut m, State::Deep);
    m.step(secs(999), PRESENT, t0 + secs(902));
    let woke = WakeEvent::Woke { from: State::Deep };
    assert_eq!(m.wake_event(), Some(woke));

    // The waking face was the first of `face_confirm` (2); this is the second.
    m.step(secs(999), PRESENT, t0 + secs(903));
    let confirmed = WakeEvent::Confirmed { from: State::Deep };
    assert_eq!(m.wake_event(), Some(confirmed));
    m.step(secs(999), PRESENT, t0 + secs(904));
    assert_eq!(m.wake_event(), None, "reported once");
}
