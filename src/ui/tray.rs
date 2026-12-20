use crate::actions::overlay;
use crate::actions::{DisplayRequest, Resolver};
use crate::app::wake_images::WakeImages;
use crate::core::engine::{CheckSlot, ProgressSlot, SettlingFlag};
use crate::core::types::{Command, DisplayLevel, State};
use crate::error::{Result, VisorError};
use crate::sense::camera::CaptureStatus;
use crate::sense::idle::wake_input::{self, WakeCause};
use crate::ui::theme::Theme;
use crate::ui::window::{TuningWindow, WindowStatus, apply_edits, apply_settings, status_of};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_REMOVE,
    PeekMessageW, QS_ALLINPUT, TranslateMessage,
};

// Only its test runs: it checks, and can rewrite, the committed exe icon.
#[cfg(test)]
mod ico;
mod icon;

/// How often the pump loop wakes to drain events and check for a state change.
///
/// The plan said 100ms. This is the most expensive recurring cost in an
/// otherwise 1Hz application, and the project's stated premise is "lightweight,
/// low CPU", so it is 250ms instead — a quarter-second of tooltip latency is
/// imperceptible and it cuts the wakeup rate by 60%. Window messages do not
/// wait for it: `wait_for_messages` returns as soon as one arrives.
const POLL: std::time::Duration = std::time::Duration::from_millis(250);

/// How long the pump waits while the tuning window is open. Preview frames
/// arrive on a channel, not as window messages, so the wait has to be short
/// enough for them; input wakes the pump at once either way.
const POLL_WINDOW: std::time::Duration = std::time::Duration::from_millis(30);

/// Wait until a window message arrives or `timeout` passes, whichever is
/// first. Sleeping instead left every click and drag waiting for the end of
/// the sleep: up to 250 ms between moving the mouse and the handle moving.
pub(crate) fn wait_for_messages(timeout: std::time::Duration) {
    // SAFETY: no handles are passed; the call only blocks this thread.
    unsafe {
        MsgWaitForMultipleObjectsEx(
            None,
            timeout.as_millis() as u32,
            QS_ALLINPUT,
            MWMO_INPUTAVAILABLE,
        );
    }
}

/// How long a camera-check result stays in the tooltip before the normal state
/// text takes over again.
const VERDICT_HOLD: std::time::Duration = std::time::Duration::from_secs(12);

/// What draining the display-level channel revealed about the engine thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drain {
    /// Nothing left to apply; the engine is still alive.
    Idle,
    /// The engine dropped its `Sender` -- it returned or panicked.
    EngineGone,
}

/// Apply every level the engine has queued, and report whether it is still there.
///
/// The pump used to ignore a closed channel entirely, which was survivable
/// only for as long as the overlay was click-through. An engine thread that
/// panics leaves the pump running forever with a stale overlay on screen and
/// nothing left to ever change it -- now a fully opaque, hit-testing window,
/// so the mouse would be dead too. Draining first and reporting after means
/// the engine's parting `Full` is applied before we act on its absence.
pub fn drain_levels(
    levels: &Receiver<DisplayRequest>,
    mut apply: impl FnMut(DisplayRequest),
) -> Drain {
    loop {
        match levels.try_recv() {
            Ok(level) => apply(level),
            Err(std::sync::mpsc::TryRecvError::Empty) => return Drain::Idle,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => return Drain::EngineGone,
        }
    }
}

pub fn tooltip(s: State) -> String {
    let detail = match s {
        State::Active => "present",
        State::Watching => "watching",
        State::Dimmed => "dimmed",
        State::Away => "screen black",
        State::Deep => "monitor off",
        State::Paused => "paused",
        State::Degraded => "camera unavailable",
    };
    format!("VISOR — {detail}")
}

/// Spec §4.7 — `Degraded` shows a warning on the tray icon.
pub fn is_warning(s: State) -> bool {
    matches!(s, State::Degraded)
}

/// Whether a tray icon event asks for the tuning window: a left click, on
/// release so a press-and-drag off the icon does nothing. The right button
/// opens the menu (see `with_menu_on_left_click`).
pub fn opens_tuning_window(event: &TrayIconEvent) -> bool {
    matches!(
        event,
        TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        }
    )
}

fn tray_icon(warning: bool) -> std::result::Result<Icon, tray_icon::BadIcon> {
    Icon::from_rgba(icon::rgba(warning), icon::SIZE, icon::SIZE)
}

