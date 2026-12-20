use crate::app::wake_images::WakeFrame;
use crate::core::types::FaceResult;
use crate::sense::motion::{MotionRegion, MotionSample};
use crate::sense::person::{PersonBox, PersonDetector};
use crate::sense::preview::{FaceBox, PreviewFrame};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Foundation::EventRegistrationToken;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Capture::Frames::{MediaFrameReader, MediaFrameReference};
use windows::Media::Capture::MediaCapture;
use windows::Media::FaceAnalysis::FaceDetector;

mod capture;
mod frame_events;
mod motion;
use frame_events::{CapturedFrame, MotionStream};
use motion::{CloseOnDrop, capture_bitmap, read_luma};

/// Lifecycle of the stream VISOR owns, independent of preview and presence.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum CaptureState {
    #[default]
    Closed,
    Starting,
    Streaming,
    Unavailable,
}

/// The adapter publishes status here while it owns the camera on its thread.
#[derive(Clone, Default)]
pub struct CaptureStatus(Arc<AtomicU8>);

impl CaptureStatus {
    pub fn get(&self) -> CaptureState {
        match self.0.load(Ordering::Relaxed) {
            n if n == CaptureState::Starting as u8 => CaptureState::Starting,
            n if n == CaptureState::Streaming as u8 => CaptureState::Streaming,
            n if n == CaptureState::Unavailable as u8 => CaptureState::Unavailable,
            _ => CaptureState::Closed,
        }
    }

    fn set(&self, state: CaptureState) {
        self.0.store(state as u8, Ordering::Relaxed);
    }
}

/// Deliberately **not** `Camera: Send`. `WinRtCamera` holds a `MediaCapture`,
/// which is not `Send` (verified in task 12: `windows-rs` gives
/// `Windows.Media.Capture.Frames.MediaFrameReader` and
/// `Windows.Media.FaceAnalysis.FaceDetector` explicit `unsafe impl Send`, but
/// grants `MediaCapture` no such impl, so `Option<MediaCapture>` is `!Send`
/// even while the option is `None` -- the same shape of problem task 10 hit
/// with `PHYSICAL_MONITOR`). `Engine`, which owns a `Box<dyn Camera>`, is
/// therefore never moved across a thread boundary as a value either: `main`
/// constructs both the camera and the `Engine` inside the spawned thread's
/// closure (ruling F10) so nothing here ever needs to cross threads.
pub trait Camera {
    /// Errors are reported as `FaceResult::Unknown` from `probe`, never here,
    /// so callers cannot accidentally treat a failure as absence.
    fn open(&mut self);
    fn close(&mut self);
    /// Grab one frame and detect. Returns `Unknown` on any failure.
    fn probe(&mut self) -> FaceResult;

    /// A presence tick may wait for the next frame without reporting a camera fault.
    fn probe_for_presence(&mut self) -> Option<FaceResult> {
        Some(self.probe())
    }

    /// Set the wake signal before opening. It can be called from a WinRT thread.
    fn set_frame_notifier(&mut self, _notifier: Arc<dyn Fn() + Send + Sync>) {}

    fn set_motion_region(&mut self, _region: Option<MotionRegion>) {}

    /// Run presence detection on the newest sampled frame if requested.
    /// The decision receives `None` if that frame did not support motion sampling.
    fn probe_motion(
        &mut self,
        _now: Instant,
        _decide: &mut dyn FnMut(Option<MotionSample>) -> bool,
    ) -> Option<FaceResult> {
        None
    }

    /// Largest face seen by the most recent detection.
    fn last_face_region(&self) -> Option<MotionRegion> {
        None
    }

    /// Turn preview capture on or off.
    ///
    /// Off by default, and deliberately so: with preview off `probe` does
    /// exactly the work it did before the tuning window existed, so the
    /// background cost of VISOR is unchanged for the 99% of its life when
    /// nobody is looking at a window. Copying a frame out is only worth
    /// paying for while something is drawing it.
    fn set_preview(&mut self, _on: bool) {}

    /// The most recent preview frame, consumed. `None` unless preview is on
    /// and a frame was captured since the last call.
    fn take_preview(&mut self) -> Option<PreviewFrame> {
        None
    }

    fn set_wake_capture(&mut self, _on: bool) {}

    fn take_wake_frame(&mut self) -> Option<WakeFrame> {
        None
    }

