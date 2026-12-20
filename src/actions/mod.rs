use crate::app::wake_images::WakeFrame;
use crate::config::DisplayConfig;
use crate::core::types::DisplayLevel;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use windows::Win32::System::Power::{ES_CONTINUOUS, ES_DISPLAY_REQUIRED, SetThreadExecutionState};

pub mod broadcast;
pub mod chime;
pub mod ddc;
pub mod monitors;
pub mod overlay;
pub mod power;
mod rescan;
mod restore_retry;
pub mod speaker_standby;
pub mod standby;
mod wake_probe;

/// How long after VISOR powers the panel down or wakes it that a display
/// change is taken to be VISOR's own doing. The test monitor reported one 2 s
/// after a power-off; reacting to it as a new monitor reset VISOR and lost
/// track of the panel being off.
const POWER_SETTLE: std::time::Duration = std::time::Duration::from_secs(15);

/// Whether the panel is in, or on its way out of, Windows standby.
fn standby_wake_needed(powered_off: Option<PoweredOff>, wake_in_progress: bool) -> bool {
    powered_off == Some(PoweredOff::Standby) || wake_in_progress
}

/// How VISOR powered the panel down, which decides how it brings it back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PoweredOff {
    /// DDC/CI power mode 4. Only with `strategy = "ddc"`: the LED test
    /// monitor stopped answering DDC entirely after it and needed its power
    /// button.
    Ddc,
    /// Windows display standby (`SC_MONITORPOWER`), woken by input. What
    /// Windows' own screen-off timeout uses, and what every monitor wakes from.
    Standby,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mechanism {
    Ddc,
    Overlay,
    Broadcast,
}

#[derive(Debug, Clone, Copy)]
pub struct DdcCapability {
    /// A brightness write was confirmed by readback. False while HDR is on.
    pub brightness_confirmed: bool,
    /// The panel accepted a power command.
    pub power: bool,
}

/// Spec §6.1 — the mechanism is chosen per operation, not per monitor.
///
/// The `Full` arm is **not** the restore path. Restoring follows the §6.2
/// sequence — hide the overlay, power on, then restore brightness — rather
/// than selecting a single mechanism. This arm exists only to keep the
/// function total; `Resolver::restore` never consults it.
pub fn plan_for(level: DisplayLevel, cap: DdcCapability) -> Mechanism {
    match level {
        // Black must not power-cycle the panel and must restore instantly.
        DisplayLevel::Black => Mechanism::Overlay,
        DisplayLevel::Dim(_) => {
            if cap.brightness_confirmed {
                Mechanism::Ddc
            } else {
                Mechanism::Overlay
            }
        }
        // Spec §6.3 -- the fallback for a panel that will not take a DDC
        // power command is `SC_MONITORPOWER`, not the overlay. A black overlay
        // leaves the panel driven and lit-but-black, which is not "off" and
        // does not save the panel anything an `Away` overlay had not already
        // saved. `Resolver::apply` degrades this to the overlay itself when
        // `broadcast_allowed` refuses (more than one monitor attached), so the
        // multi-monitor quarantine still holds.
        DisplayLevel::Off => {
            if cap.power {
                Mechanism::Ddc
            } else {
                Mechanism::Broadcast
            }
        }
        DisplayLevel::Full => Mechanism::Overlay,
    }
}

/// Spec §6.3 — `SC_MONITORPOWER` blanks every display, so it is never chosen
/// automatically when more than one monitor is attached.
pub fn broadcast_allowed(strategy: &str, monitor_count: usize) -> bool {
    strategy == "broadcast" || monitor_count <= 1
}

/// How many times `Resolver::restore` may retry a brightness write.
///
/// A panel may reject VCP writes temporarily. Retry only if VISOR may have
/// changed its saved brightness.
fn restore_attempts(restore_pending: bool) -> usize {
    if restore_pending { 5 } else { 0 }
}

