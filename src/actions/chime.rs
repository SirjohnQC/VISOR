//! The greeting chime: two soft notes played when VISOR sees you come back to
//! a monitor it had powered off.
//!
//! Three parts, kept apart so the pure ones are tested without a speaker:
//!
//! - `jingle` synthesises the sound. No audio files ship with VISOR; two
//!   decaying bell-like tones are a few lines of arithmetic.
//! - `pick_speaker` decides which Windows output device the configured name
//!   means.
//! - `ChimePlayer` does the Windows work on a thread of its own: find the
//!   endpoint, ask a disconnected Bluetooth speaker to reconnect, wait for it,
//!   and play through WASAPI. Connecting can take seconds, and none of that
//!   may stall the engine's tick loop or the screen coming back on.

use crate::config::ChimeConfig;
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::time::{Duration, Instant};

/// Sample rate the jingle is synthesised at. Windows converts to whatever the
/// device runs at (`AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM`).
pub const SAMPLE_RATE: u32 = 48_000;

/// Silence before the first note. Bluetooth speakers (and some USB DACs)
/// swallow the start of a stream while they wake their amplifier; without
/// this the first note is clipped or lost.
const LEAD_IN: f32 = 0.30;

/// Rising perfect fourth, G4 then C5: the interval of a doorbell's "ding",
/// turned upward so it reads as a greeting rather than an alert. An octave
/// lower than a bell would ring, and with short decays, because a resonant
/// speaker (the owner's Naim Mu-so) made E5/A5 at 0.22/0.42 s hang.
const NOTES: [(f32, f32, f32); 2] = [
    // (frequency Hz, start s, decay time constant s)
    (392.00, 0.0, 0.12),
    (523.25, 0.14, 0.18),
];

/// How long each note lasts. The last `FADE` of it is a raised-cosine fade
/// to exactly zero, so a note ends smoothly instead of being cut.
const NOTE_LEN: f32 = 0.55;
const FADE: f32 = 0.25;

/// Loudest sample, as a share of full scale. A little below 1.0 so the
/// greeting is soft before `ChimeConfig::volume` even applies.
const PEAK: f32 = 0.7;

/// Silence after the last note. WASAPI reports a stream drained once Windows
/// has handed the samples on, but a Bluetooth link and the speaker's own
/// buffer hold a few hundred milliseconds more. Stopping right after the
/// notes cut their tail off on the Mu-so; with this, what is cut is silence.
const TAIL_SILENCE: f32 = 1.5;

/// Synthesise the jingle as mono samples in -1.0..=1.0, lead-in and trailing
/// silence included.
///
/// Each note is a sine with a little second harmonic, which is what makes it
/// sound like a soft marimba rather than a test tone, with a 6 ms attack so
/// it starts without a click.
pub fn jingle(rate: u32) -> Vec<f32> {
    let rate_f = rate as f32;
    let notes_end = NOTES.iter().map(|n| n.1).fold(0.0, f32::max) + NOTE_LEN;
    let lead = (LEAD_IN * rate_f) as usize;
    let body = (notes_end * rate_f).ceil() as usize;
    let mut out = vec![0.0f32; lead + body + (TAIL_SILENCE * rate_f) as usize];

    for &(freq, start, tau) in &NOTES {
        let first = (start * rate_f) as usize;
        let len = (NOTE_LEN * rate_f) as usize;
        for i in 0..len {
            let t = i as f32 / rate_f;
            let attack = (t / 0.006).min(1.0);
            let left = (NOTE_LEN - t) / FADE;
            let fade = if left < 1.0 {
                0.5 - 0.5 * (std::f32::consts::PI * left).cos()
            } else {
                1.0
            };
            let env = attack * fade * (-t / tau).exp();
            let phase = std::f32::consts::TAU * freq * t;
            let tone = phase.sin() + 0.15 * (2.0 * phase).sin();
            out[lead + first + i] += env * tone;
        }
    }

    let peak = out.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    if peak > 0.0 {
        for s in &mut out {
            *s *= PEAK / peak;
        }
    }
    out
}