    /// Load the person detector (`true`) or drop it (`false`). While it is
    /// loaded every probe runs it, so it is off unless the config asks for it:
    /// loading takes about 0.2 s and the model's memory is wasted otherwise.
    fn set_person_detector(&mut self, _on: bool) {}

    fn set_face_detection(&mut self, _on: bool) {}

    /// People the most recent `probe` found, strongest first. `None` when the
    /// detector is not loaded or could not run on that frame, which is not the
    /// same as an empty desk.
    fn person_boxes(&self) -> Option<&[PersonBox]> {
        None
    }
}

/// How long to wait before trying a camera again after it failed to start.
/// Long enough that a missing webcam does not stall the engine thread on
/// every tick, short enough that plugging one back in is noticed quickly.
const OPEN_RETRY: Duration = Duration::from_secs(30);
const MAX_SAMPLED_AGE: Duration = Duration::from_millis(500);

/// Whether a failed open is due another attempt.
fn retry_due(retry_at: Option<Instant>, now: Instant) -> bool {
    retry_at.is_some_and(|at| now >= at)
}

struct LatestFrame {
    timestamp: i64,
    first_seen: Instant,
    inferred: bool,
}

impl LatestFrame {
    fn accept(latest: &mut Option<Self>, timestamp: i64, now: Instant, motion: bool) -> bool {
        if let Some(frame) = latest.as_ref().filter(|frame| frame.timestamp == timestamp) {
            // A scheduled probe may use a recent motion-sampled frame once.
            return !motion && !frame.inferred && now - frame.first_seen <= MAX_SAMPLED_AGE;
        }
        *latest = Some(Self {
            timestamp,
            first_seen: now,
            inferred: false,
        });
        true
    }
}

/// Local webcam presence detection via `Windows.Media.Capture` and
/// `Windows.Media.FaceAnalysis` (spec §5.1) -- no bundled model, no extra
/// dependency, and nothing that leaves this machine: a frame is decoded,
/// handed to the detector for a count and a bounding-box ratio, and dropped.
/// Only at high log levels is the frame behind a camera wake kept, and the
/// wake-image writer saves it locally (spec §2.1, "no images leave this
/// machine" is the whole point of routing vision through WinRT).
///
/// `capture`/`reader` hold real WinRT objects only while the camera is open;
/// both are `None` otherwise. `MediaCapture` is not `Send` (see the `Camera`
/// module doc / task report), so a `WinRtCamera` must be constructed and used
/// entirely on one thread.
pub struct WinRtCamera {
    device: String,
    status: CaptureStatus,
    /// Set while the camera is wanted but failed to start: when to try again.
    retry_at: Option<Instant>,
    shared_start: Option<Instant>,
    capture: Option<MediaCapture>,
    reader: Option<MediaFrameReader>,
    frame_notifier: Option<Arc<dyn Fn() + Send + Sync>>,
    frame_event: Option<EventRegistrationToken>,
    latest_frame: Option<LatestFrame>,
    motion_stream: Option<Arc<Mutex<MotionStream>>>,
    detector: Option<FaceDetector>,
    face_enabled: bool,
    format: BitmapPixelFormat,
    preview: bool,
    last_preview: Option<PreviewFrame>,
    wake_capture: bool,
    wake_frame: Option<WakeFrame>,
    person: Option<PersonDetector>,
    person_boxes: Option<Vec<PersonBox>>,
    last_face_region: Option<MotionRegion>,
}

/// Lowest score the person detector reports. Below the desk rule's own
/// threshold on purpose, so the log shows near misses while it is tuned.
const PERSON_FLOOR: f32 = 0.1;

impl WinRtCamera {
    /// `device` is a video device id (`MediaCaptureInitializationSettings::VideoDeviceId`);
    /// an empty string lets Windows pick the default camera.
    pub fn new(device: &str) -> Self {
        Self {
            device: device.to_string(),
            status: CaptureStatus::default(),
            retry_at: None,
            shared_start: None,
            capture: None,
            reader: None,
            frame_notifier: None,
            frame_event: None,
            latest_frame: None,
            motion_stream: None,
            detector: None,
            face_enabled: true,
            preview: false,
            last_preview: None,
            wake_capture: false,
            wake_frame: None,
            format: BitmapPixelFormat::Gray8,
            person: None,
            person_boxes: None,
            last_face_region: None,
        }
    }