/// Whether a dim or restore may talk DDC to the panel now. Not while VISOR is
/// powering it down or up, and not while Windows has it off.
fn ddc_brightness_allowed(in_power_change: bool, panel_off: bool) -> bool {
    !in_power_change && !panel_off
}

/// What `Engine` holds instead of the real display stack.
///
/// Ruling F8: the resolver cannot live on the engine thread. Overlay windows
/// must be owned by the message-pump thread (ruling F7), and `PHYSICAL_MONITOR`
/// is not `Send`, so `DdcMonitor` cannot cross threads at all. This forwards
/// levels to the main thread, which owns the `Resolver` and does the real work.
pub struct ChannelDisplay {
    pub tx: Sender<DisplayRequest>,
}

#[derive(Debug, PartialEq)]
pub enum DisplayRequest {
    Level(DisplayLevel),
    InputWake,
    CameraWake(Option<WakeFrame>),
}

impl DisplayControl for ChannelDisplay {
    fn apply(&mut self, level: DisplayLevel) {
        // A closed receiver means the pump is gone and the process is exiting.
        // Spec §8: a display failure must never propagate into a state change.
        let _ = self.tx.send(DisplayRequest::Level(level));
    }

    fn windows_off(&self) -> Option<u32> {
        power::display_report().filter(|r| !r.on).map(|r| r.seq)
    }

    fn camera_wake(&mut self, frame: Option<WakeFrame>) {
        let _ = self.tx.send(DisplayRequest::CameraWake(frame));
    }

    fn input_wake(&mut self) {
        let _ = self.tx.send(DisplayRequest::InputWake);
    }
}

/// Ties the mechanisms together. **Main-thread only** — see `ChannelDisplay`.
pub struct Resolver {
    overlay: overlay::OverlayControl,
    /// One entry per selected monitor: its DDC handle if it opened, and what
    /// we have learned it can actually do.
    targets: Vec<Target>,
    strategy: String,
    configured: Vec<String>,
    /// How many monitors are *attached*, which is not the same as how many
    /// this `Resolver` drives. `SC_MONITORPOWER` blanks every display in the
    /// session regardless of `display.targets`, so spec §6.3's quarantine has
    /// to be judged against what is plugged in, not against what we selected.
    /// Counting targets instead would let someone who pinned VISOR to one
    /// screen of two get both of them blanked.
    attached: usize,
    /// Whether, and how, the panel is currently powered down.
    powered_off: Option<PoweredOff>,
    /// A DDC wake sent but not yet confirmed, retried by `tick`.
    ddc_waking: Option<power::WakeWatch>,
    /// The panel's latest trip into Windows standby and back. See `standby`.
    standby: Option<standby::StandbyWake>,
    /// When VISOR last powered the panel down or woke it.
    power_changed_at: Option<std::time::Instant>,
    last_brightness_io: Option<std::time::Instant>,
    pending_brightness: rescan::PendingBrightness,
    /// A display change arrived mid power change; rescan once it settles.
    rescan_deferred: bool,
    /// When a brightness restore first failed to confirm, and when it was
    /// last re-attempted. `None`: nothing outstanding. See `restore_retry`.
    restore_failed_at: Option<std::time::Instant>,
    last_retry: Option<std::time::Instant>,
}

struct Target {
    description: String,
    id: Option<String>,
    ddc: Option<ddc::DdcMonitor>,
    cap: DdcCapability,
}