/// Which of `names` the configured `wanted` speaker means.
///
/// Case-insensitive. An exact name wins over a partial one. Among partial
/// matches, a Bluetooth "Hands-Free" endpoint loses to the normal one: a
/// speaker with a microphone exposes both, and the hands-free profile is
/// mono telephone quality -- and opening it can pull the speaker out of its
/// music mode.
pub fn pick_speaker(names: &[String], wanted: &str) -> Option<usize> {
    let wanted = wanted.trim().to_lowercase();
    if wanted.is_empty() {
        return None;
    }
    let lower: Vec<String> = names.iter().map(|n| n.to_lowercase()).collect();
    if let Some(i) = lower.iter().position(|n| *n == wanted) {
        return Some(i);
    }
    let partial = |n: &String| n.contains(&wanted);
    let hands_free = |n: &String| n.contains("hands-free") || n.contains("hands free");
    lower
        .iter()
        .position(|n| partial(n) && !hands_free(n))
        .or_else(|| lower.iter().position(partial))
}

/// Something that can play the greeting. A trait so the engine is tested
/// without a sound card.
pub trait Chime {
    fn play(&mut self, cfg: &ChimeConfig);
}

/// The default when no player is attached: does nothing.
pub struct NoChime;

impl Chime for NoChime {
    fn play(&mut self, _cfg: &ChimeConfig) {}
}

/// Plays through Windows on a dedicated thread.
///
/// The queue holds one request. A greeting asked for while one is already
/// connecting or playing is dropped, not queued: two jingles back to back is
/// worse than one.
pub struct ChimePlayer {
    tx: SyncSender<ChimeConfig>,
}

impl ChimePlayer {
    pub fn spawn() -> Self {
        let (tx, rx) = sync_channel::<ChimeConfig>(1);
        let spawned = std::thread::Builder::new()
            .name("chime".into())
            .spawn(move || {
                // SAFETY: initialises COM for this thread only, which owns
                // every COM object created below and never hands one out.
                let com = unsafe {
                    windows::Win32::System::Com::CoInitializeEx(
                        None,
                        windows::Win32::System::Com::COINIT_MULTITHREADED,
                    )
                };
                if com.is_err() {
                    tracing::warn!(hr = ?com, "chime: COM unavailable; no greetings this run");
                    return;
                }
                for cfg in rx {
                    if let Err(e) = win::play(&cfg) {
                        tracing::warn!(error = %e, speaker = %cfg.speaker, "chime failed");
                    }
                }
            });
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "chime thread could not start");
        }
        Self { tx }
    }
}

impl Chime for ChimePlayer {
    fn play(&mut self, cfg: &ChimeConfig) {
        match self.tx.try_send(cfg.clone()) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                tracing::debug!("chime already in progress; not queueing another")
            }
            Err(TrySendError::Disconnected(_)) => tracing::warn!("chime thread is gone"),
        }
    }
}

/// Play the greeting on the calling thread, blocking until it finishes or
/// fails. For the hardware test; VISOR itself goes through `ChimePlayer`.
/// The caller must have initialised COM.
pub fn play_now(cfg: &ChimeConfig) -> windows::core::Result<()> {
    win::play(cfg)
}

/// Every output device Windows knows, connected or not, as
/// `(name, connected)`. What to copy into `[chime] speaker`.
/// The caller must have initialised COM.
pub fn speakers() -> windows::core::Result<Vec<(String, bool)>> {
    win::speakers()
}

/// Wait up to `timeout` for `ready`, checking every `step`.
fn wait_until(timeout: Duration, step: Duration, mut ready: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if ready() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(step);
    }
}