pub struct TrayStatus {
    pub presence: Arc<AtomicU8>,
    pub capture: CaptureStatus,
    pub progress: ProgressSlot,
    pub display_settling: SettlingFlag,
    pub display_asleep: Arc<std::sync::atomic::AtomicBool>,
    pub wake_images: Option<WakeImages>,
    pub log: crate::logging::LogControl,
    /// This VISOR's single-instance marker. A second launch signals it to
    /// ask for the tuning window.
    pub instance: Option<crate::app::instance::Instance>,
}

/// Owns the Win32 message pump. Blocks until the user quits.
///
/// Ruling F8: this thread also owns the `Resolver`, because overlay windows
/// must belong to the pumping thread and `DdcMonitor` is not `Send`. The engine
/// sends `DisplayLevel`s down `levels` and this loop applies them.
pub fn run(
    tx: Sender<Command>,
    status: TrayStatus,
    levels: Receiver<DisplayRequest>,
    resolver: &mut Resolver,
    check: CheckSlot,
    theme: Theme,
    preview: Receiver<crate::sense::preview::PreviewFrame>,
) -> Result<()> {
    let win = |e: tray_icon::BadIcon| VisorError::Windows(e.to_string());
    let normal = tray_icon(false).map_err(win)?;
    let warning = tray_icon(true).map_err(win)?;

    let menu = Menu::new();
    let pause = MenuItem::new("Pause", true, None);
    let resume = MenuItem::new("Resume", true, None);
    let reload = MenuItem::new("Reload config", true, None);
    let check_cam = MenuItem::new("Check camera", true, None);
    let test_chime = MenuItem::new("Test chime", true, None);
    let tuning = MenuItem::new("Tuning window…", true, None);
    let autostart_value = crate::app::autostart::RunValue::user();
    let autostart = CheckMenuItem::new(
        "Start with Windows",
        true,
        autostart_value.read().is_some(),
        None,
    );
    let quit = MenuItem::new("Quit", true, None);
    menu.append_items(&[
        &tuning,
        &pause,
        &resume,
        &check_cam,
        &test_chime,
        &reload,
        &autostart,
        &quit,
    ])
    .map_err(|e| VisorError::Windows(e.to_string()))?;

    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_icon(normal.clone())
        .with_tooltip(tooltip(State::Active))
        // Left click opens the tuning window, so the menu is on the right button.
        .with_menu_on_left_click(false)
        .build()
        .map_err(|e| VisorError::Windows(e.to_string()))?;

    tracing::info!("tray icon created; VISOR is running");

    let menu_rx = MenuEvent::receiver();
    let mut shown = State::Active;
    let mut verdict_until: Option<std::time::Instant> = None;
    let mut shown_verdict = false;

    // Ruling F12: dedicated message-only window so WM_DISPLAYCHANGE and
    // WM_POWERBROADCAST are always caught, independent of whether/how many
    // overlay windows currently exist (they are destroyed and recreated on
    // every `Resolver::rescan`). Held alive for the whole pump loop; dropping
    // it at the end of this function destroys it.
    let _broadcast_window = overlay::create_broadcast_window();

    // Ruling F7 again: a top-level window belongs to the thread that pumps,
    // and this is that thread. Held for the whole loop -- closing the window
    // only hides it, so re-opening is instant and the D2D device survives.
    let tuning_window = TuningWindow::create(theme);
    if tuning_window.is_none() {
        tracing::warn!("tuning window unavailable; VISOR continues without it");
    }
    // The thresholds the window draws come from the same config the engine
    // reads, so the line on screen is the line being enforced. Re-read on
    // reload alongside the theme.
    let mut cfg = crate::config::Config::load_or_default(&crate::config::Config::default_path());
    status.log.set_level(&cfg.log.level);

    let show_tuning = || {
        if let Some(w) = tuning_window.as_ref() {
            // Asked fresh on each opening: a camera or speaker may have been
            // plugged in since.
            w.set_choices(crate::ui::choices::gather());
            w.show();
            tracing::info!(visible = w.is_visible(), "tuning window requested");
        }
    };

    loop {
        // Pump Win32 messages — tray-icon delivers its events through them.
        let mut msg = MSG::default();
        // SAFETY: a standard message pump. `msg` is a valid, owned MSG, and
        // PeekMessageW only writes into it.
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            // SAFETY: `msg` was just filled by a successful PeekMessageW.
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        while let Ok(event) = TrayIconEvent::receiver().try_recv() {
            if opens_tuning_window(&event) {
                show_tuning();
            }
        }

        if status.instance.as_ref().is_some_and(|i| i.show_requested()) {
            tracing::info!("VISOR was started again; showing the tuning window");
            show_tuning();
        }

        while let Ok(ev) = menu_rx.try_recv() {
            let cmd = if ev.id == *pause.id() {
                Some(Command::Pause)
            } else if ev.id == *resume.id() {
                Some(Command::Resume)
            } else if ev.id == *reload.id() {
                Some(Command::Reload)
            } else if ev.id == *tuning.id() {
                // Handled entirely on this thread: the window is ours, and the
                // engine has no idea it exists.
                show_tuning();
                None
            } else if ev.id == *autostart.id() {
                // The menu has already flipped its tick; make the registry
                // match, then show what the registry actually holds.
                set_autostart(&autostart_value, autostart.is_checked());
                autostart.set_checked(autostart_value.read().is_some());
                None
            } else if ev.id == *check_cam.id() {
                Some(Command::CheckCamera)
            } else if ev.id == *test_chime.id() {
                Some(Command::TestChime)
            } else if ev.id == *quit.id() {
                Some(Command::Quit)
            } else {
                None
            };
            if let Some(c) = cmd {
                if c == Command::Reload {
                    // Re-read the theme too: it lives in the same file, and a
                    // reload that ignored it would make the setting look broken.
                    cfg = crate::config::Config::load_or_default(
                        &crate::config::Config::default_path(),
                    );
                    status.log.set_level(&cfg.log.level);
                    if let Some(w) = tuning_window.as_ref() {
                        w.set_theme(Theme::parse(&cfg.ui.theme));
                    }
                    // Ruling F8: the `Resolver` lives on this thread, not the
                    // engine's, so a reload has to be actioned here too —
                    // `Engine::reload` cannot reach it.
                    resolver.reconfigure(&cfg.display);
                }
                // A send failure means the engine thread is already gone;
                // quitting is then the only sensible response.
                if tx.send(c).is_err() || c == Command::Quit {
                    return Ok(());
                }
            }
        }

        // Spec §8: "Monitor hot-unplug: re-enumerate and re-probe on
        // WM_DISPLAYCHANGE" / "System resume: re-probe DDC; assume Active".
        // Both are handled the same way: rescan the Resolver right here (main
        // thread), then forward the same `Command::Reload` the tray menu
        // uses so the engine resets its machine and re-reads config too.
        if overlay::take_display_changed() {
            if resolver.in_power_change(std::time::Instant::now()) {
                // Almost certainly VISOR's own power-off or wake. Treating it
                // as a new monitor reset the engine and forgot the panel was
                // off, which is how the test monitor was left dark.
                tracing::info!("WM_DISPLAYCHANGE during a VISOR power change; rescan deferred");
                resolver.defer_rescan();
            } else {
                tracing::info!("WM_DISPLAYCHANGE observed; rescanning display targets");
                resolver.rescan();
                if tx.send(Command::Reload).is_err() {
                    return Ok(());
                }
            }
        }
        if overlay::take_resumed() {
            tracing::info!("system resume observed; rescanning display targets");
            resolver.rescan();
            if tx.send(Command::Reload).is_err() {
                return Ok(());
            }
        }

        // Apply whatever the engine asked for since the last iteration.
        // DDC VCP calls block for tens to hundreds of ms, so this is the one
        // place the pump can stall; at a 250ms poll the only visible cost is
        // tooltip latency.
        let drain = drain_levels(&levels, |request| match request {
            DisplayRequest::Level(level) => {
                match level {
                    DisplayLevel::Black | DisplayLevel::Off => wake_input::sleep(),
                    DisplayLevel::Full => wake_input::cancel_blank(),
                    DisplayLevel::Dim(_) => {}
                }
                resolver.apply(level);
            }
            DisplayRequest::InputWake => {
                wake_input::wake(WakeCause::Input);
                resolver.apply(DisplayLevel::Full);
            }
            DisplayRequest::CameraWake(frame) => {
                wake_input::wake(WakeCause::Camera);
                resolver.camera_wake();
                if crate::logging::high(&cfg.log.level)
                    && let (Some(images), Some(frame)) = (&status.wake_images, frame)
                {
                    images.record(frame);
                }
            }
        });
        if drain == Drain::EngineGone {
            tracing::error!("engine thread is gone; restoring the display and exiting");
            return Ok(());
        }
        let now = std::time::Instant::now();
        wake_input::flush(now);
        resolver.tick(now);
        status
            .display_settling
            .store(resolver.in_power_change(now), Ordering::Relaxed);
        status
            .display_asleep
            .store(resolver.display_asleep(), Ordering::Release);

        // Newest preview frame wins: at 10 fps several can queue while a DDC
        // write blocks the pump, and drawing the stale ones would just add
        // latency to a picture of the user moving.
        let mut newest = None;
        while let Ok(f) = preview.try_recv() {
            newest = Some(f);
        }
        if let (Some(f), Some(w)) = (newest, tuning_window.as_ref()) {
            w.set_frame(f);
        }

        // The window cannot reach the engine itself, so it leaves a note and
        // this loop posts it. Going through the command channel is what keeps
        // the button label, the engine and the camera LED in agreement.
        if let Some(w) = tuning_window.as_ref()
            && let Some(on) = w.take_preview_request()
        {
            if tx.send(Command::SetPreview(on)).is_err() {
                return Ok(());
            }
            w.set_preview_state(on);
        }

        // The window's Pause button, posted the same way as the menu's.
        if let Some(w) = tuning_window.as_ref()
            && let Some(pause) = w.take_pause_request()
        {
            let cmd = if pause {
                Command::Pause
            } else {
                Command::Resume
            };
            if tx.send(cmd).is_err() {
                return Ok(());
            }
        }

        // The rail's progress bar moves every pass while it is running, so it
        // goes in separately from the status below, which repaints only on
        // change.
        if let Some(w) = tuning_window.as_ref()
            && w.is_visible()
        {
            let progress = status.progress.lock().ok().and_then(|p| *p);
            w.set_progress(progress);
        }

        // Push the rest of VISOR at the window. `set_status` no-ops unless
        // something actually changed, so this does not repaint every 250ms.
        if let Some(w) = tuning_window.as_ref()
            && w.is_visible()
        {
            let (monitor, ddc, confirmed) = resolver
                .primary()
                .unwrap_or_else(|| (String::new(), false, false));
            w.set_status(WindowStatus {
                state: State::from_u8(status.presence.load(Ordering::Relaxed)),
                capture: status.capture.get(),
                monitor,
                ddc,
                brightness_confirmed: confirmed,
                ..status_of(&cfg)
            });
            w.set_config(&cfg);
        }

        // Drag released, or a setting changed: write it back and tell the
        // engine to re-read. Only what changed is written, so values the
        // window never touched keep exactly what the file said.
        //
        // Not behind `is_visible` (visor-v1, 856eddb): a release followed by a
        // close in the same pump turn would otherwise throw the change away.
        if let Some(w) = tuning_window.as_ref() {
            let mut next = None;
            if let Some(e) = w.take_edits() {
                let mut c = cfg.clone();
                apply_edits(&mut c, &e);
                next = Some(c);
            }
            if let Some(draft) = w.take_settings() {
                let mut c = next.take().unwrap_or_else(|| cfg.clone());
                apply_settings(&mut c, &draft);
                next = Some(c);
            }
            for edit in w.take_timing_edits() {
                edit.apply(next.get_or_insert_with(|| cfg.clone()));
            }
            if let Some(c) = next {
                match c.save(&crate::config::Config::default_path()) {
                    Ok(()) => {
                        // `strategy` and `targets` belong to the Resolver,
                        // which lives on this thread (ruling F8); a plain
                        // engine reload cannot reach it.
                        let display_changed = c.display.strategy != cfg.display.strategy
                            || c.display.targets != cfg.display.targets;
                        if c.log.level != cfg.log.level {
                            status.log.set_level(&c.log.level);
                        }
                        cfg = c;
                        w.set_save_error(None);
                        w.set_theme(Theme::parse(&cfg.ui.theme));
                        w.set_config(&cfg);
                        if display_changed {
                            resolver.reconfigure(&cfg.display);
                        }
                        if tx.send(Command::Reload).is_err() {
                            return Ok(());
                        }
                    }
                    // Nothing was written; the window says why, and the
                    // config VISOR runs on is unchanged.
                    Err(err) => {
                        tracing::error!(error = %err, "could not save the window's changes");
                        w.set_save_error(Some(err.to_string()));
                        w.revert_edits(status_of(&cfg).edits());
                    }
                }
            }
        }

        let poll = if tuning_window.as_ref().is_some_and(|w| w.is_visible()) {
            POLL_WINDOW
        } else {
            POLL
        };

        // A camera-check result outranks the state tooltip for a few seconds:
        // the user just asked the question, so they should get the answer even
        // if the state changes underneath them.
        if let Ok(mut slot) = check.lock()
            && let Some(msg) = slot.take()
        {
            let _ = tray.set_tooltip(Some(&msg));
            verdict_until = Some(std::time::Instant::now() + VERDICT_HOLD);
            shown_verdict = true;
        }
        if let Some(until) = verdict_until {
            if std::time::Instant::now() < until {
                wait_for_messages(poll);
                continue;
            }
            verdict_until = None;
        }

        let current = State::from_u8(status.presence.load(Ordering::Relaxed));
        if current != shown || shown_verdict {
            shown_verdict = false;
            shown = current;
            let _ = tray.set_tooltip(Some(tooltip(current)));
            let icon = if is_warning(current) {
                warning.clone()
            } else {
                normal.clone()
            };
            let _ = tray.set_icon(Some(icon));
        }

        wait_for_messages(poll);
    }
}