    pub fn with_capture_status(mut self, status: CaptureStatus) -> Self {
        self.status = status;
        self
    }

    fn acquire_frame(&mut self, fresh_only: bool) -> Option<CloseOnDrop<MediaFrameReference>> {
        let frame = CloseOnDrop(
            self.reader.as_ref()?.TryAcquireLatestFrame().ok()?,
            MediaFrameReference::Close,
        );
        let time = frame.SystemRelativeTime().and_then(|time| time.Value());
        match time {
            Ok(time) => LatestFrame::accept(
                &mut self.latest_frame,
                time.Duration,
                Instant::now(),
                fresh_only,
            )
            .then_some(frame),
            Err(_) if !fresh_only => {
                // Periodic capture still works on a driver that omits timestamps.
                self.latest_frame = None;
                Some(frame)
            }
            Err(_) => None,
        }
    }

    fn take_motion_frame(&mut self, now: Instant) -> Option<CapturedFrame> {
        let frame = self.motion_stream.as_ref()?.lock().unwrap().take(now)?;
        match frame.timestamp {
            Some(timestamp) => {
                LatestFrame::accept(&mut self.latest_frame, timestamp, frame.arrived, true)
                    .then_some(frame)
            }
            None => {
                self.latest_frame = None;
                Some(frame)
            }
        }
    }

    fn is_waiting_for_frame(&self) -> bool {
        self.shared_start.is_some()
    }

    fn unavailable_result(&self) -> Option<FaceResult> {
        (!self.is_waiting_for_frame()).then_some(FaceResult::Unknown)
    }

    fn probe_periodically(&mut self) -> Option<FaceResult> {
        self.last_face_region = None;
        self.person_boxes = None;
        // The camera was asked for but would not start (unplugged, or another
        // app had it). Retry on a slow clock rather than waiting for the next
        // close and open, which may not come for hours.
        if self.reader.is_none() && self.retry_at.is_some() {
            if !retry_due(self.retry_at, Instant::now()) {
                return Some(FaceResult::Unknown);
            }
            tracing::info!("retrying camera");
            self.open();
            if self.reader.is_none() {
                return Some(FaceResult::Unknown);
            }
        }
        if let Some(frame) = self.take_motion_frame(Instant::now())
            && frame.bitmap.is_ok()
        {
            self.shared_start = None;
            return Some(self.detect(frame.bitmap));
        }
        let Some(frame) = self.acquire_frame(false) else {
            self.frame_missing();
            return self.unavailable_result();
        };
        let bitmap = capture_bitmap(&frame);
        if bitmap.is_ok() {
            self.shared_start = None;
        } else {
            drop(frame);
            self.frame_missing();
            if self.is_waiting_for_frame() {
                return None;
            }
        }
        Some(self.detect(bitmap))
    }

    fn detect(&mut self, bitmap: windows::core::Result<CloseOnDrop<SoftwareBitmap>>) -> FaceResult {
        self.wake_frame = None;
        self.last_face_region = None;
        self.person_boxes = None;
        if let Some(latest) = &mut self.latest_frame {
            latest.inferred = true;
        }
        match bitmap.and_then(|bitmap| self.try_detect(&bitmap)) {
            Ok(result) => result,
            Err(error) => {
                tracing::warn!(%error, "camera probe failed");
                FaceResult::Unknown
            }
        }
    }

