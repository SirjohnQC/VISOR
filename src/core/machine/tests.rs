use super::*;
use std::time::{Duration, Instant};

fn machine() -> Machine {
    Machine::new(crate::config::PresenceConfig::default(), 20)
}

/// Unknowns that take a stream which has delivered frames into Degraded: the
/// first restarts it, the restart's start-up window absorbs `START_PROBES`,
/// and 3 more count.
const DROPOUT_TO_DEGRADED: u64 = 1 + START_PROBES as u64 + 3;

const PRESENT: FaceResult = FaceResult::Face {
    count: 1,
    largest_ratio: 0.4,
};

#[test]
fn starts_active_and_stays_active_while_input_is_recent() {
    let mut m = machine();
    let t0 = Instant::now();
    assert_eq!(m.state(), State::Active);

    let (s, fx) = m.step(Duration::from_secs(5), FaceResult::NoFace, t0);
    assert_eq!(s, State::Active);
    assert!(fx.is_empty(), "no effects while nothing changes");
}

#[test]
fn progress_counts_idle_time_then_only_time_without_a_face() {
    let mut m = machine();
    let t0 = Instant::now();
    // Active: the bar is the idle clock, running.
    m.step(Duration::from_secs(10), FaceResult::Unknown, t0);
    let p = m.progress(Duration::from_secs(10), t0).unwrap();
    assert_eq!((p.secs, p.running), (10.0, true));

    // Watching with nobody seen yet: held at "camera opens".
    m.step(Duration::from_secs(30), FaceResult::Unknown, t0);
    let p = m.progress(Duration::from_secs(30), t0).unwrap();
    assert_eq!((p.secs, p.running), (30.0, false));

    // The streak starts: grace plus the streak, running.
    let t1 = t0 + Duration::from_secs(2);
    m.step(Duration::from_secs(32), FaceResult::NoFace, t1);
    let t2 = t1 + Duration::from_secs(5);
    m.step(Duration::from_secs(37), FaceResult::NoFace, t2);
    let p = m.progress(Duration::from_secs(37), t2).unwrap();
    assert_eq!((p.secs, p.running), (35.0, true));

    // A confirmed face clears the streak: back to "camera opens".
    m.step(
        Duration::from_secs(39),
        PRESENT,
        t2 + Duration::from_secs(2),
    );
    m.step(
        Duration::from_secs(41),
        PRESENT,
        t2 + Duration::from_secs(4),
    );
    let p = m
        .progress(Duration::from_secs(41), t2 + Duration::from_secs(4))
        .unwrap();
    assert_eq!((p.secs, p.running), (30.0, false));
}

#[test]
fn progress_passes_the_dim_marker_when_the_screen_dims() {
    let mut m = machine();
    let t0 = Instant::now();
    m.step(Duration::from_secs(30), FaceResult::Unknown, t0);
    m.step(Duration::from_secs(31), FaceResult::NoFace, t0);
    let t = t0 + Duration::from_secs(20);
    let (s, _) = m.step(Duration::from_secs(51), FaceResult::NoFace, t);
    assert_eq!(s, State::Dimmed);
    // idle_grace 30 + dim_after 20: exactly on the Dim marker.
    let p = m.progress(Duration::from_secs(51), t).unwrap();
    assert_eq!(p.secs, 50.0);
}

#[test]
fn a_rung_already_reached_is_a_floor_for_progress() {
    let mut m = machine();
    let t0 = Instant::now();
    m.step(Duration::from_secs(30), FaceResult::Unknown, t0);
    m.step(Duration::from_secs(31), FaceResult::NoFace, t0);
    let t = t0 + Duration::from_secs(20);
    m.step(Duration::from_secs(51), FaceResult::NoFace, t);
    // An Unknown clears the streak but does not wake the screen.
    let t = t + Duration::from_secs(2);
    let (s, _) = m.step(Duration::from_secs(53), FaceResult::Unknown, t);
    assert_eq!(s, State::Dimmed);
    let p = m.progress(Duration::from_secs(53), t).unwrap();
    assert_eq!(
        (p.secs, p.running),
        (50.0, false),
        "pinned to the Dim marker"
    );
}

