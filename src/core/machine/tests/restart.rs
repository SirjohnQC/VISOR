use super::degraded::{open_camera, tick};
use super::*;

// --- A stream that delivered frames and then dropped is restarted once ---

const RESTART: [Effect; 2] = [Effect::CloseCamera, Effect::OpenCamera];

/// Open the camera and let it deliver one frame; return the time of it.
fn streaming(m: &mut Machine) -> Instant {
    let mut at = open_camera(m);
    tick(m, FaceResult::NoFace, &mut at);
    at
}

#[test]
fn a_dropped_stream_is_restarted_once_then_recovers() {
    let mut m = machine();
    let mut at = streaming(&mut m);

    assert_eq!(tick(&mut m, FaceResult::Unknown, &mut at), RESTART);
    // The restarted stream takes a few probes to start: no second restart.
    for _ in 0..START_PROBES {
        assert!(tick(&mut m, FaceResult::Unknown, &mut at).is_empty());
    }
    tick(&mut m, FaceResult::NoFace, &mut at);
    assert_eq!(m.state(), State::Watching);

    // Frames came back, so a later dropout is a new one and gets its own.
    assert_eq!(tick(&mut m, FaceResult::Unknown, &mut at), RESTART);
}

#[test]
fn a_dropout_whose_restart_fails_still_degrades() {
    let mut m = machine();
    let mut at = streaming(&mut m);
    let mut restarts = 0;
    for _ in 0..DROPOUT_TO_DEGRADED {
        if tick(&mut m, FaceResult::Unknown, &mut at) == RESTART {
            restarts += 1;
        }
    }
    assert_eq!(restarts, 1);
    assert_eq!(m.state(), State::Degraded);
}

#[test]
fn unknowns_while_the_display_settles_do_not_count() {
    let mut m = machine();
    let mut at = streaming(&mut m);
    m.set_display_settling(true);
    for _ in 0..20 {
        assert!(tick(&mut m, FaceResult::Unknown, &mut at).is_empty());
    }
    assert_eq!(m.state(), State::Watching);

    // Once it has settled, a stream still dead is restarted.
    m.set_display_settling(false);
    assert_eq!(tick(&mut m, FaceResult::Unknown, &mut at), RESTART);
}