pub(super) mod win {
    use super::{SAMPLE_RATE, jingle, pick_speaker, wait_until};
    use crate::config::ChimeConfig;
    use std::time::Duration;
    use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
    use windows::Win32::Media::Audio::{
        AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
        AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, DEVICE_STATE, DEVICE_STATE_ACTIVE,
        DEVICE_STATE_UNPLUGGED, IAudioClient, IAudioRenderClient, IDeviceTopology, IMMDevice,
        IMMDeviceEnumerator, IPart, MMDeviceEnumerator, WAVE_FORMAT_PCM, WAVEFORMATEX, eConsole,
        eRender,
    };
    use windows::Win32::Media::KernelStreaming::{
        IKsControl, KSIDENTIFIER, KSIDENTIFIER_0, KSIDENTIFIER_0_0, KSPROPERTY_ONESHOT_RECONNECT,
        KSPROPERTY_TYPE_GET, KSPROPSETID_BtAudio,
    };
    use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ};
    use windows::core::{Interface, PCWSTR, PWSTR, Result};

    /// Once a Bluetooth speaker reports connected, the audio link is often
    /// still negotiating for a moment. Playing straight away loses the first
    /// note on many speakers.
    const SETTLE_AFTER_CONNECT: Duration = Duration::from_millis(1500);

    pub fn play(cfg: &ChimeConfig) -> Result<()> {
        // SAFETY: every call below is a plain COM call on objects this thread
        // created and owns; pointers handed to Windows outlive the calls.
        unsafe {
            let devices: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;

            let Some((device, name)) = find(&devices, &cfg.speaker)? else {
                return Ok(());
            };

            if device.GetState()? != DEVICE_STATE_ACTIVE {
                tracing::info!(speaker = %name, "chime: speaker not connected; asking it to connect");
                if let Err(e) = request_reconnect(&devices, &device) {
                    tracing::warn!(speaker = %name, error = %e,
                        "chime: speaker is not connected and could not be asked to reconnect \
                         (only paired Bluetooth audio devices can be)");
                    return Ok(());
                }
                let id = take_pwstr(device.GetId()?);
                let connected = wait_until(cfg.connect_timeout, Duration::from_millis(250), || {
                    let state = devices
                        .GetDevice(PCWSTR(id.as_ptr()))
                        .and_then(|d| d.GetState());
                    matches!(state, Ok(s) if s == DEVICE_STATE_ACTIVE)
                });
                if !connected {
                    tracing::warn!(speaker = %name, timeout = ?cfg.connect_timeout,
                        "chime: speaker did not connect in time (is it switched on and in range?)");
                    return Ok(());
                }
                tracing::info!(speaker = %name, "chime: speaker connected");
                std::thread::sleep(SETTLE_AFTER_CONNECT);
            }

            // Re-fetch: an endpoint object from before a reconnect can refuse
            // to activate an audio client.
            let device = devices.GetDevice(PCWSTR(take_pwstr(device.GetId()?).as_ptr()))?;
            tracing::info!(speaker = %name, "chime");
            render(&device, &jingle(SAMPLE_RATE), cfg.volume as f32 / 100.0)
        }
    }

    /// The endpoint the config names, with its display name. Logs every
    /// candidate when nothing matches, so the user can copy the right name
    /// out of the log.
    unsafe fn find(
        devices: &IMMDeviceEnumerator,
        wanted: &str,
    ) -> Result<Option<(IMMDevice, String)>> {
        unsafe {
            if wanted.trim().is_empty() {
                let d = devices.GetDefaultAudioEndpoint(eRender, eConsole)?;
                let name = friendly_name(&d).unwrap_or_else(|_| "default output".into());
                return Ok(Some((d, name)));
            }
            let mask = DEVICE_STATE(DEVICE_STATE_ACTIVE.0 | DEVICE_STATE_UNPLUGGED.0);
            let all = devices.EnumAudioEndpoints(eRender, mask)?;
            let mut found = Vec::new();
            for i in 0..all.GetCount()? {
                let d = all.Item(i)?;
                let name = friendly_name(&d).unwrap_or_default();
                found.push((d, name));
            }
            let names: Vec<String> = found.iter().map(|(_, n)| n.clone()).collect();
            match pick_speaker(&names, wanted) {
                Some(i) => Ok(Some(found.swap_remove(i))),
                None => {
                    tracing::warn!(wanted, available = ?names,
                        "chime: no speaker matches; set [chime] speaker to part of one of these names");
                    Ok(None)
                }
            }
        }
    }

    pub fn speakers() -> Result<Vec<(String, bool)>> {
        // SAFETY: as in `play`.
        unsafe {
            let devices: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let mask = DEVICE_STATE(DEVICE_STATE_ACTIVE.0 | DEVICE_STATE_UNPLUGGED.0);
            let all = devices.EnumAudioEndpoints(eRender, mask)?;
            let mut out = Vec::new();
            for i in 0..all.GetCount()? {
                let d = all.Item(i)?;
                out.push((friendly_name(&d)?, d.GetState()? == DEVICE_STATE_ACTIVE));
            }
            Ok(out)
        }
    }

    pub(in crate::actions) unsafe fn friendly_name(device: &IMMDevice) -> Result<String> {
        unsafe {
            let store = device.OpenPropertyStore(STGM_READ)?;
            Ok(store.GetValue(&PKEY_Device_FriendlyName)?.to_string())
        }
    }

    /// Copy a COM-allocated string and free it.
    unsafe fn take_pwstr(p: PWSTR) -> Vec<u16> {
        unsafe {
            let mut v = p.as_wide().to_vec();
            v.push(0);
            CoTaskMemFree(Some(p.0 as _));
            v
        }
    }

    /// Ask Windows to reconnect a paired Bluetooth audio device.
    ///
    /// There is no public "connect this speaker" API. What Settings and tools
    /// like ToothTray use is the Bluetooth audio driver's own one-shot
    /// reconnect property: walk from the audio endpoint through its topology
    /// to the kernel-streaming filter behind it, and send
    /// `KSPROPERTY_ONESHOT_RECONNECT` to that. It fails cleanly for anything
    /// that is not a Bluetooth audio device.
    unsafe fn request_reconnect(devices: &IMMDeviceEnumerator, endpoint: &IMMDevice) -> Result<()> {
        unsafe {
            let topology: IDeviceTopology = endpoint.Activate(CLSCTX_ALL, None)?;
            let connector = topology.GetConnector(0)?;
            let filter_side: IPart = connector.GetConnectedTo()?.cast()?;
            let filter_id = take_pwstr(filter_side.GetTopologyObject()?.GetDeviceId()?);
            let filter = devices.GetDevice(PCWSTR(filter_id.as_ptr()))?;
            let ks: IKsControl = filter.Activate(CLSCTX_ALL, None)?;

            let property = KSIDENTIFIER {
                Anonymous: KSIDENTIFIER_0 {
                    Anonymous: KSIDENTIFIER_0_0 {
                        Set: KSPROPSETID_BtAudio,
                        Id: KSPROPERTY_ONESHOT_RECONNECT.0 as u32,
                        Flags: KSPROPERTY_TYPE_GET,
                    },
                },
            };
            let mut returned = 0u32;
            ks.KsProperty(
                &property,
                std::mem::size_of::<KSIDENTIFIER>() as u32,
                std::ptr::null_mut(),
                0,
                &mut returned,
            )
        }
    }

    /// Play mono `samples` on `device` as 16-bit stereo, blocking until done.
    unsafe fn render(device: &IMMDevice, samples: &[f32], volume: f32) -> Result<()> {
        unsafe {
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            let format = WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_PCM as u16,
                nChannels: 2,
                nSamplesPerSec: SAMPLE_RATE,
                nAvgBytesPerSec: SAMPLE_RATE * 4,
                nBlockAlign: 4,
                wBitsPerSample: 16,
                cbSize: 0,
            };
            // One second of buffer, in 100 ns units. Shared mode with
            // conversion, so the device's own rate and format do not matter.
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                10_000_000,
                0,
                &format,
                None,
            )?;
            let capacity = client.GetBufferSize()?;
            let out: IAudioRenderClient = client.GetService()?;

            let mut pos = 0usize;
            let fill = |pos: &mut usize| -> Result<()> {
                let free = capacity - client.GetCurrentPadding()?;
                let n = (free as usize).min(samples.len() - *pos);
                if n == 0 {
                    return Ok(());
                }
                let buf = out.GetBuffer(n as u32)? as *mut i16;
                for i in 0..n {
                    let s = (samples[*pos + i] * volume * i16::MAX as f32) as i16;
                    *buf.add(2 * i) = s;
                    *buf.add(2 * i + 1) = s;
                }
                out.ReleaseBuffer(n as u32, 0)?;
                *pos += n;
                Ok(())
            };

            fill(&mut pos)?;
            client.Start()?;
            while pos < samples.len() {
                std::thread::sleep(Duration::from_millis(20));
                fill(&mut pos)?;
            }
            // Let what is queued finish playing before stopping the stream.
            // The jingle ends in `TAIL_SILENCE`, so this only cuts silence.
            wait_until(Duration::from_secs(3), Duration::from_millis(10), || {
                matches!(client.GetCurrentPadding(), Ok(0) | Err(_))
            });
            client.Stop()
        }
    }
}

