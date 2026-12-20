use super::*;
use crate::core::machine::degraded::RETRY_BACKOFF;

// --- Leaving Degraded: the camera is reopened on a backing-off clock ---

const IDLE: Duration = Duration::from_secs(999);

/// Degrade from Away and return the instant Degraded was entered.
fn degrade(m: &mut Machine) -> Instant {
    let t0 = into_rung(m, State::Away);
    for i in 0..DROPOUT_TO_DEGRADED {
        m.step(IDLE, FaceResult::Unknown, t0 + Duration::from_secs(902 + i));
    }
    assert_eq!(m.state(), State::Degraded);
    t0 + Duration::from_secs(901 + DROPOUT_TO_DEGRADED)
}

/// Step one second after `at` and return the effects.
pub(super) fn tick(m: &mut Machine, face: FaceResult, at: &mut Instant) -> Vec<Effect> {
    *at += Duration::from_secs(1);
    m.step(IDLE, face, *at).1
}

/// Run one retry that sees nothing but `Unknown`, starting at `due`, and
/// return the instant it failed.
fn fail_retry(m: &mut Machine, due: Instant) -> Instant {
    let (_, fx) = m.step(IDLE, FaceResult::Unknown, due);
    assert_eq!(fx, vec![Effect::OpenCamera], "the retry reopens the camera");
    let mut at = due;
    for _ in 1..START_PROBES {
        assert!(tick(m, FaceResult::Unknown, &mut at).is_empty());
    }
    let fx = tick(m, FaceResult::Unknown, &mut at);
    assert_eq!(
        fx,
        vec![Effect::CloseCamera],
        "a failed retry shuts it again"
    );
    assert_eq!(m.state(), State::Degraded);
    at
}

#[test]
fn retries_back_off_from_30_seconds_to_every_5_minutes() {
    let expected = [30, 60, 120, 300, 300].map(Duration::from_secs);
    let mut m = machine();
    let mut since = degrade(&mut m);
    for wait in expected {
        let early = since + wait - Duration::from_millis(1);
        let (_, fx) = m.step(IDLE, FaceResult::Unknown, early);
        assert!(fx.is_empty(), "no retry before {wait:?} have passed");
        since = fail_retry(&mut m, since + wait);
    }
    assert_eq!(RETRY_BACKOFF.last(), expected.last());
}

#[test]
fn a_working_camera_on_a_retry_returns_to_active_with_the_lens_shut() {
    let mut m = machine();
    let due = degrade(&mut m) + RETRY_BACKOFF[0];
    m.step(IDLE, FaceResult::Unknown, due);

    let (s, fx) = m.step(IDLE, PRESENT, due + Duration::from_secs(1));
    assert_eq!(s, State::Active);
    assert_eq!(fx, vec![Effect::CloseCamera]);
}

#[test]
fn a_retry_waits_out_a_slow_camera_start() {
    let mut m = machine();
    let mut at = degrade(&mut m) + RETRY_BACKOFF[0];
    m.step(IDLE, FaceResult::Unknown, at);
    for _ in 1..START_PROBES {
        tick(&mut m, FaceResult::Unknown, &mut at);
    }
    // The last probe of the retry: an empty room still means it works.
    tick(&mut m, FaceResult::NoFace, &mut at);
    assert_eq!(m.state(), State::Active);
}

#[test]
fn recovery_resets_the_back_off() {
    let mut m = machine();
    let since = degrade(&mut m);
    let failed = fail_retry(&mut m, since + RETRY_BACKOFF[0]);
    let due = failed + RETRY_BACKOFF[1];
    m.step(IDLE, FaceResult::Unknown, due);
    m.step(IDLE, PRESENT, due + Duration::from_secs(1));
    assert_eq!(m.state(), State::Active);

    // Degrading again starts the schedule from its first wait.
    let since = degrade(&mut m);
    let (_, fx) = m.step(IDLE, FaceResult::Unknown, since + RETRY_BACKOFF[0]);
    assert_eq!(fx, vec![Effect::OpenCamera]);
}

// --- The start-up window of a just-opened camera ---

/// Go Active -> Watching, which opens the camera, and return when.
pub(super) fn open_camera(m: &mut Machine) -> Instant {
    let t0 = Instant::now();
    let (_, fx) = m.step(Duration::from_secs(30), FaceResult::Unknown, t0);
    assert!(fx.contains(&Effect::OpenCamera));
    t0
}

#[test]
fn unknowns_while_the_stream_starts_do_not_degrade() {
    let mut m = machine();
    let mut at = open_camera(&mut m);
    for _ in 0..4 {
        tick(&mut m, FaceResult::Unknown, &mut at);
        assert_eq!(m.state(), State::Watching);
    }
    tick(&mut m, PRESENT, &mut at);
    assert_eq!(m.state(), State::Watching);
}

#[test]
fn unknowns_after_the_stream_has_delivered_still_degrade() {
    // After a restart, so only the restart's window is excused.
    let mut m = machine();
    let mut at = open_camera(&mut m);
    tick(&mut m, FaceResult::NoFace, &mut at);
    for _ in 1..DROPOUT_TO_DEGRADED {
        tick(&mut m, FaceResult::Unknown, &mut at);
        assert_eq!(m.state(), State::Watching);
    }
    tick(&mut m, FaceResult::Unknown, &mut at);
    assert_eq!(m.state(), State::Degraded);
}

#[test]
fn a_camera_that_never_delivers_degrades_after_the_window_plus_three() {
    let mut m = machine();
    let mut at = open_camera(&mut m);
    let probes = usize::from(START_PROBES) + 3;
    for _ in 1..probes {
        tick(&mut m, FaceResult::Unknown, &mut at);
        assert_eq!(m.state(), State::Watching);
    }
    tick(&mut m, FaceResult::Unknown, &mut at);
    assert_eq!(m.state(), State::Degraded, "degrades on probe {probes}");
}