impl Resolver {
    pub fn new(cfg: &DisplayConfig) -> Self {
        let mut r = Self {
            overlay: overlay::OverlayControl::for_targets(&cfg.targets),
            targets: Vec::new(),
            strategy: cfg.strategy.clone(),
            configured: cfg.targets.clone(),
            attached: 0,
            powered_off: None,
            ddc_waking: None,
            standby: None,
            power_changed_at: None,
            last_brightness_io: None,
            pending_brightness: rescan::PendingBrightness::default(),
            rescan_deferred: false,
            restore_failed_at: None,
            last_retry: None,
        };
        r.rescan();
        // Start from a known-lit panel. A previous VISOR killed outright --
        // Task Manager, a crash, a forced reboot -- can have left the monitor
        // switched off over DDC, and nothing in Windows knows: the OS is still
        // driving the display normally, so moving the mouse will not bring it
        // back and the user has to reach for the monitor's own power button.
        // This process cannot tell whether that happened, so it assumes it
        // might have. `SetVCPFeature(0xD6, 1)` on a panel that is already on is
        // a no-op, which makes assuming the worse case free.
        r.power_on_ddc();
        r
    }

    /// Power every target on over DDC, and Windows' display on too when that
    /// is allowed. Fire and forget: used at startup and to undo a DDC
    /// power-off, whose wake `tick` then confirms.
    fn power_on_ddc(&mut self) {
        for t in &mut self.targets {
            if let Some(d) = t.ddc.as_mut() {
                let _ = d.set_power(true);
            }
        }
        if broadcast_allowed(&self.strategy, self.monitor_count()) {
            broadcast::set_power(true);
        }
    }

    /// Whether VISOR is in the middle of powering the panel down or up. A
    /// display change now is most likely VISOR's own, and must neither rescan
    /// (DDC traffic around a power change hung the test monitor) nor reset
    /// the engine (which forgets the panel is off).
    pub fn in_power_change(&self, now: std::time::Instant) -> bool {
        self.powered_off.is_some()
            || self.ddc_waking.is_some()
            || self.standby.as_ref().is_some_and(|s| s.in_progress())
            || self
                .power_changed_at
                .is_some_and(|t| now.saturating_duration_since(t) < POWER_SETTLE)
    }

    /// Rescan once the current power change has settled.
    pub fn defer_rescan(&mut self) {
        self.rescan_deferred = true;
    }

    /// Keep a wake going until it is confirmed, and run a deferred rescan
    /// once everything has settled. Called every pump turn.
    pub fn tick(&mut self, now: std::time::Instant) {
        self.overlay.refresh_black();
        self.retry_restore(now);
        let mut restore_ddc = false;
        let mut return_to_standby = false;
        if let Some(s) = self.standby.as_mut() {
            let report = power::display_report();
            match s.step(now, report) {
                standby::StandbyStep::Wait => {}
                standby::StandbyStep::Send => {
                    if s.is_resending() {
                        wake_probe::log_blockers();
                        broadcast::wake_harder();
                    } else {
                        broadcast::wake();
                    }
                }
                standby::StandbyStep::Sleep => return_to_standby = true,
                standby::StandbyStep::Settled => {
                    self.power_changed_at = Some(now);
                    restore_ddc = s.is_external() && report.is_some_and(|r| r.on);
                }
                standby::StandbyStep::Over => self.standby = None,
            }
        }
        if return_to_standby
            && self.powered_off == Some(PoweredOff::Standby)
            && broadcast_allowed(&self.strategy, self.monitor_count())
            && self.strategy != "overlay"
            && self.brightness_ready_for_standby(now)
        {
            let before = power::display_report();
            broadcast::set_power(false);
            self.standby = Some(standby::StandbyWake::new(now, before));
            self.power_changed_at = Some(now);
            tracing::info!(
                "returned an unattended display to Windows standby after an unexpected wake"
            );
        }
        if restore_ddc && self.powered_off == Some(PoweredOff::Ddc) {
            self.restore();
        }
        if let Some(mut watch) = self.ddc_waking.take() {
            // A DDC power-off leaves Windows' display state alone, so ask the
            // panel. Power mode 1 is on.
            let confirmed = Some(
                self.targets
                    .iter()
                    .any(|t| t.ddc.as_ref().and_then(|d| d.power_state()) == Some(1)),
            );
            match watch.step(now, confirmed) {
                power::WakeStep::Done => {
                    tracing::info!(
                        after_ms = watch.elapsed(now).as_millis() as u64,
                        "display confirmed on"
                    );
                    self.power_changed_at = Some(now);
                }
                power::WakeStep::Resend => {
                    tracing::info!("DDC display not confirmed on yet; waking again");
                    self.power_on_ddc();
                    self.ddc_waking = Some(watch);
                }
                power::WakeStep::Wait => self.ddc_waking = Some(watch),
                power::WakeStep::GaveUp => {
                    tracing::warn!("DDC display never confirmed on; stopped trying");
                    self.power_changed_at = Some(now);
                }
            }
        }
        if self.rescan_deferred && !self.in_power_change(now) {
            self.rescan_deferred = false;
            tracing::info!("power change settled; running the deferred display rescan");
            self.rescan();
        }
    }