#[test]
fn progress_is_absent_while_paused() {
    let mut m = machine();
    let t0 = Instant::now();
    m.command(Command::Pause);
    assert_eq!(m.progress(Duration::from_secs(100), t0), None);
}

#[test]
fn progress_extrapolates_only_while_running() {
    let t0 = Instant::now();
    let later = t0 + Duration::from_millis(1500);
    let running = Progress {
        at: t0,
        secs: 10.0,
        running: true,
    };
    assert_eq!(running.secs_at(later), 11.5);
    let held = Progress {
        running: false,
        ..running
    };
    assert_eq!(held.secs_at(later), 10.0);
    let frozen = running.frozen(later);
    assert_eq!((frozen.secs, frozen.running), (11.5, false));
}

#[test]
fn opens_the_camera_once_input_goes_idle() {
    let mut m = machine();
    let t0 = Instant::now();

    let (s, fx) = m.step(Duration::from_secs(30), FaceResult::Unknown, t0);
    assert_eq!(s, State::Watching);
    assert_eq!(
        fx,
        vec![
            Effect::OpenCamera,
            Effect::SetSampleInterval(Duration::from_secs(2)),
        ]
    );
}

#[test]
fn input_returns_to_active_and_closes_the_camera() {
    let mut m = machine();
    let t0 = Instant::now();
    m.step(Duration::from_secs(30), FaceResult::Unknown, t0);

    let (s, fx) = m.step(Duration::ZERO, PRESENT, t0 + Duration::from_secs(2));
    assert_eq!(s, State::Active);
    assert_eq!(
        fx,
        vec![Effect::SetDisplay(DisplayLevel::Full), Effect::CloseCamera]
    );
}

#[test]
fn a_face_seen_while_watching_produces_no_effects() {
    let mut m = machine();
    let t0 = Instant::now();
    m.step(Duration::from_secs(30), FaceResult::Unknown, t0);

    let (s, fx) = m.step(
        Duration::from_secs(32),
        PRESENT,
        t0 + Duration::from_secs(2),
    );
    assert_eq!(s, State::Watching);
    assert!(fx.is_empty());
}

/// Drive the machine from Active into Watching, returning the base instant.
fn into_watching(m: &mut Machine) -> Instant {
    let t0 = Instant::now();
    m.step(Duration::from_secs(30), FaceResult::Unknown, t0);
    assert_eq!(m.state(), State::Watching);
    t0
}

#[test]
fn walks_the_full_ladder_on_one_unbroken_streak() {
    let mut m = machine();
    let t0 = into_watching(&mut m);

    // streak begins
    let (s, fx) = m.step(
        Duration::from_secs(31),
        FaceResult::NoFace,
        t0 + Duration::from_secs(1),
    );
    assert_eq!(s, State::Watching, "not dimmed until dim_after elapses");
    assert!(fx.is_empty());

    // +20s of misses -> Dimmed
    let (s, fx) = m.step(
        Duration::from_secs(51),
        FaceResult::NoFace,
        t0 + Duration::from_secs(21),
    );
    assert_eq!(s, State::Dimmed);
    assert_eq!(fx, vec![Effect::SetDisplay(DisplayLevel::Dim(20))]);

    // +45s of misses -> Away (black overlay, panel still powered)
    let (s, fx) = m.step(
        Duration::from_secs(76),
        FaceResult::NoFace,
        t0 + Duration::from_secs(46),
    );
    assert_eq!(s, State::Away);
    assert_eq!(
        fx,
        vec![
            Effect::SetDisplay(DisplayLevel::Black),
            Effect::SetSampleInterval(Duration::from_secs(1)),
        ]
    );

    // +15m of misses -> Deep (true power off)
    let (s, fx) = m.step(
        Duration::from_secs(960),
        FaceResult::NoFace,
        t0 + Duration::from_secs(901),
    );
    assert_deep(s, &fx);
}

