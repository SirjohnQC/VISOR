// No console window. VISOR is a background application with a tray icon; a
// flashing terminal on launch is noise, and it is what you get by default
// because Cargo builds a console subsystem binary.
//
// The cost is that stdout and stderr go nowhere. Everything after logging is
// initialised writes to the log file, so that is fine -- but the one failure
// that happens BEFORE the logger exists would become completely silent, which
// is why `fatal` below exists.
#![windows_subsystem = "windows"]

use std::sync::Arc;
use std::sync::atomic::AtomicU8;
use std::sync::mpsc;
use std::thread;

use visor::actions::{ChannelDisplay, Resolver};
use visor::config::Config;
use visor::core::engine::Engine;
use visor::sense::camera::{CaptureStatus, WinRtCamera};
use visor::sense::idle::Win32Idle;

/// Report a startup failure that happens before there is anywhere to log it.
///
/// Deliberately the only message box in VISOR. The program is meant to be
/// ambient and silent; interrupting the user is reserved for "it did not
/// start at all", which they would otherwise discover by noticing an absence.
fn fatal(message: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
    use windows::core::PCWSTR;
    let text: Vec<u16> = message.encode_utf16().chain(std::iter::once(0)).collect();
    let title: Vec<u16> = "VISOR".encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: both buffers are null-terminated and outlive the call, which
    // only reads them.
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

fn main() {
    let path = Config::default_path();
    Config::write_defaults_if_missing(&path);

    // Load once with defaults so we know what level to log at, then re-read
    // through the logger so parse failures are actually recorded.
    let bootstrap = Config::load_or_default(&path);
    let (_guard, log) = match visor::logging::init(&bootstrap.log.level) {
        Ok(g) => g,
        Err(e) => {
            // The only path in the program with nowhere to log to, because
            // this IS the logger failing. Without a console to print to, a
            // message box is the only way this does not vanish -- and it
            // vanishing would mean VISOR silently not starting, with no icon,
            // no log, and no clue why.
            fatal(&format!(
                "VISOR could not start.\n\nLogging could not be initialised: {e}\n\n\
                 Check that {} is writable.",
                visor::app::paths::data_dir().display()
            ));
            return;
        }
    };

    // One VISOR per session. A second launch (often a double-click while
    // autostart already started one) asks the first to show its window.
    let instance = match visor::app::instance::claim() {
        visor::app::instance::Claim::First(i) => Some(i),
        visor::app::instance::Claim::AlreadyRunning => {
            tracing::info!("VISOR is already running; asked it to show its window");
            return;
        }
        visor::app::instance::Claim::Unknown => {
            tracing::warn!("could not check for another VISOR; starting anyway");
            None
        }
    };

    let cfg = Config::load_or_default(&path);
    let autostart = visor::app::launched_by_autostart(std::env::args());
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        autostart,
        data = %visor::app::paths::data_dir().display(),
        ?cfg,
        "VISOR starting"
    );
    if let Ok(exe) = std::env::current_exe() {
        visor::app::autostart::RunValue::user().follow_moved_exe(&exe);
    }

    // Read before `cfg` is moved onto the engine thread.
    let theme = visor::ui::theme::Theme::parse(&cfg.ui.theme);

    // Real idle source; camera and display are real too as of task 12.
    let idle: Arc<dyn visor::sense::idle::IdleSource + Sync> = Arc::new(Win32Idle::new());

    // Ruling F8: the real display stack lives on THIS thread. Overlay windows
    // must belong to the thread that pumps messages, and PHYSICAL_MONITOR is
    // not Send, so `Resolver` cannot cross a thread boundary at all -- the type
    // system enforces that for us. The engine gets a channel instead.
    let mut resolver = Resolver::new(&cfg.display);
    let (level_tx, level_rx) = mpsc::channel();

    // Preview frames flow engine -> pump, the mirror of how display levels
    // flow pump <- engine. Only plain data crosses; the !Send camera and the
    // !Send window each stay on their own thread.
    let (preview_tx, preview_rx) = mpsc::channel();

    let (tx, rx) = mpsc::channel();
    let frame_events = Arc::new(tx.clone());
    let frame_tx = Arc::downgrade(&frame_events);
    let status = Arc::new(AtomicU8::new(0));
    let capture_status = CaptureStatus::default();
    // Only the engine owns the camera, so only it can answer "can you see me?".
    // It publishes the verdict here for the tray to display.
    let check: visor::core::engine::CheckSlot = Arc::new(std::sync::Mutex::new(None));

    // Ruling F10: `MediaCapture` (and so `WinRtCamera`) is not `Send` --
    // verified in task 12, the same shape of problem as `PHYSICAL_MONITOR` in
    // task 10. `Engine` owns a `Box<dyn Camera>`, so it cannot be built here
    // and moved into the spawned thread as a value. Instead only the
    // Send+Sync ingredients (the config, the idle source, and the display
    // channel's `Sender`) cross the boundary, and the camera and the `Engine`
    // itself are both constructed on the thread that will actually use them.
    let progress: visor::core::engine::ProgressSlot = Arc::new(std::sync::Mutex::new(None));
    let settling: visor::core::engine::SettlingFlag = Arc::default();
    let display_asleep: Arc<std::sync::atomic::AtomicBool> = Arc::default();
    let wake_images = match visor::app::wake_images::WakeImages::spawn(visor::app::paths::data_dir())
    {
        Ok(images) => Some(images),
        Err(error) => {
            tracing::warn!(%error, "wake image storage could not start");
            None
        }
    };
    let camera_device = cfg.camera.device.clone();
    let handle = thread::spawn({
        let status = Arc::clone(&status);
        let progress = Arc::clone(&progress);
        let settling = Arc::clone(&settling);
        let display_asleep = Arc::clone(&display_asleep);
        let check_engine = Arc::clone(&check);
        let capture_status = capture_status.clone();
        move || {
            let camera =
                Box::new(WinRtCamera::new(&camera_device).with_capture_status(capture_status));
            let display = Box::new(ChannelDisplay { tx: level_tx });
            // The chime gets a thread of its own: connecting a Bluetooth
            // speaker can take seconds, and the tick loop must not wait.
            let chime = Box::new(visor::actions::chime::ChimePlayer::spawn());
            let mut engine = Engine::new(cfg, idle, camera, display)
                .with_frame_events(frame_tx)
                .with_preview(preview_tx)
                .with_progress(progress)
                .with_display_settling(settling)
                .with_chime(chime);
            match visor::actions::speaker_standby::SpeakerStandby::spawn(display_asleep) {
                Ok(standby) => engine = engine.with_speaker_standby(standby),
                Err(error) => tracing::warn!(%error, "speaker standby worker could not start"),
            }
            engine.run(rx, status, check_engine)
        }
    });

    // The message pump must own the main thread; the engine ticks on the
    // spawned one.
    // Wrapped so that ruling F9's restore below runs even if the pump panics.
    // Without this a panic on this thread unwinds straight past the restore:
    // `Resolver`'s `Drop` destroys the DDC handles without powering the panel
    // back on, and a panel switched off with SetVCPFeature(0xD6, 4) stays off
    // after the process is gone. `AssertUnwindSafe` is honest here -- the only
    // thing that could be observed in a torn state is `resolver`, and the very
    // next thing we do is force it to a known one.
    let pump = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if let Err(e) = visor::ui::tray::run(
            tx,
            visor::ui::tray::TrayStatus {
                presence: status,
                capture: capture_status,
                progress,
                display_settling: settling,
                display_asleep,
                wake_images,
                log,
                instance,
            },
            level_rx,
            &mut resolver,
            check,
            theme,
            preview_rx,
        ) {
            tracing::error!(error = %e, "tray failed");
        }
    }));
    if pump.is_err() {
        tracing::error!("the message pump panicked; restoring the display before exit");
    }

    // Join so the engine stops ticking before we restore. `tray::run` has
    // dropped its Sender by now, so the engine sees either the Quit it was sent
    // or a Disconnected; both end the loop.
    drop(frame_events);
    if handle.join().is_err() {
        tracing::error!("engine thread panicked");
    }

    // Ruling F9. The engine's own shutdown sends Full down the level channel,
    // but nobody is left to drain it -- tray::run has returned and this thread
    // is what would have applied it. For the overlay that would be survivable,
    // since process exit destroys the windows. For DDC it is not: a panel
    // powered off with SetVCPFeature(0xD6, 4) STAYS OFF after we exit, leaving
    // the user in the dark with no VISOR running to fix it.
    //
    // So restore here, unconditionally, on the thread that owns the hardware --
    // even if the tray errored or the engine panicked. This is the last line of
    // defence for the one property the whole program exists to guarantee.
    resolver.shutdown();
    tracing::info!("VISOR stopped");
}
