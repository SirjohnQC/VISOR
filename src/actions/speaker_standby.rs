mod audio;
mod muso;

use self::audio::OutputWatch;
use self::muso::{MuSo, Playback};
use crate::config::SpeakerStandbyConfig;
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

const SAMPLE_INTERVAL: Duration = Duration::from_millis(25);
const RETRY: Duration = Duration::from_secs(5);

type Request = (u64, Option<SpeakerStandbyConfig>);

pub struct SpeakerStandby {
    tx: Sender<Request>,
    revision: Arc<AtomicU64>,
    armed: Option<SpeakerStandbyConfig>,
}

impl SpeakerStandby {
    pub fn spawn(display_asleep: Arc<AtomicBool>) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let revision = Arc::new(AtomicU64::new(0));
        let worker_revision = Arc::clone(&revision);
        std::thread::Builder::new()
            .name("speaker standby".into())
            .spawn(move || worker(rx, &worker_revision, &display_asleep))?;
        Ok(Self {
            tx,
            revision,
            armed: None,
        })
    }

    pub(crate) fn update(&mut self, config: Option<&SpeakerStandbyConfig>) {
        let config = config.filter(|cfg| cfg.effective().is_some());
        if self.armed.as_ref() != config {
            self.armed = config.cloned();
            let revision = self.revision.fetch_add(1, Ordering::AcqRel) + 1;
            if self.tx.send((revision, self.armed.clone())).is_err() {
                tracing::warn!("speaker standby worker stopped");
            }
        }
    }
}

impl Drop for SpeakerStandby {
    fn drop(&mut self) {
        self.revision.fetch_add(1, Ordering::AcqRel);
    }
}

fn worker(rx: Receiver<Request>, revision: &AtomicU64, display_asleep: &AtomicBool) {
    // The worker's COM objects are dropped before this thread uninitializes COM.
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if let Err(error) = com.ok() {
        tracing::warn!(%error, "speaker standby could not start Windows audio monitoring");
        return;
    }
    watch_requests(rx, revision, display_asleep);
    unsafe { CoUninitialize() };
}