#[test]
fn one_isolated_face_hit_on_a_lit_screen_resets_the_streak() {
    // 16 Dec 2026: a detector that saw the owner on every other probe let
    // the screen dim while they sat there. One sighting wakes, so one holds.
    let mut m = machine();
    let t0 = into_watching(&mut m);

    m.step(
        Duration::from_secs(31),
        FaceResult::NoFace,
        t0 + Duration::from_secs(1),
    );
    m.step(
        Duration::from_secs(41),
        PRESENT,
        t0 + Duration::from_secs(11),
    );
    let (s, _) = m.step(
        Duration::from_secs(51),
        FaceResult::NoFace,
        t0 + Duration::from_secs(21),
    );
    assert_eq!(s, State::Watching, "the sighting restarted the countdown");
    let (s, _) = m.step(
        Duration::from_secs(71),
        FaceResult::NoFace,
        t0 + Duration::from_secs(41),
    );
    assert_eq!(s, State::Dimmed, "streak measured from the miss after it");
}

#[test]
fn two_consecutive_face_hits_clear_the_streak() {
    let mut m = machine();
    let t0 = into_watching(&mut m);

    m.step(
        Duration::from_secs(31),
        FaceResult::NoFace,
        t0 + Duration::from_secs(1),
    );
    m.step(
        Duration::from_secs(33),
        PRESENT,
        t0 + Duration::from_secs(3),
    );
    m.step(
        Duration::from_secs(35),
        PRESENT,
        t0 + Duration::from_secs(5),
    );
    let (s, _) = m.step(
        Duration::from_secs(51),
        FaceResult::NoFace,
        t0 + Duration::from_secs(21),
    );
    assert_eq!(
        s,
        State::Watching,
        "streak restarted at t0+21, dim not yet due"
    );
}

#[test]
fn a_single_unknown_clears_the_streak() {
    let mut m = machine();
    let t0 = into_watching(&mut m);

    m.step(
        Duration::from_secs(31),
        FaceResult::NoFace,
        t0 + Duration::from_secs(1),
    );
    m.step(
        Duration::from_secs(33),
        FaceResult::Unknown,
        t0 + Duration::from_secs(3),
    );
    let (s, _) = m.step(
        Duration::from_secs(51),
        FaceResult::NoFace,
        t0 + Duration::from_secs(21),
    );
    assert_eq!(s, State::Watching, "Unknown reset the streak immediately");
}

#[test]
fn a_distant_face_is_downgraded_to_no_face() {
    let mut m = machine();
    let t0 = into_watching(&mut m);
    let distant = FaceResult::Face {
        count: 1,
        largest_ratio: 0.05,
    };

    m.step(
        Duration::from_secs(31),
        distant,
        t0 + Duration::from_secs(1),
    );
    let (s, _) = m.step(
        Duration::from_secs(51),
        distant,
        t0 + Duration::from_secs(21),
    );
    assert_eq!(s, State::Dimmed, "someone across the room is not presence");
}

#[test]
fn an_unknown_never_walks_the_ladder_back_up() {
    let mut m = machine();
    let t0 = into_watching(&mut m);

    // Fall all the way to Away.
    m.step(
        Duration::from_secs(31),
        FaceResult::NoFace,
        t0 + Duration::from_secs(1),
    );
    let (s, _) = m.step(
        Duration::from_secs(76),
        FaceResult::NoFace,
        t0 + Duration::from_secs(46),
    );
    assert_eq!(s, State::Away);

    // A camera hiccup clears the streak (spec §4.3) but must NOT wake the
    // panel. It does restart the stream, which is no display effect.
    let (s, fx) = m.step(
        Duration::from_secs(80),
        FaceResult::Unknown,
        t0 + Duration::from_secs(50),
    );
    assert_eq!(
        s,
        State::Away,
        "spec §4.7: Unknown does not trigger a wake from Away"
    );
    assert!(
        !fx.iter().any(|e| matches!(e, Effect::SetDisplay(_))),
        "no display effect may be emitted for an Unknown"
    );
}