#[cfg(test)]
pub struct SpyChime {
    pub plays: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

#[cfg(test)]
impl Chime for SpyChime {
    fn play(&mut self, _cfg: &ChimeConfig) {
        self.plays
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_jingle_is_soft_and_never_clipped() {
        let s = jingle(SAMPLE_RATE);
        let peak = s.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!((peak - PEAK).abs() < 1e-3, "peak {peak}");
    }

    #[test]
    fn the_jingle_starts_in_silence_without_a_click() {
        let s = jingle(SAMPLE_RATE);
        let lead = (LEAD_IN * SAMPLE_RATE as f32) as usize;
        assert!(
            s[..lead].iter().all(|x| *x == 0.0),
            "lead-in for Bluetooth wake-up"
        );
        assert!(
            s[lead].abs() < 0.01,
            "6 ms attack, no click on the first sample"
        );
    }

    #[test]
    fn the_jingle_ends_in_at_least_a_second_of_exact_silence() {
        // So stopping the stream once Windows has drained it never cuts the
        // notes still in a Bluetooth speaker's buffer.
        let s = jingle(SAMPLE_RATE);
        let silent = s.iter().rev().take_while(|x| **x == 0.0).count();
        assert!(silent >= SAMPLE_RATE as usize, "{silent} samples");
    }

    #[test]
    fn no_sample_steps_further_than_the_tones_themselves() {
        // The steepest a PEAK-high C5 with its harmonic can move between two
        // samples is about 2*pi*523*(1 + 2*0.15)/48000 * PEAK = 0.062. A cut
        // note, or a step at a fade, jumps further than that.
        let s = jingle(SAMPLE_RATE);
        let step = s
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max);
        assert!(step < 0.065, "largest step {step}");
    }