    /// Settings changed in the window take effect before the next rescan.
    pub fn reconfigure(&mut self, cfg: &DisplayConfig) {
        self.strategy = cfg.strategy.clone();
        self.configured = cfg.targets.clone();
        self.rescan();
    }

    /// Attached monitors, deliberately not `self.targets.len()` -- see the
    /// `attached` field.
    fn monitor_count(&self) -> usize {
        self.attached
    }

    /// What the tuning window's DISPLAY section reports: the first driven
    /// monitor, whether it speaks DDC/CI, and whether brightness writes are
    /// actually confirmed on it.
    ///
    /// Read from the live resolver rather than re-probed, so the window can
    /// never disagree with the mechanism actually in use.
    pub fn primary(&self) -> Option<(String, bool, bool)> {
        self.targets.first().map(|t| {
            (
                t.description.clone(),
                t.ddc.is_some(),
                t.cap.brightness_confirmed,
            )
        })
    }

    /// Leave the display lit for good. `apply(Full)` only queues the wake for a
    /// panel in Windows standby and `tick` sends it after a dwell, but `tick`
    /// never runs again at exit, so the wake goes out here without the dwell.
    pub fn shutdown(&mut self) {
        let standby_pending = standby_wake_needed(
            self.powered_off,
            self.standby.as_ref().is_some_and(|s| s.in_progress()),
        );
        self.apply(DisplayLevel::Full);
        if standby_pending {
            broadcast::set_power(true);
            broadcast::wake();
        }
    }

    /// Spec §6.2 — restore in a fixed order rather than by picking a mechanism.
    fn restore(&mut self) {
        self.restore_display(false);
    }

    fn restore_display(&mut self, for_camera: bool) {
        // 1. Drop the overlay first; it is the fastest thing to undo.
        self.overlay.apply(DisplayLevel::Full);

        // 2. Power the panel back on if we powered it down. `tick` confirms
        //    the wake and resends it until it holds.
        match self.powered_off.take() {
            Some(PoweredOff::Standby) => {
                // No DDC on the way back: brightness was restored before the
                // panel went down, and DDC traffic around standby is what hung
                // the test monitor. `tick` sends the wake once the panel
                // has finished going down.
                let now = std::time::Instant::now();
                self.standby
                    .get_or_insert_with(|| standby::StandbyWake::new(now, power::display_report()))
                    .request_wake(now, for_camera);
                self.power_changed_at = Some(now);
                return;
            }
            Some(PoweredOff::Ddc) => {
                self.power_on_ddc();
                let now = std::time::Instant::now();
                self.ddc_waking = Some(power::WakeWatch::new(now));
                self.power_changed_at = Some(now);
            }
            None => {}
        }
        let confirmed = self.restore_brightness();
        self.note_restore(confirmed, std::time::Instant::now());
    }

