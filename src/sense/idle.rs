use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};

pub trait IdleSource: Send {
    /// How long since the last keyboard or mouse input.
    fn idle_for(&self) -> Duration;
}

pub(crate) mod raw_input;
pub(crate) mod wake_input;

const LOG_INTERVAL: Duration = Duration::from_secs(5 * 60);
const VERIFY_AFTER: Duration = Duration::from_secs(60);
const INPUT_STREAM_GAP: Duration = Duration::from_secs(30);

#[derive(Default)]
pub struct Win32Idle {
    observations: Mutex<IdleObservations>,
}

impl Win32Idle {
    pub fn new() -> Self {
        Self::default()
    }
}

#[derive(Default)]
struct IdleSummary {
    samples: u32,
    read_failures: u32,
    input_updates: u32,
    device_updates: u32,
    unverified_updates: u32,
    visor_wake_updates: u32,
    longest_idle: Duration,
    longest_sample_gap: Duration,
}

#[derive(Default)]
struct IdleObservations {
    last_activity: Option<u32>,
    previous_input: Option<u32>,
    previous_device_input: Option<u32>,
    unverified: Option<InputStream>,
    unknown_since: Option<Instant>,
    started: Option<Instant>,
    last_sample: Option<Instant>,
    summary: IdleSummary,
}

struct InputStream {
    started: Instant,
    last_update: Instant,
}

impl IdleObservations {
    fn sample(
        &mut self,
        now: Instant,
        windows_tick: u32,
        observed: Option<u32>,
        own_wakes: [u32; 2],
        device: raw_input::DeviceInput,
    ) -> (Duration, Option<IdleSummary>) {
        self.summary.samples += 1;
        if let Some(last) = self.last_sample.replace(now) {
            self.summary.longest_sample_gap = self.summary.longest_sample_gap.max(now - last);
        }
        let device_update = device
            .last_tick
            .filter(|&tick| self.previous_device_input != Some(tick));
        if let Some(tick) = device_update {
            self.previous_device_input = Some(tick);
            self.unverified = None;
            self.summary.device_updates += 1;
            self.remember_activity(tick, windows_tick);
        }

        if let Some(input) = observed {
            let initial = self.previous_input.is_none();
            if self
                .previous_input
                .replace(input)
                .is_none_or(|previous| previous != input)
            {
                if input != 0 && own_wakes.contains(&input) {
                    self.summary.visor_wake_updates += u32::from(!initial);
                } else {
                    self.summary.input_updates += u32::from(!initial);
                    if !device.registered
                        || device_update.is_some()
                        || self.allow_windows_input(now)
                    {
                        self.remember_activity(input, windows_tick);
                    } else {
                        self.summary.unverified_updates += 1;
                    }
                }
            }
        } else {
            self.summary.read_failures += 1;
        }

        // If the Windows query fails, age the last known activity normally.
        // At startup with no usable reading, allow a full idle grace before
        // the camera determines whether the desk is occupied.
        let idle = match self.last_activity {
            Some(tick) => Duration::from_millis(u64::from(windows_tick.wrapping_sub(tick))),
            None => now.saturating_duration_since(*self.unknown_since.get_or_insert(now)),
        };
        self.summary.longest_idle = self.summary.longest_idle.max(idle);
        let start = self.started.get_or_insert(now);
        let report = (now - *start >= LOG_INTERVAL).then(|| {
            *start = now;
            std::mem::take(&mut self.summary)
        });
        (idle, report)
    }

    fn remember_activity(&mut self, tick: u32, windows_tick: u32) {
        // Windows input timestamps can arrive out of order. Compare ages to
        // keep the fresher reading even across the 32-bit tick wrap.
        if self.last_activity.is_none_or(|previous| {
            windows_tick.wrapping_sub(tick) < windows_tick.wrapping_sub(previous)
        }) {
            self.last_activity = Some(tick);
        }
    }