/// Drive the machine down to a given rung and return the base instant.
fn into_rung(m: &mut Machine, rung: State) -> Instant {
    let t0 = into_watching(m);
    let secs: u64 = match rung {
        State::Dimmed => 21,
        State::Away => 46,
        State::Deep => 901,
        other => panic!("not a rung: {other:?}"),
    };
    m.step(
        Duration::from_secs(31),
        FaceResult::NoFace,
        t0 + Duration::from_secs(1),
    );
    m.step(
        Duration::from_secs(31 + secs),
        FaceResult::NoFace,
        t0 + Duration::from_secs(secs),
    );
    assert_eq!(m.state(), rung);
    t0
}

#[test]
fn one_face_hit_restores_to_full_from_every_rung() {
    for rung in [State::Dimmed, State::Away, State::Deep] {
        let mut m = machine();
        let t0 = into_rung(&mut m, rung);
        let (s, fx) = m.step(
            Duration::from_secs(999),
            PRESENT,
            t0 + Duration::from_secs(902),
        );
        assert_eq!(s, State::Watching, "restored from {rung:?}");
        assert_eq!(
            fx,
            vec![
                Effect::SetDisplay(DisplayLevel::Full),
                Effect::SetSampleInterval(Duration::from_secs(2)),
            ],
            "restored from {rung:?} in one step"
        );
    }
}

#[test]
fn probation_expires_back_to_the_rung_it_came_from() {
    let mut m = machine();
    let t0 = into_rung(&mut m, State::Away);

    // camera-triggered restore
    let (s, _) = m.step(
        Duration::from_secs(999),
        PRESENT,
        t0 + Duration::from_secs(47),
    );
    assert_eq!(s, State::Watching);

    // 10s later with nothing confirming it — back to Away
    let (s, fx) = m.step(
        Duration::from_secs(999),
        FaceResult::NoFace,
        t0 + Duration::from_secs(58),
    );
    assert_eq!(s, State::Away);
    assert_eq!(
        fx,
        vec![
            Effect::SetDisplay(DisplayLevel::Black),
            Effect::SetSampleInterval(Duration::from_secs(1)),
        ]
    );
}

#[test]
fn a_second_hit_confirms_probation() {
    let mut m = machine();
    let t0 = into_rung(&mut m, State::Away);

    m.step(
        Duration::from_secs(999),
        PRESENT,
        t0 + Duration::from_secs(47),
    );
    let (s, fx) = m.step(
        Duration::from_secs(999),
        PRESENT,
        t0 + Duration::from_secs(49),
    );
    assert_eq!(s, State::Watching);
    assert!(fx.is_empty());

    // well past wake_probation — still awake, because it was confirmed
    let (s, _) = m.step(
        Duration::from_secs(999),
        PRESENT,
        t0 + Duration::from_secs(70),
    );
    assert_eq!(s, State::Watching);
}

#[test]
fn probation_preserves_the_miss_streak() {
    let mut m = machine();
    let t0 = into_rung(&mut m, State::Away);

    // spurious wake at +47s, expires at +58s
    m.step(
        Duration::from_secs(999),
        PRESENT,
        t0 + Duration::from_secs(47),
    );
    let (s, _) = m.step(
        Duration::from_secs(999),
        FaceResult::NoFace,
        t0 + Duration::from_secs(58),
    );
    assert_eq!(s, State::Away);

    // The original streak began at t0+1. deep_after is 15m, so Deep is due
    // at t0+901 — NOT 15m after the spurious wake.
    let (s, _) = m.step(
        Duration::from_secs(999),
        FaceResult::NoFace,
        t0 + Duration::from_secs(902),
    );
    assert_eq!(s, State::Deep, "streak resumed rather than restarting");
}

/// No other test distinguishes
/// "2 consecutive hits" from "2 hits ever". Deleting `self.face_run = 0;`
/// from update_streak's NoFace arm currently survives the whole suite.
#[test]
fn non_consecutive_face_hits_do_not_confirm_a_wake() {
    let mut m = machine();
    let t0 = into_rung(&mut m, State::Away);

    // Wake, NoFace, Face: two hits in total, but never two in a row.
    m.step(
        Duration::from_secs(999),
        PRESENT,
        t0 + Duration::from_secs(47),
    );
    m.step(
        Duration::from_secs(999),
        FaceResult::NoFace,
        t0 + Duration::from_secs(49),
    );
    m.step(
        Duration::from_secs(999),
        PRESENT,
        t0 + Duration::from_secs(51),
    );
    let (s, _) = m.step(
        Duration::from_secs(999),
        FaceResult::NoFace,
        t0 + Duration::from_secs(58),
    );
    assert_eq!(
        s,
        State::Away,
        "face_confirm is consecutive, not cumulative"
    );
}

