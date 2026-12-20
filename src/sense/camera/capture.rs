use super::frame_events::MotionStream;
use super::{Camera, CaptureState, OPEN_RETRY, WinRtCamera};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Foundation::TypedEventHandler;
use windows::Media::Capture::Frames::{
    MediaFrameArrivedEventArgs, MediaFrameReader, MediaFrameReaderAcquisitionMode,
    MediaFrameReaderStartStatus, MediaFrameSource, MediaFrameSourceKind,
};
use windows::Media::Capture::{
    MediaCapture, MediaCaptureInitializationSettings, MediaCaptureMemoryPreference,
    MediaCaptureSharingMode, StreamingCaptureMode,
};
use windows::Win32::Foundation::E_FAIL;
use windows::core::HSTRING;

const SHARED_START_WAIT: Duration = Duration::from_millis(1500);

impl WinRtCamera {
    pub(super) fn frame_missing(&mut self) {
        let now = Instant::now();
        if self.shared_start.is_some_and(|deadline| now >= deadline) {
            tracing::info!("shared camera produced no frames; trying exclusive capture");
            self.close();
            self.open_stream(false);
        }
    }

    pub(super) fn open_stream(&mut self, try_shared: bool) {
        self.status.set(CaptureState::Starting);
        let start = if try_shared {
            self.try_open(MediaCaptureSharingMode::SharedReadOnly)
                .or_else(|error| {
                    tracing::debug!(%error, "shared camera start failed; trying exclusive capture");
                    self.try_open(MediaCaptureSharingMode::ExclusiveControl)
                })
        } else {
            self.try_open(MediaCaptureSharingMode::ExclusiveControl)
        };
        match start {
            Ok(()) => {
                self.retry_at = None;
                self.status.set(CaptureState::Streaming);
                tracing::info!("camera stream started");
            }
            Err(e) => {
                tracing::warn!(error = %e, "camera open failed; will retry");
                self.close();
                self.status.set(CaptureState::Unavailable);
                // After `close`, which clears it: the camera is still wanted.
                self.retry_at = Some(Instant::now() + OPEN_RETRY);
            }
        }
    }

    /// All the fallible setup in one place so `open` can swallow errors and
    /// leave the camera closed -- `probe` then reports `Unknown` (spec §2.1,
    /// §4.7). Nothing here is hard-coded that the platform can tell us
    /// instead: the frame source is selected by kind because Windows Hello
    /// hardware can list a non-colour source first.
    pub(super) fn initialize_capture(
        device: &HSTRING,
        sharing: MediaCaptureSharingMode,
    ) -> windows::core::Result<MediaCapture> {
        let capture = MediaCapture::new()?;
        let settings = MediaCaptureInitializationSettings::new()?;
        settings.SetStreamingCaptureMode(StreamingCaptureMode::Video)?;
        settings.SetMemoryPreference(MediaCaptureMemoryPreference::Cpu)?;
        settings.SetSharingMode(sharing)?;
        if !device.is_empty() {
            settings.SetVideoDeviceId(device)?;
        }
        capture.InitializeWithSettingsAsync(&settings)?.get()?;
        Ok(capture)
    }

    fn start_reader(capture: &MediaCapture) -> windows::core::Result<MediaFrameReader> {
        // Ruling F11: pick a colour source. `FrameSources()` can list an
        // infrared or depth stream first on Windows Hello hardware, and face
        // detection on those silently misbehaves.
        let mut colour: Option<MediaFrameSource> = None;
        for kv in &capture.FrameSources()? {
            let source = kv.Value()?;
            if source.Info()?.SourceKind()? == MediaFrameSourceKind::Color {
                colour = Some(source);
                break;
            }
        }
        let Some(source) = colour else {
            return Err(windows::core::Error::new(
                E_FAIL,
                "no colour frame source on this camera",
            ));
        };

        let reader = capture.CreateFrameReaderAsync(&source)?.get()?;
        if let Err(error) = reader.SetAcquisitionMode(MediaFrameReaderAcquisitionMode::Realtime) {
            tracing::debug!(%error, "camera reader kept its default acquisition mode");
        }
        let status = reader.StartAsync()?.get()?;
        if status != MediaFrameReaderStartStatus::Success {
            return Err(windows::core::Error::new(
                E_FAIL,
                format!("camera frame reader start: {status:?}"),
            ));
        }
        Ok(reader)
    }

    fn try_open(&mut self, sharing: MediaCaptureSharingMode) -> windows::core::Result<()> {
        let capture = Self::initialize_capture(&HSTRING::from(&self.device), sharing)?;
        let reader = match Self::start_reader(&capture) {
            Ok(reader) => reader,
            Err(error) => {
                // Dropping a MediaCapture does not release the camera; without
                // this the exclusive fallback or the next retry finds it held.
                if let Err(close_error) = capture.Close() {
                    tracing::warn!(%close_error, "camera close failed after a failed open");
                }
                return Err(error);
            }
        };

        if let Some(notify) = self.frame_notifier.clone() {
            let stream = Arc::new(Mutex::new(MotionStream::new(!self.preview)));
            let callback_stream = Arc::clone(&stream);
            let handler = TypedEventHandler::<MediaFrameReader, MediaFrameArrivedEventArgs>::new(
                move |reader, _| {
                    let published = reader.as_ref().is_some_and(|reader| {
                        callback_stream
                            .lock()
                            .unwrap()
                            .receive(reader, Instant::now())
                    });
                    if published {
                        notify();
                    }
                    Ok(())
                },
            );
            match reader.FrameArrived(&handler) {
                Ok(token) => {
                    self.frame_event = Some(token);
                    self.motion_stream = Some(stream);
                }
                Err(error) => tracing::warn!(%error, "camera frame notifications unavailable"),
            }
        }
        self.shared_start = (sharing == MediaCaptureSharingMode::SharedReadOnly)
            .then(|| Instant::now() + SHARED_START_WAIT);
        self.capture = Some(capture);
        self.reader = Some(reader);
        Ok(())
    }
}