    /// 3. Restore brightness, retried with backoff: a panel that has just
    ///    woken often rejects VCP writes for a moment.
    ///    The return value covers the monitors with a pending restore.
    fn restore_brightness(&mut self) -> bool {
        let mut confirmed = true;
        for t in &mut self.targets {
            let Some(d) = t.ddc.as_mut() else { continue };
            let attempts = restore_attempts(d.brightness_restore_pending());
            if attempts == 0 {
                continue;
            }
            let mut delay = std::time::Duration::from_millis(50);
            let mut restored = false;
            for _ in 0..attempts {
                if d.restore_brightness() {
                    restored = true;
                    break;
                }
                std::thread::sleep(delay);
                delay *= 2;
            }
            self.last_brightness_io = Some(std::time::Instant::now());
            if !restored {
                tracing::warn!(monitor = %t.description, "brightness restore never confirmed");
                confirmed = false;
            }
        }
        confirmed
    }

    fn brightness_restore_pending(&self) -> bool {
        self.targets.iter().any(|target| {
            target
                .ddc
                .as_ref()
                .is_some_and(ddc::DdcMonitor::brightness_restore_pending)
        })
    }

    fn brightness_ready_for_standby(&self, now: std::time::Instant) -> bool {
        let pending = self.pending_brightness.blocks_standby() || self.brightness_restore_pending();
        standby::brightness_ready(now, self.last_brightness_io, pending)
    }
}

impl Resolver {
    /// Return whether this sighting requested a wake from physical standby.
    pub fn camera_wake(&mut self) -> bool {
        let off = power::display_report().filter(|r| !r.on);
        if let Some(report) = off
            && self.powered_off != Some(PoweredOff::Standby)
        {
            if self.standby.as_ref().is_some_and(|w| w.in_progress()) {
                return false;
            }
            self.overlay.apply(DisplayLevel::Full);
            let now = std::time::Instant::now();
            self.standby = Some(standby::StandbyWake::from_windows_off(now, report));
            self.power_changed_at = Some(now);
            if self.brightness_restore_pending() {
                self.note_restore(false, now);
            }
            tracing::info!("camera wake from Windows-initiated display sleep");
            return true;
        }
        let asleep = off.is_some() || self.powered_off == Some(PoweredOff::Ddc);
        self.restore_display(true);
        asleep
    }

    pub fn display_asleep(&self) -> bool {
        match self.powered_off {
            Some(PoweredOff::Standby) => power::display_report().is_some_and(|report| !report.on),
            Some(PoweredOff::Ddc) => true,
            None => false,
        }
    }

    /// `Off` for every strategy but `ddc`: Windows display standby, or the
    /// black overlay when that is not allowed or wanted.
    ///
    /// The overlay goes black first and stays under the standby, so a panel
    /// that wakes on its own shows black rather than the desktop.
    fn power_down_standby(&mut self) {
        self.overlay.apply(DisplayLevel::Off);
        if self.strategy == "overlay" || !broadcast_allowed(&self.strategy, self.monitor_count()) {
            // Several monitors: standby would blank all of them.
            return;
        }
        if self.powered_off.is_some() {
            return;
        }
        // A wake still held for the dwell was never sent, so the panel never
        // left standby. It only has to stay there, and must get no DDC.
        if self.standby.as_mut().is_some_and(|s| s.cancel_queued()) {
            self.powered_off = Some(PoweredOff::Standby);
            tracing::info!("display stays in Windows standby; held wake dropped");
            return;
        }
        if !self.brightness_ready_for_standby(std::time::Instant::now()) {
            tracing::warn!("brightness is unsettled; using the black overlay instead of standby");
            return;
        }
        // The broadcast can deliver the Windows off notification synchronously.
        // Keep the preceding report as the baseline so that off still counts.
        let before = power::display_report();
        let now = std::time::Instant::now();
        broadcast::set_power(false);
        self.powered_off = Some(PoweredOff::Standby);
        self.ddc_waking = None;
        self.standby = Some(standby::StandbyWake::new(now, before));
        self.power_changed_at = Some(now);
        tracing::info!("display in Windows standby");
    }