    fn allow_windows_input(&mut self, now: Instant) -> bool {
        if let Some(stream) = &mut self.unverified
            && now.saturating_duration_since(stream.last_update) < INPUT_STREAM_GAP
        {
            stream.last_update = now;
            return now.saturating_duration_since(stream.started) < VERIFY_AFTER;
        }
        // An isolated Windows input still wakes normally. A sustained stream
        // without device activity eventually needs the camera to verify presence.
        self.unverified = Some(InputStream {
            started: now,
            last_update: now,
        });
        true
    }
}

impl IdleSource for Win32Idle {
    fn idle_for(&self) -> Duration {
        let mut info = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        // SAFETY: `info` is a correctly sized, initialised LASTINPUTINFO.
        let ok = unsafe { GetLastInputInfo(&mut info) };
        let device = raw_input::read();
        // SAFETY: GetTickCount takes no arguments and has no preconditions.
        let tick = unsafe { GetTickCount() };
        let (idle, report) = self.observations.lock().unwrap().sample(
            Instant::now(),
            tick,
            ok.as_bool().then_some(info.dwTime),
            crate::actions::broadcast::wake_ticks(),
            device,
        );
        if let Some(summary) = report {
            tracing::debug!(
                samples = summary.samples,
                windows_input_updates = summary.input_updates,
                device_input_updates = summary.device_updates,
                unverified_input_updates = summary.unverified_updates,
                visor_wake_updates = summary.visor_wake_updates,
                read_failures = summary.read_failures,
                longest_idle_ms = summary.longest_idle.as_millis() as u64,
                longest_sample_gap_ms = summary.longest_sample_gap.as_millis() as u64,
                "Windows idle input summary"
            );
        }
        idle
    }
}

/// Test double used by the engine tests in later tasks.
pub struct FakeIdle(AtomicU64);

impl FakeIdle {
    pub fn new(d: Duration) -> Self {
        Self(AtomicU64::new(d.as_millis() as u64))
    }
    pub fn set(&self, d: Duration) {
        self.0.store(d.as_millis() as u64, Ordering::Relaxed);
    }
}