/// Turn start-with-Windows on or off for the running exe, and log it.
fn set_autostart(run: &crate::app::autostart::RunValue, on: bool) {
    let result = std::env::current_exe()
        .map_err(|e| e.to_string())
        .and_then(|exe| run.set(on, &exe).map_err(|e| e.to_string()));
    match result {
        Ok(()) => tracing::info!(on, "start with Windows"),
        Err(error) => tracing::warn!(on, %error, "start with Windows: could not change it"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::types::{DisplayLevel, State};

    #[test]
    fn draining_levels_reports_a_dead_engine_without_losing_its_last_restore() {
        // The engine's shutdown sends Full and *then* drops its Sender, so a
        // drain that bailed out the moment it saw Disconnected would throw
        // away the one message that puts the screen back -- turning the
        // engine's death into exactly the dark screen it tried to prevent.
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(DisplayRequest::Level(DisplayLevel::Black)).unwrap();
        let mut seen = Vec::new();
        assert_eq!(drain_levels(&rx, |l| seen.push(l)), Drain::Idle);
        assert_eq!(seen, vec![DisplayRequest::Level(DisplayLevel::Black)]);

        seen.clear();
        tx.send(DisplayRequest::Level(DisplayLevel::Full)).unwrap();
        drop(tx);
        assert_eq!(drain_levels(&rx, |l| seen.push(l)), Drain::EngineGone);
        assert_eq!(
            seen,
            vec![DisplayRequest::Level(DisplayLevel::Full)],
            "the engine's parting restore must be applied before we act on its death"
        );
    }

    #[test]
    fn every_state_has_a_distinct_tooltip() {
        let all = [
            State::Active,
            State::Watching,
            State::Dimmed,
            State::Away,
            State::Deep,
            State::Paused,
            State::Degraded,
        ];
        let labels: Vec<_> = all.iter().map(|s| tooltip(*s)).collect();
        for l in &labels {
            assert!(l.starts_with("VISOR"), "tooltip should be branded: {l}");
        }
        let mut sorted = labels.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), all.len(), "tooltips must be distinct");
    }

    #[test]
    fn only_a_left_click_release_opens_the_tuning_window() {
        let id = tray_icon::TrayIconId::new("visor");
        let position = tray_icon::dpi::PhysicalPosition::new(0.0, 0.0);
        let rect = tray_icon::Rect::default();
        let click = |button, button_state| TrayIconEvent::Click {
            id: id.clone(),
            position,
            rect,
            button,
            button_state,
        };
        assert!(opens_tuning_window(&click(
            MouseButton::Left,
            MouseButtonState::Up
        )));
        assert!(!opens_tuning_window(&click(
            MouseButton::Left,
            MouseButtonState::Down
        )));
        assert!(!opens_tuning_window(&click(
            MouseButton::Right,
            MouseButtonState::Up
        )));
    }

    #[test]
    fn degraded_is_flagged_as_a_warning() {
        assert!(is_warning(State::Degraded));
        assert!(!is_warning(State::Active));
    }
}