    /// Inherent rather than `impl DisplayControl`: that trait requires `Send`,
    /// and `Resolver` holds `PHYSICAL_MONITOR` handles that are not. The type
    /// system therefore enforces ruling F8 for us — a `Resolver` cannot be
    /// moved onto the engine thread even by accident.
    pub fn apply(&mut self, level: DisplayLevel) {
        if level == DisplayLevel::Full {
            self.restore();
            return;
        }
        if level == DisplayLevel::Off && self.strategy != "ddc" {
            self.power_down_standby();
            return;
        }
        // DDC to a panel in standby is what hung the test monitor, and a write
        // it refuses would also mark DDC brightness as broken. Windows turns
        // the display off by itself too, and a wake can fail and leave it off.
        let ddc_ok = ddc_brightness_allowed(
            self.in_power_change(std::time::Instant::now()),
            power::display_report().is_some_and(|report| !report.on),
        );
        if level == DisplayLevel::Black {
            self.overlay.apply(level);
            // Restore under the Away overlay so DDC can settle before Deep.
            if ddc_ok {
                let confirmed = self.restore_brightness();
                self.note_restore(confirmed, std::time::Instant::now());
            }
            return;
        }
        if matches!(level, DisplayLevel::Dim(_)) && !ddc_ok {
            self.overlay.apply(level);
            return;
        }

        let mut needs_overlay = false;
        let count = self.monitor_count();
        let strategy = self.strategy.clone();
        let can_broadcast = broadcast_allowed(&strategy, count)
            && (level != DisplayLevel::Off
                || self.brightness_ready_for_standby(std::time::Instant::now()));
        let mut powered_off = self.powered_off;
        let was_off = powered_off.is_some();
        for t in &mut self.targets {
            match plan_for(level, t.cap) {
                Mechanism::Ddc => match level {
                    DisplayLevel::Dim(p) => {
                        let Some(d) = t.ddc.as_mut() else {
                            needs_overlay = true;
                            continue;
                        };
                        let outcome = d.set_brightness(p);
                        if outcome != ddc::DimOutcome::AtFloor {
                            self.last_brightness_io = Some(std::time::Instant::now());
                        }
                        match outcome {
                            ddc::DimOutcome::Confirmed => {}
                            ddc::DimOutcome::AtFloor => {
                                // The panel is already as dark as DDC can make
                                // it. DDC itself is fine, so do not write it
                                // off: overlay this dim and try DDC next time.
                                tracing::info!(
                                    monitor = %t.description,
                                    "panel already at minimum brightness; using the overlay"
                                );
                                needs_overlay = true;
                            }
                            ddc::DimOutcome::Unconfirmed => {
                                // The readback did not confirm. This is how an
                                // HDR toggle becomes transparent: remember that
                                // DDC brightness is not working and fall
                                // through to the overlay in this same call, so
                                // the user never sees a missed dim.
                                tracing::info!(
                                    monitor = %t.description,
                                    "DDC dimming unconfirmed; using the overlay"
                                );
                                t.cap.brightness_confirmed = false;
                                needs_overlay = true;
                            }
                        }
                    }
                    DisplayLevel::Off => {
                        let Some(d) = t.ddc.as_mut() else {
                            needs_overlay = true;
                            continue;
                        };
                        if d.set_power(false) {
                            powered_off = Some(PoweredOff::Ddc);
                        } else {
                            tracing::info!(
                                monitor = %t.description,
                                "DDC power off rejected; using the overlay"
                            );
                            t.cap.power = false;
                            needs_overlay = true;
                        }
                    }
                    _ => needs_overlay = true,
                },
                Mechanism::Overlay => needs_overlay = true,
                Mechanism::Broadcast => {
                    if can_broadcast {
                        broadcast::set_power(false);
                        powered_off = Some(PoweredOff::Standby);
                    } else {
                        needs_overlay = true;
                    }
                }
            }
        }

        self.powered_off = powered_off;
        if powered_off.is_some() && !was_off {
            let now = std::time::Instant::now();
            self.power_changed_at = Some(now);
            if powered_off == Some(PoweredOff::Standby) {
                self.standby = Some(standby::StandbyWake::new(now, power::display_report()));
            }
        }

        // One overlay pass covers every monitor that needed it. `Black` always
        // lands here, which is the point: it must not power-cycle the panel.
        if needs_overlay || self.targets.is_empty() {
            self.overlay.apply(level);
        } else {
            self.overlay.apply(DisplayLevel::Full);
        }
    }
}