impl IdleSource for FakeIdle {
    fn idle_for(&self) -> Duration {
        Duration::from_millis(self.0.load(Ordering::Relaxed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_idle_returns_what_it_was_given() {
        let f = FakeIdle::new(Duration::from_secs(42));
        assert_eq!(f.idle_for(), Duration::from_secs(42));
        f.set(Duration::from_secs(1));
        assert_eq!(f.idle_for(), Duration::from_secs(1));
    }

    #[test]
    fn both_wake_inputs_are_ignored_and_adjacent_user_input_still_counts() {
        let start = Instant::now();
        let mut observations = IdleObservations::default();
        let mut sample = |now: u32, observed, wakes| {
            observations
                .sample(
                    start + Duration::from_millis(now.into()),
                    now,
                    observed,
                    wakes,
                    raw_input::DeviceInput::default(),
                )
                .0
        };
        sample(1_000, Some(1_000), [0, 0]);
        assert_eq!(
            sample(5_000, Some(4_000), [5_000, 4_000]),
            Duration::from_secs(4)
        );
        assert_eq!(
            sample(5_010, Some(5_000), [5_000, 4_000]),
            Duration::from_millis(4_010)
        );
        assert_eq!(
            sample(5_020, Some(5_015), [5_000, 4_000]),
            Duration::from_millis(5)
        );
    }

    #[test]
    fn idle_summary_distinguishes_input_changes_own_wakes_read_failures_and_sampling_gaps() {
        let start = Instant::now();
        let mut observations = IdleObservations::default();
        let device = raw_input::DeviceInput::default();
        let (idle, report) = observations.sample(start, 1_000, Some(900), [0, 0], device);
        assert_eq!(idle, Duration::from_millis(100));
        assert!(report.is_none());
        observations.sample(
            start + Duration::from_secs(1),
            2_000,
            Some(1_900),
            [0, 0],
            device,
        );
        let (idle, _) = observations.sample(
            start + Duration::from_secs(4),
            5_000,
            Some(4_980),
            [4_980, 0],
            device,
        );
        assert_eq!(idle, Duration::from_millis(3_100));
        let (idle, _) = observations.sample(
            start + Duration::from_secs(5),
            6_000,
            None,
            [4_980, 0],
            device,
        );
        assert_eq!(idle, Duration::from_millis(4_100));

        let (idle, report) = observations.sample(
            start + LOG_INTERVAL,
            301_000,
            Some(4_980),
            [4_980, 0],
            device,
        );
        let report = report.unwrap();
        assert_eq!(report.samples, 5);
        assert_eq!(report.input_updates, 1);
        assert_eq!(report.visor_wake_updates, 1);
        assert_eq!(report.read_failures, 1);
        assert_eq!(report.longest_idle, idle);
        assert_eq!(
            report.longest_sample_gap,
            LOG_INTERVAL - Duration::from_secs(5)
        );
        assert!(
            observations
                .sample(
                    start + LOG_INTERVAL * 2,
                    601_000,
                    Some(4_980),
                    [4_980, 0],
                    device
                )
                .1
                .is_some_and(|report| report.input_updates == 0
                    && report.visor_wake_updates == 0
                    && report.read_failures == 0)
        );
    }

    #[test]
    fn startup_idle_failures_age_until_windows_or_a_device_reports_activity() {
        let start = Instant::now();
        let mut observations = IdleObservations::default();
        let unavailable = raw_input::DeviceInput::default();
        assert_eq!(
            observations
                .sample(start, 5_000, None, [0, 0], unavailable)
                .0,
            Duration::ZERO
        );
        assert_eq!(
            observations
                .sample(
                    start + Duration::from_secs(10),
                    15_000,
                    None,
                    [0, 0],
                    unavailable
                )
                .0,
            Duration::from_secs(10)
        );
        let keypress = raw_input::DeviceInput {
            registered: true,
            last_tick: Some(15_990),
        };
        assert_eq!(
            observations
                .sample(
                    start + Duration::from_secs(11),
                    16_000,
                    None,
                    [0, 0],
                    keypress
                )
                .0,
            Duration::from_millis(10)
        );
    }

    #[test]
    fn sustained_windows_only_activity_needs_a_sighting_and_device_input_resets_it() {
        let start = Instant::now();
        let mut observations = IdleObservations::default();
        let mut device = raw_input::DeviceInput {
            registered: true,
            last_tick: None,
        };
        for sec in 0..=68 {
            let tick = 1_000 + sec * 1_000;
            let idle = observations
                .sample(
                    start + Duration::from_secs(sec.into()),
                    tick,
                    Some(tick),
                    [0, 0],
                    device,
                )
                .0;
            assert_eq!(
                idle,
                Duration::from_secs(u64::from(sec.saturating_sub(59))),
                "second {sec}"
            );
        }
        device.last_tick = Some(70_000);
        assert_eq!(
            observations
                .sample(
                    start + Duration::from_secs(69),
                    70_000,
                    Some(70_000),
                    [70_000, 0],
                    device
                )
                .0,
            Duration::ZERO
        );
        // A new isolated Windows input is still allowed after the synthetic stream stops.
        assert_eq!(
            observations
                .sample(
                    start + Duration::from_secs(110),
                    111_000,
                    Some(111_000),
                    [0, 0],
                    device
                )
                .0,
            Duration::ZERO
        );
    }

    #[test]
    fn win32_idle_reports_something_plausible() {
        // We cannot script real input, but the value must be finite and not
        // absurd — this catches a tick-arithmetic bug that returns ~49 days.
        let idle = Win32Idle::new().idle_for();
        assert!(
            idle < Duration::from_secs(60 * 60 * 24),
            "implausible idle time: {idle:?}"
        );
    }
}