    fn try_detect(&mut self, bitmap: &SoftwareBitmap) -> windows::core::Result<FaceResult> {
        let native = bitmap.BitmapPixelFormat()?;
        let format = if self.face_enabled {
            if self.detector.is_none() {
                let formats = FaceDetector::GetSupportedBitmapPixelFormats()?;
                self.format = formats.GetAt(0).unwrap_or(BitmapPixelFormat::Gray8);
                self.detector = Some(FaceDetector::CreateAsync()?.get()?);
            }
            self.format
        } else if matches!(native, BitmapPixelFormat::Gray8 | BitmapPixelFormat::Nv12) {
            native
        } else {
            BitmapPixelFormat::Gray8
        };
        let converted;
        let bitmap = if self.face_enabled || native != format {
            converted = CloseOnDrop(
                SoftwareBitmap::Convert(bitmap, format)?,
                SoftwareBitmap::Close,
            );
            &*converted
        } else {
            bitmap
        };
        let (face, boxes) = self.detect_faces(bitmap)?;

        if self.preview || self.wake_capture || self.person.is_some() {
            match read_luma(bitmap) {
                Ok((width, height, luma)) => {
                    if let Some(person) = self.person.as_mut() {
                        match person.detect(&luma, width, height, PERSON_FLOOR) {
                            Ok(boxes) => self.person_boxes = Some(boxes),
                            Err(e) => tracing::debug!(error = %e, "person detection failed"),
                        }
                    }
                    if self.preview || self.wake_capture {
                        let frame = PreviewFrame {
                            width,
                            height,
                            luma,
                            faces: boxes,
                            people: Vec::new(),
                        };
                        if self.preview {
                            self.last_preview = Some(frame);
                        } else {
                            self.wake_frame = Some(frame);
                        }
                    }
                }
                Err(e) => tracing::debug!(error = %e, "luminance frame capture failed"),
            }
        }

        if !self.face_enabled && self.person_boxes.is_none() {
            return Ok(FaceResult::Unknown);
        }
        Ok(face)
    }

    fn detect_faces(
        &mut self,
        bitmap: &SoftwareBitmap,
    ) -> windows::core::Result<(FaceResult, Vec<FaceBox>)> {
        let Some(detector) = self.detector.as_ref() else {
            return Ok((FaceResult::NoFace, Vec::new()));
        };
        let width = bitmap.PixelWidth()? as f32;
        let height = bitmap.PixelHeight()? as f32;

        let faces = detector.DetectFacesAsync(bitmap)?.get()?;
        let count = faces.Size()?.min(255) as u8;

        // largest_ratio is FaceBox.Height / frame height (spec §4.2). Do not
        // filter by ratio here -- `min_face_ratio` is applied by the state
        // machine, not the camera adapter. The rectangles are collected in the
        // same pass because the preview needs all four numbers, not just the
        // ratio, to draw a box around the person.
        let mut largest = 0.0f32;
        let mut largest_area = 0;
        let mut region = None;
        let mut boxes = Vec::new();
        for face in &faces {
            let bounds = face.FaceBox()?;
            largest = largest.max(bounds.Height as f32 / height);
            let area = u64::from(bounds.Width) * u64::from(bounds.Height);
            if area > largest_area {
                largest_area = area;
                region = Some(MotionRegion {
                    x: bounds.X as f32 / width,
                    y: bounds.Y as f32 / height,
                    width: bounds.Width as f32 / width,
                    height: bounds.Height as f32 / height,
                });
            }
            if self.preview || self.wake_capture {
                boxes.push(FaceBox {
                    x: bounds.X,
                    y: bounds.Y,
                    w: bounds.Width,
                    h: bounds.Height,
                });
            }
        }
        self.last_face_region = region;

        let result = if count == 0 {
            FaceResult::NoFace
        } else {
            FaceResult::Face {
                count,
                largest_ratio: largest,
            }
        };
        Ok((result, boxes))
    }
}

impl Camera for WinRtCamera {
    fn open(&mut self) {
        self.open_stream(true);
    }

    fn close(&mut self) {
        self.shared_start = None;
        if let Some(stream) = self.motion_stream.take() {
            stream.lock().unwrap().set_enabled(false);
        }
        if let Some(reader) = self.reader.take() {
            if let Some(token) = self.frame_event.take()
                && let Err(error) = reader.RemoveFrameArrived(token)
            {
                tracing::warn!(%error, "camera frame notifications did not stop");
            }
            if let Err(error) = reader.StopAsync().and_then(|stop| stop.get()) {
                tracing::warn!(%error, "camera reader stop failed");
            }
        }
        if let Some(capture) = self.capture.take()
            && let Err(error) = capture.Close()
        {
            tracing::warn!(%error, "camera close failed");
        }
        self.detector = None;
        self.latest_frame = None;
        self.last_face_region = None;
        self.person_boxes = None;
        // A frame from before the lens shut is not a preview of anything.
        // Dropping it here is what stops the window showing a stale picture
        // of the user next to a chip that says the camera is off.
        self.last_preview = None;
        self.wake_frame = None;
        self.retry_at = None;
        self.status.set(CaptureState::Closed);
    }