    #[test]
    fn the_audible_part_is_under_0_8_seconds() {
        // Audible: above -40 dB of the peak.
        let s = jingle(SAMPLE_RATE);
        let loud = |x: &&f32| x.abs() > PEAK * 0.01;
        let first = s.iter().position(|x| loud(&x)).unwrap();
        let last = s.iter().rposition(|x| loud(&x)).unwrap();
        let secs = (last - first) as f32 / SAMPLE_RATE as f32;
        assert!(secs < 0.8, "audible for {secs} s");
    }

    #[test]
    fn the_second_note_actually_arrives() {
        // Energy just after the second note's onset is higher than just
        // before it, when only the first note's decay is left.
        let s = jingle(SAMPLE_RATE);
        let at = |t: f32| ((LEAD_IN + t) * SAMPLE_RATE as f32) as usize;
        let rms = |a: usize, b: usize| {
            (s[a..b].iter().map(|x| x * x).sum::<f32>() / (b - a) as f32).sqrt()
        };
        let before = rms(at(0.115), at(0.135));
        let after = rms(at(0.15), at(0.17));
        assert!(after > before * 1.5, "before {before}, after {after}");
    }

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_partial_name_finds_the_speaker_case_insensitively() {
        let n = names(&["Speakers (Realtek(R) Audio)", "Speakers (JBL Flip 5)"]);
        assert_eq!(pick_speaker(&n, "jbl flip"), Some(1));
        assert_eq!(pick_speaker(&n, "Sonos"), None);
        assert_eq!(pick_speaker(&n, "  "), None);
    }

    #[test]
    fn the_music_endpoint_beats_hands_free() {
        let n = names(&[
            "Headset (JBL Flip 5 Hands-Free AG Audio)",
            "Speakers (JBL Flip 5)",
        ]);
        assert_eq!(pick_speaker(&n, "JBL"), Some(1));
        // ...unless hands-free is the only one that matches.
        let n = names(&["Headset (Jabra Hands-Free)"]);
        assert_eq!(pick_speaker(&n, "jabra"), Some(0));
    }

    #[test]
    fn an_exact_name_beats_a_partial_one() {
        let n = names(&["Speakers (Desk 2)", "Desk"]);
        assert_eq!(pick_speaker(&n, "desk"), Some(1));
    }

    #[test]
    fn waiting_gives_up_at_the_timeout() {
        let t = Instant::now();
        assert!(!wait_until(
            Duration::from_millis(50),
            Duration::from_millis(10),
            || false
        ));
        assert!(t.elapsed() >= Duration::from_millis(50));
        assert!(wait_until(
            Duration::from_secs(5),
            Duration::from_millis(10),
            || true
        ));
    }
}