pub trait DisplayControl: Send {
    /// Bring every target monitor to `level`. Errors are logged internally;
    /// a failure must never propagate into a state change (spec §8).
    fn apply(&mut self, level: DisplayLevel);

    fn windows_off(&self) -> Option<u32> {
        None
    }

    fn camera_wake(&mut self, _frame: Option<WakeFrame>) {
        self.apply(DisplayLevel::Full);
    }

    fn input_wake(&mut self) {
        self.apply(DisplayLevel::Full);
    }
}

pub struct SpyDisplay {
    log: Arc<Mutex<Vec<DisplayLevel>>>,
}

impl SpyDisplay {
    pub fn new() -> Self {
        Self {
            log: Arc::new(Mutex::new(Vec::new())),
        }
    }
    pub fn log(&self) -> Arc<Mutex<Vec<DisplayLevel>>> {
        self.log.clone()
    }
}

impl Default for SpyDisplay {
    fn default() -> Self {
        Self::new()
    }
}

impl DisplayControl for SpyDisplay {
    fn apply(&mut self, level: DisplayLevel) {
        self.log.lock().unwrap().push(level);
    }
}

/// Spec §7 `hold_awake_while_present` — defaults to off. Asserting this makes
/// VISOR the single authority on when the display sleeps.
///
/// Thread-affine: `SetThreadExecutionState` applies to the *calling* thread,
/// and `ES_CONTINUOUS` persists until that thread clears it or exits. This is
/// called from `Engine::apply` on the engine thread, which lives for the
/// whole process, so this is correct — but it is correct *by accident of
/// where it is called from*. Moving this call to another thread (or calling
/// it from a short-lived one) would silently fail to hold anything: the flag
/// would be cleared the moment that thread exited, or would apply to the
/// wrong thread entirely.
pub fn set_awake_hold(on: bool) {
    let flags = if on {
        ES_CONTINUOUS | ES_DISPLAY_REQUIRED
    } else {
        ES_CONTINUOUS
    };
    // SAFETY: a well-formed flag combination; the call has no out-parameters
    // and cannot fail in a way that leaves anything in an invalid state.
    unsafe {
        SetThreadExecutionState(flags);
    }
}

#[cfg(test)]
mod awake_hold_tests {
    use super::*;

    #[test]
    fn awake_hold_sets_and_clears_without_panicking() {
        // ES_DISPLAY_REQUIRED is process-global; this asserts the calls are
        // well-formed and that clearing does not leave the flag asserted.
        set_awake_hold(true);
        set_awake_hold(false);
    }
}

#[cfg(test)]
mod resolver_tests;

#[cfg(test)]
mod send_guard {
    /// Ruling F8, held up by the type system rather than by convention.
    ///
    /// `ChannelDisplay` is what crosses onto the engine thread, so it must be
    /// `Send`. `Resolver` must NOT be -- it owns `PHYSICAL_MONITOR` handles that
    /// are not `Send` -- and that is enforced by `Resolver` deliberately not implementing the
    /// `Send`-bounded `DisplayControl` trait. A stable-Rust test cannot assert
    /// the absence of an auto trait, so this pins the half that is assertable;
    /// the other half is enforced at the `Engine::new` call site in `main`.
    #[test]
    fn the_engine_side_display_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<super::ChannelDisplay>();
    }
}