    fn set_preview(&mut self, on: bool) {
        self.preview = on;
        if let Some(stream) = &self.motion_stream {
            stream.lock().unwrap().set_enabled(!on);
        }
        if !on {
            self.last_preview = None;
        }
    }

    fn take_preview(&mut self) -> Option<PreviewFrame> {
        self.last_preview.take()
    }

    fn set_wake_capture(&mut self, on: bool) {
        self.wake_capture = on;
    }

    fn take_wake_frame(&mut self) -> Option<WakeFrame> {
        self.wake_frame.take()
    }

    fn set_person_detector(&mut self, on: bool) {
        if on == self.person.is_some() {
            return;
        }
        self.person_boxes = None;
        if !on {
            self.person = None;
            tracing::info!("person detector unloaded");
            return;
        }
        let start = Instant::now();
        match PersonDetector::new() {
            Ok(d) => {
                self.person = Some(d);
                tracing::info!(
                    ms = start.elapsed().as_millis() as u64,
                    "person detector loaded"
                );
            }
            Err(e) => tracing::error!(error = %e, "person detector failed to load"),
        }
    }

    fn person_boxes(&self) -> Option<&[PersonBox]> {
        self.person_boxes.as_deref()
    }

    fn set_face_detection(&mut self, on: bool) {
        self.face_enabled = on;
        if !on {
            self.detector = None;
            self.last_face_region = None;
        }
    }

    fn set_frame_notifier(&mut self, notifier: Arc<dyn Fn() + Send + Sync>) {
        self.frame_notifier = Some(notifier);
    }

    fn set_motion_region(&mut self, region: Option<MotionRegion>) {
        if let Some(stream) = &self.motion_stream {
            stream.lock().unwrap().set_region(region);
        }
    }

    fn probe_motion(
        &mut self,
        now: Instant,
        decide: &mut dyn FnMut(Option<MotionSample>) -> bool,
    ) -> Option<FaceResult> {
        let frame = self.take_motion_frame(now)?;
        if let Err(error) = &frame.bitmap {
            let error = error.clone();
            drop(frame);
            self.frame_missing();
            return (!self.is_waiting_for_frame() && decide(None)).then(|| self.detect(Err(error)));
        }
        self.shared_start = None;
        decide(frame.sample).then(|| self.detect(frame.bitmap))
    }

    fn last_face_region(&self) -> Option<MotionRegion> {
        self.last_face_region
    }

    fn probe(&mut self) -> FaceResult {
        self.probe_periodically().unwrap_or(FaceResult::Unknown)
    }

    fn probe_for_presence(&mut self) -> Option<FaceResult> {
        self.probe_periodically()
    }
}

pub struct FakeCamera {
    script: Mutex<std::vec::IntoIter<FaceResult>>,
    opens: Arc<AtomicUsize>,
    closes: Arc<AtomicUsize>,
    preview: bool,
    frames: Arc<AtomicUsize>,
    /// Per-probe person results, consumed only while the detector is loaded.
    person_script: std::vec::IntoIter<Vec<PersonBox>>,
    person_loaded: Arc<AtomicBool>,
    person_boxes: Option<Vec<PersonBox>>,
}

impl FakeCamera {
    pub fn new(script: Vec<FaceResult>) -> Self {
        Self {
            script: Mutex::new(script.into_iter()),
            opens: Arc::new(AtomicUsize::new(0)),
            closes: Arc::new(AtomicUsize::new(0)),
            preview: false,
            frames: Arc::new(AtomicUsize::new(0)),
            person_script: Vec::new().into_iter(),
            person_loaded: Arc::new(AtomicBool::new(false)),
            person_boxes: None,
        }
    }
    /// Script what the person detector finds, one entry per probe made while
    /// it is loaded. Past the end it finds nobody.
    pub fn with_person(mut self, script: Vec<Vec<PersonBox>>) -> Self {
        self.person_script = script.into_iter();
        self
    }
    /// Whether the person detector is loaded.
    pub fn person_loaded(&self) -> Arc<AtomicBool> {
        self.person_loaded.clone()
    }
    /// How many preview frames have been handed out.
    pub fn frame_count(&self) -> Arc<AtomicUsize> {
        self.frames.clone()
    }
    pub fn open_count(&self) -> Arc<AtomicUsize> {
        self.opens.clone()
    }
    pub fn close_count(&self) -> Arc<AtomicUsize> {
        self.closes.clone()
    }
}