fn watch_requests(rx: Receiver<Request>, revision: &AtomicU64, display_asleep: &AtomicBool) {
    let Ok(mut request) = rx.recv() else { return };
    let mut watch = None;
    // The speaker VISOR put in standby, so it can be woken with the display.
    let mut slept = None;
    loop {
        let allowed = || {
            display_asleep.load(Ordering::Acquire) && revision.load(Ordering::Acquire) == request.0
        };
        if let Some(cfg) = request.1.as_ref()
            && let Some(ip) = cfg.effective()
            && allowed()
        {
            let watch = watch.get_or_insert_with(Watch::new);
            watch.tick(cfg, ip, allowed);
            if watch.slept {
                slept = Some(ip);
            }
        } else {
            watch = None;
            if (request.1.is_none() || !display_asleep.load(Ordering::Acquire))
                && let Some(ip) = slept.take()
            {
                wake(ip);
            }
        }

        let wait = if watch.as_ref().is_some_and(|watch| !watch.done) {
            SAMPLE_INTERVAL
        } else {
            Duration::from_millis(100)
        };
        let next = if request.1.is_some() {
            rx.recv_timeout(wait)
        } else {
            rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
        };
        match next {
            Ok(next) => {
                request = next;
                watch = None;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn wake(ip: Ipv4Addr) {
    for attempt in 1..=2 {
        match MuSo::wake(ip) {
            Ok(()) => {
                tracing::info!("Mu-so woken with the display");
                return;
            }
            Err(error) => tracing::warn!(%error, attempt, "Mu-so wake failed"),
        }
    }
}

/// Why the speaker is not yet counted as quiet, or None when it is.
fn hold_reason(
    output_found: bool,
    windows_quiet: bool,
    playback: Playback,
    pc_connected: bool,
) -> Option<&'static str> {
    match playback {
        _ if !output_found => Some("Windows output not found; check windows_output"),
        _ if !windows_quiet => Some("Windows is playing to the speaker"),
        Playback::Quiet => None,
        // The Mu-so cannot report play state on Bluetooth with older
        // firmware. Silence from Windows only proves it is quiet when this
        // PC is the connected sender; a phone could be playing otherwise.
        Playback::Bluetooth if pc_connected => None,
        Playback::Bluetooth => Some("Bluetooth sender is not this PC"),
        Playback::Active => Some("speaker is playing, or on an input that cannot report it"),
        Playback::Unknown | Playback::Standby => Some("waiting for the speaker's status"),
    }
}

struct Watch {
    speaker: Option<MuSo>,
    output: Option<OutputWatch>,
    quiet: QuietPeriod,
    retry_at: Instant,
    sent_at: Option<Instant>,
    /// The last hold reason logged; None until the first check.
    held: Option<Option<&'static str>>,
    slept: bool,
    done: bool,
}

impl Watch {
    fn new() -> Self {
        Self {
            speaker: None,
            output: None,
            quiet: QuietPeriod::default(),
            retry_at: Instant::now(),
            sent_at: None,
            held: None,
            slept: false,
            done: false,
        }
    }

    fn tick(&mut self, cfg: &SpeakerStandbyConfig, ip: Ipv4Addr, allowed: impl FnOnce() -> bool) {
        let now = Instant::now();
        if self.done || now < self.retry_at {
            return;
        }
        if let Err(error) = self.check(cfg, ip, allowed) {
            tracing::warn!(%error, "speaker standby check failed");
            self.speaker = None;
            self.output = None;
            self.quiet = QuietPeriod::default();
            self.sent_at = None;
            self.retry_at = Instant::now() + RETRY;
        }
    }

    fn check(
        &mut self,
        cfg: &SpeakerStandbyConfig,
        ip: Ipv4Addr,
        allowed: impl FnOnce() -> bool,
    ) -> std::io::Result<()> {
        let output = match &mut self.output {
            Some(output) => output,
            slot => slot.insert(OutputWatch::new(&cfg.windows_output)?),
        };
        let speaker = match &mut self.speaker {
            Some(speaker) => speaker,
            slot => slot.insert(MuSo::connect(ip)?),
        };
        let now = Instant::now();
        let playback = speaker.playback(now)?;
        if playback == Playback::Standby {
            if self.sent_at.is_some() {
                tracing::info!("Mu-so confirmed standby");
            }
            self.done = true;
            self.speaker = None;
            self.output = None;
            return Ok(());
        }
        if let Some(sent) = self.sent_at {
            if now.saturating_duration_since(sent) >= RETRY {
                return Err(std::io::Error::other("Mu-so did not confirm standby"));
            }
            return Ok(());
        }
        let windows_quiet = output.quiet(now)?;
        let held = hold_reason(output.found(), windows_quiet, playback, output.connected());
        if self.held != Some(held) {
            self.held = Some(held);
            match held {
                Some(reason) => tracing::info!(reason, "Mu-so standby held"),
                None => {
                    tracing::info!(period = ?cfg.quiet_period, "Mu-so quiet; standby after the quiet period")
                }
            }
        }
        let quiet = held.is_none();
        if self.quiet.ready(now, quiet, cfg.quiet_period) && allowed() {
            speaker.standby()?;
            self.sent_at = Some(now);
            // Set on sending, not on confirmation: the display can wake in
            // between, and a wake sent to an awake speaker does no harm.
            self.slept = true;
        }
        Ok(())
    }
}

#[derive(Default)]
struct QuietPeriod {
    since: Option<Instant>,
    observed_at: Option<Instant>,
}

impl QuietPeriod {
    fn ready(&mut self, now: Instant, quiet: bool, period: Duration) -> bool {
        if self
            .observed_at
            .replace(now)
            .is_some_and(|at| now.saturating_duration_since(at) >= Duration::from_secs(1))
            || !quiet
        {
            self.since = None;
        }
        quiet && now.saturating_duration_since(*self.since.get_or_insert(now)) >= period
    }
}
