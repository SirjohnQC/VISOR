use super::motion::{CloseOnDrop, MotionSampler, capture_bitmap};
use crate::sense::motion::{MotionRegion, MotionSample};
use std::time::{Duration, Instant};
use windows::Graphics::Imaging::SoftwareBitmap;
use windows::Media::Capture::Frames::{MediaFrameReader, MediaFrameReference};

const FRAME_PERIOD: Duration = Duration::from_nanos(1_000_000_000 / 30);
const FRAME_JITTER: Duration = Duration::from_millis(2);
const MAX_FRAME_AGE: Duration = Duration::from_millis(500);

pub(super) struct CapturedFrame {
    pub(super) bitmap: windows::core::Result<CloseOnDrop<SoftwareBitmap>>,
    _reference: CloseOnDrop<MediaFrameReference>,
    pub(super) timestamp: Option<i64>,
    pub(super) arrived: Instant,
    pub(super) sample: Option<MotionSample>,
}

/// The WinRT callback produces samples while the presence detector is busy.
/// The engine takes the newest frame and releases the lock before inference.
pub(super) struct MotionStream {
    enabled: bool,
    region: Option<MotionRegion>,
    sampler: MotionSampler,
    latest: Option<CapturedFrame>,
    last_timestamp: Option<i64>,
    next_sample: Option<Instant>,
}

impl MotionStream {
    pub(super) fn new(enabled: bool) -> Self {
        Self {
            enabled,
            region: None,
            sampler: MotionSampler::default(),
            latest: None,
            last_timestamp: None,
            next_sample: None,
        }
    }

    pub(super) fn set_enabled(&mut self, enabled: bool) {
        if self.enabled != enabled {
            *self = Self::new(enabled);
        }
    }

    pub(super) fn set_region(&mut self, region: Option<MotionRegion>) {
        if self.region != region {
            self.region = region;
            if let Some(sample) = self.latest.as_mut().and_then(|frame| frame.sample.as_mut()) {
                sample.last_motion_in_region = None;
                sample.last_large_change_in_region = None;
            }
        }
    }

    pub(super) fn take(&mut self, now: Instant) -> Option<CapturedFrame> {
        self.latest
            .take()
            .filter(|frame| now.saturating_duration_since(frame.arrived) <= MAX_FRAME_AGE)
    }

    pub(super) fn receive(&mut self, reader: &MediaFrameReader, now: Instant) -> bool {
        let due = self.next_sample.unwrap_or(now);
        if !self.enabled || now + FRAME_JITTER < due {
            return false;
        }

        let Ok(reference) = reader.TryAcquireLatestFrame() else {
            return false;
        };
        let reference = CloseOnDrop(reference, MediaFrameReference::Close);
        let timestamp = reference
            .SystemRelativeTime()
            .and_then(|time| time.Value())
            .ok()
            .map(|time| time.Duration);
        if timestamp.is_some() && timestamp == self.last_timestamp {
            return false;
        }
        self.last_timestamp = timestamp;
        self.next_sample = Some((due + FRAME_PERIOD).max(now + FRAME_PERIOD - FRAME_JITTER));

        let bitmap = capture_bitmap(&reference);
        let sample = match &bitmap {
            Ok(bitmap) => self
                .sampler
                .observe(bitmap, self.region)
                .map(|reading| reading.at(now)),
            Err(_) => {
                self.sampler = MotionSampler::default();
                None
            }
        };
        let pending = self.latest.as_ref().and_then(|frame| frame.sample);
        self.latest = Some(CapturedFrame {
            timestamp,
            arrived: now,
            sample: sample.map(|mut sample| {
                if let Some(pending) = pending {
                    sample.last_motion = sample.last_motion.or(pending.last_motion);
                    sample.last_motion_in_region = sample
                        .last_motion_in_region
                        .or(pending.last_motion_in_region);
                    sample.last_large_change_in_region = sample
                        .last_large_change_in_region
                        .or(pending.last_large_change_in_region);
                }
                sample
            }),
            bitmap,
            _reference: reference,
        });
        true
    }
}