impl Camera for FakeCamera {
    fn open(&mut self) {
        self.opens.fetch_add(1, Ordering::Relaxed);
    }
    fn close(&mut self) {
        self.closes.fetch_add(1, Ordering::Relaxed);
    }
    fn probe(&mut self) -> FaceResult {
        self.person_boxes = self
            .person_loaded
            .load(Ordering::Relaxed)
            .then(|| self.person_script.next().unwrap_or_default());
        self.script
            .lock()
            .unwrap()
            .next()
            .unwrap_or(FaceResult::NoFace)
    }
    fn set_preview(&mut self, on: bool) {
        self.preview = on;
    }
    fn set_person_detector(&mut self, on: bool) {
        self.person_loaded.store(on, Ordering::Relaxed);
    }
    fn person_boxes(&self) -> Option<&[PersonBox]> {
        self.person_boxes.as_deref()
    }
    fn take_preview(&mut self) -> Option<PreviewFrame> {
        if !self.preview {
            return None;
        }
        self.frames.fetch_add(1, Ordering::Relaxed);
        // A 4x4 mid-grey frame with one face box half the frame high, so a
        // consumer can assert a ratio of 0.5 without a webcam.
        Some(PreviewFrame {
            width: 4,
            height: 4,
            luma: vec![128; 16],
            faces: vec![FaceBox {
                x: 1,
                y: 1,
                w: 2,
                h: 2,
            }],
            people: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Spec §2.1: the camera is shut unless it is needed, and a closed or
    // failed camera must never look like absence — that would make VISOR
    // blank the screen out from under someone whose webcam simply failed to
    // open. Neither test below opens a real camera, so both run in CI.

    #[test]
    fn a_failed_open_is_retried_only_once_its_wait_is_over() {
        let now = Instant::now();
        assert!(!retry_due(None, now), "nothing failed, nothing to retry");
        assert!(!retry_due(Some(now + OPEN_RETRY), now));
        assert!(retry_due(Some(now), now));
        assert!(retry_due(Some(now), now + Duration::from_secs(1)));
    }

    #[test]
    fn a_recent_sample_can_be_inferred_once_but_cannot_trigger_motion_twice() {
        let now = Instant::now();
        let mut latest = None;
        assert!(LatestFrame::accept(&mut latest, 1, now, true));
        assert!(!LatestFrame::accept(&mut latest, 1, now, true));
        assert!(LatestFrame::accept(&mut latest, 1, now, false));
        latest.as_mut().unwrap().inferred = true;
        assert!(!LatestFrame::accept(&mut latest, 1, now, false));
        assert!(LatestFrame::accept(&mut latest, 2, now, true));
        assert!(!LatestFrame::accept(
            &mut latest,
            2,
            now + MAX_SAMPLED_AGE + Duration::from_millis(1),
            false,
        ));
    }

    #[test]
    fn automatic_presence_waits_for_a_shared_reader_to_start() {
        let mut cam = WinRtCamera::new("");
        cam.shared_start = Some(Instant::now() + Duration::from_secs(5));
        assert_eq!(cam.probe_for_presence(), None);
        assert_eq!(cam.probe(), FaceResult::Unknown);
        cam.close();
        assert_eq!(cam.probe_for_presence(), Some(FaceResult::Unknown));
    }
    #[test]
    fn closing_cancels_a_pending_retry() {
        let mut cam = WinRtCamera::new("");
        cam.retry_at = Some(Instant::now());
        cam.close();
        assert!(
            cam.retry_at.is_none(),
            "a closed camera must never reopen itself"
        );
        assert_eq!(cam.status.get(), CaptureState::Closed);
    }

    #[test]
    fn probing_a_closed_camera_reports_unknown_not_absence() {
        let mut cam = WinRtCamera::new("");
        assert_eq!(
            cam.probe(),
            FaceResult::Unknown,
            "spec §2.1: a closed camera must never look like absence"
        );
        assert!(
            cam.probe_motion(Instant::now(), &mut |_| panic!(
                "a closed camera has no frame"
            ))
            .is_none()
        );
    }

    #[test]
    fn close_is_idempotent_and_safe_before_open() {
        let mut cam = WinRtCamera::new("");
        cam.close();
        cam.close();
        assert_eq!(cam.probe(), FaceResult::Unknown);
    }
}
