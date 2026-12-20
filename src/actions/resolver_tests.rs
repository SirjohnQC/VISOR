use super::*;

#[test]
fn broadcast_is_refused_automatically_when_several_monitors_are_attached() {
    assert!(!broadcast_allowed("auto", 2));
    assert!(broadcast_allowed("auto", 1));
    // explicit opt-in overrides the quarantine
    assert!(broadcast_allowed("broadcast", 3));
}

#[test]
fn dim_falls_through_to_overlay_when_ddc_does_not_confirm() {
    let plan = plan_for(
        DisplayLevel::Dim(20),
        DdcCapability {
            brightness_confirmed: false,
            power: true,
        },
    );
    assert_eq!(plan, Mechanism::Overlay);

    let plan = plan_for(
        DisplayLevel::Dim(20),
        DdcCapability {
            brightness_confirmed: true,
            power: true,
        },
    );
    assert_eq!(plan, Mechanism::Ddc);
}

#[test]
fn black_never_uses_ddc() {
    let plan = plan_for(
        DisplayLevel::Black,
        DdcCapability {
            brightness_confirmed: true,
            power: true,
        },
    );
    assert_eq!(
        plan,
        Mechanism::Overlay,
        "Black must not power-cycle the panel"
    );
}

#[test]
fn off_prefers_ddc_and_degrades_to_the_broadcast_not_the_overlay() {
    let cap = DdcCapability {
        brightness_confirmed: true,
        power: true,
    };
    assert_eq!(plan_for(DisplayLevel::Off, cap), Mechanism::Ddc);

    // Regression: this used to answer `Overlay`, which made
    // `Mechanism::Broadcast` unreachable from `plan_for` and left
    // `broadcast::set_power` as dead code. On a machine whose panel does
    // not speak DDC/CI -- which is the machine VISOR was written on --
    // that silently turned `Deep` into a second `Away`: a black overlay
    // over a panel that was still fully powered.
    let cap = DdcCapability {
        brightness_confirmed: true,
        power: false,
    };
    assert_eq!(plan_for(DisplayLevel::Off, cap), Mechanism::Broadcast);
}

#[test]
fn every_mechanism_is_reachable_from_plan_for() {
    // The bug above was not that a branch was wrong, it was that a whole
    // mechanism had no way to be selected. This asserts the enum and the
    // planner cannot drift apart again.
    let caps = [
        DdcCapability {
            brightness_confirmed: true,
            power: true,
        },
        DdcCapability {
            brightness_confirmed: false,
            power: false,
        },
    ];
    let levels = [
        DisplayLevel::Full,
        DisplayLevel::Dim(20),
        DisplayLevel::Black,
        DisplayLevel::Off,
    ];
    let mut seen = Vec::new();
    for c in caps {
        for l in levels {
            let m = plan_for(l, c);
            if !seen.contains(&m) {
                seen.push(m);
            }
        }
    }
    for m in [Mechanism::Ddc, Mechanism::Overlay, Mechanism::Broadcast] {
        assert!(seen.contains(&m), "{m:?} is unreachable from plan_for");
    }
}

#[test]
fn shutdown_wakes_a_standby_panel_without_waiting_for_tick() {
    assert!(standby_wake_needed(Some(PoweredOff::Standby), false));
    assert!(standby_wake_needed(None, true));
    assert!(!standby_wake_needed(None, false));
    assert!(!standby_wake_needed(Some(PoweredOff::Ddc), false));
}

#[test]
fn a_monitor_with_no_pending_restore_is_not_written_to() {
    assert_eq!(restore_attempts(false), 0);
    assert!(
        restore_attempts(true) > 1,
        "a pending restore must still get a retry"
    );
}

#[test]
fn no_brightness_ddc_while_windows_has_the_display_off() {
    // 16 Dec 2026: a dim sent to a panel in standby was refused, and DDC
    // dimming was written off until a retry three minutes later.
    assert!(ddc_brightness_allowed(false, false));
    assert!(!ddc_brightness_allowed(false, true));
    assert!(!ddc_brightness_allowed(true, false));
}

#[test]
fn the_channel_display_forwards_levels_without_touching_windows() {
    let (tx, rx) = std::sync::mpsc::channel();
    let mut d = ChannelDisplay { tx };
    d.apply(DisplayLevel::Dim(20));
    d.apply(DisplayLevel::Full);
    assert_eq!(
        rx.try_recv(),
        Ok(DisplayRequest::Level(DisplayLevel::Dim(20)))
    );
    assert_eq!(rx.try_recv(), Ok(DisplayRequest::Level(DisplayLevel::Full)));
    d.camera_wake(None);
    assert_eq!(rx.try_recv(), Ok(DisplayRequest::CameraWake(None)));
}

#[test]
fn a_dropped_receiver_does_not_panic_the_engine() {
    // Spec §8: a display failure must never propagate into a state change.
    let (tx, rx) = std::sync::mpsc::channel();
    drop(rx);
    let mut d = ChannelDisplay { tx };
    d.apply(DisplayLevel::Black); // must not panic
}