#[test]
fn input_triggered_restore_never_enters_probation() {
    let mut m = machine();
    let t0 = into_rung(&mut m, State::Away);

    let (s, fx) = m.step(
        Duration::ZERO,
        FaceResult::NoFace,
        t0 + Duration::from_secs(47),
    );
    assert_eq!(s, State::Active);
    assert_eq!(
        fx,
        vec![Effect::SetDisplay(DisplayLevel::Full), Effect::CloseCamera]
    );

    // long past wake_probation, still Active — no probation to expire
    let (s, _) = m.step(
        Duration::ZERO,
        FaceResult::NoFace,
        t0 + Duration::from_secs(120),
    );
    assert_eq!(s, State::Active);
}

use crate::core::types::Command;

#[test]
fn a_camera_still_dead_after_its_restart_degrades_and_restores_the_display() {
    // In Away the panel stays powered, so a camera that stops answering is a
    // real fault. (In Deep it is not; see `tests::sighting`.)
    let mut m = machine();
    let t0 = into_rung(&mut m, State::Away);

    let mut last = (State::Away, Vec::new());
    for i in 0..DROPOUT_TO_DEGRADED {
        last = m.step(
            Duration::from_secs(999),
            FaceResult::Unknown,
            t0 + Duration::from_secs(47 + i),
        );
    }
    let (s, fx) = last;

    assert_eq!(s, State::Degraded);
    assert_eq!(
        fx,
        vec![Effect::SetDisplay(DisplayLevel::Full), Effect::CloseCamera]
    );
}

#[test]
fn pausing_releases_the_awake_hold() {
    let mut m = machine();
    let t0 = Instant::now();
    m.set_awake_hold(true);

    // Entering Watching asserts the hold.
    let (_, fx) = m.step(Duration::from_secs(30), FaceResult::Unknown, t0);
    assert!(fx.contains(&Effect::SetAwakeHold(true)));

    // Pause must release it. `step` returns early while Paused, so if the
    // command does not emit this, nothing ever will and the system stays
    // awake for the whole pause.
    let (s, fx) = m.command(Command::Pause);
    assert_eq!(s, State::Paused);
    assert!(
        fx.contains(&Effect::SetAwakeHold(false)),
        "pause must release the awake hold, got {fx:?}"
    );

    let (s, fx) = m.command(Command::Resume);
    assert_eq!(s, State::Active);
    assert!(
        fx.contains(&Effect::SetAwakeHold(true)),
        "resume re-asserts it, got {fx:?}"
    );
}

#[test]
fn degraded_ignores_faces_until_the_retry_window_elapses() {
    let mut m = machine();
    let t0 = into_rung(&mut m, State::Away);
    for i in 0..DROPOUT_TO_DEGRADED {
        m.step(
            Duration::from_secs(999),
            FaceResult::Unknown,
            t0 + Duration::from_secs(902 + i),
        );
    }
    let (s, _) = m.step(
        Duration::from_secs(999),
        PRESENT,
        t0 + Duration::from_secs(916),
    );
    assert_eq!(s, State::Degraded);
}

#[test]
fn pause_restores_the_display_and_resume_returns_to_active() {
    let mut m = machine();
    let t0 = into_rung(&mut m, State::Away);

    let (s, fx) = m.command(Command::Pause);
    assert_eq!(s, State::Paused);
    assert_eq!(
        fx,
        vec![Effect::SetDisplay(DisplayLevel::Full), Effect::CloseCamera]
    );

    // steps do nothing while paused
    let (s, fx) = m.step(
        Duration::from_secs(999),
        FaceResult::NoFace,
        t0 + Duration::from_secs(999),
    );
    assert_eq!(s, State::Paused);
    assert!(fx.is_empty());

    let (s, fx) = m.command(Command::Resume);
    assert_eq!(s, State::Active);
    assert!(fx.is_empty());
}

#[test]
fn a_closed_camera_reporting_unknown_never_degrades() {
    let mut m = machine();
    let t0 = Instant::now();
    // Active, camera closed, engine feeds Unknown every tick for a long while.
    for i in 0..10 {
        let (s, fx) = m.step(
            Duration::from_secs(1),
            FaceResult::Unknown,
            t0 + Duration::from_secs(i),
        );
        assert_eq!(s, State::Active, "tick {i} must stay Active");
        assert!(fx.is_empty(), "tick {i} must produce no effects");
    }
}

#[test]
fn awake_hold_is_emitted_only_when_enabled() {
    let mut m = machine();
    let t0 = Instant::now();
    m.set_awake_hold(true);

    // Active -> Watching. Camera opens; hold is asserted.
    let (s, fx) = m.step(Duration::from_secs(30), FaceResult::Unknown, t0);
    assert_eq!(s, State::Watching);
    assert!(
        fx.contains(&Effect::SetAwakeHold(true)),
        "hold asserted on entering Watching"
    );

    // First NoFace after opening: this is the tick that STARTS the miss streak.
    let (s, fx) = m.step(
        Duration::from_secs(999),
        FaceResult::NoFace,
        t0 + Duration::from_secs(2),
    );
    assert_eq!(
        s,
        State::Watching,
        "streak has just started, nothing steps down yet"
    );
    assert!(
        !fx.iter().any(|e| matches!(e, Effect::SetAwakeHold(_))),
        "hold value is unchanged, so nothing is re-emitted"
    );

    // dim_after (20s) has now elapsed since the streak started at t0+2.
    let (s, fx) = m.step(
        Duration::from_secs(999),
        FaceResult::NoFace,
        t0 + Duration::from_secs(23),
    );
    assert_eq!(s, State::Dimmed);
    assert!(
        fx.contains(&Effect::SetAwakeHold(false)),
        "hold released on stepping down"
    );
}

/// Deep's effects: the panel off, and the camera back on the away interval
/// (1 s in `machine()`), whichever way the machine got there.
fn assert_deep(s: State, fx: &[Effect]) {
    assert_eq!(s, State::Deep);
    assert_eq!(
        fx,
        [
            Effect::SetDisplay(DisplayLevel::Off),
            Effect::SetSampleInterval(Duration::from_secs(1)),
        ]
    );
}

mod degraded;
mod person;
mod restart;
mod sighting;

#[test]
fn probation_lapsing_to_deep_restores_the_away_sample_interval() {
    let mut m = machine();
    let t0 = into_rung(&mut m, State::Deep);
    m.step(
        Duration::from_secs(999),
        PRESENT,
        t0 + Duration::from_secs(902),
    );
    let (s, fx) = m.step(
        Duration::from_secs(999),
        FaceResult::NoFace,
        t0 + Duration::from_secs(913),
    );
    assert_deep(s, &fx);
}

#[test]
fn unknowns_from_an_earlier_watching_spell_do_not_count_towards_degraded() {
    let mut m = machine();
    let t0 = into_watching(&mut m);
    let mut t = t0;
    let mut tick = |m: &mut Machine, idle: u64, face| {
        t += Duration::from_secs(1);
        m.step(Duration::from_secs(idle), face, t)
    };
    // Absorb the start-up window, then leave two Unknowns counted.
    for _ in 0..START_PROBES + 2 {
        tick(&mut m, 30, FaceResult::Unknown);
    }
    tick(&mut m, 0, FaceResult::Unknown);
    assert_eq!(m.state(), State::Active);
    tick(&mut m, 30, FaceResult::Unknown);
    for _ in 0..START_PROBES + 2 {
        tick(&mut m, 30, FaceResult::Unknown);
    }
    assert_eq!(
        m.state(),
        State::Watching,
        "two fresh Unknowns are not three"
    );
}
