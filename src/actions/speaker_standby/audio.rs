use crate::actions::chime::win::friendly_name;
use std::time::{Duration, Instant};
use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::{
    AudioSessionStateActive, DEVICE_STATE, DEVICE_STATE_ACTIVE, DEVICE_STATE_UNPLUGGED,
    IAudioSessionManager2, IMMDeviceEnumerator, MMDeviceEnumerator, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::core::Result;

const REFRESH: Duration = Duration::from_millis(250);

pub(super) struct OutputWatch {
    devices: IMMDeviceEnumerator,
    name: String,
    outputs: Vec<(IAudioMeterInformation, IAudioSessionManager2)>,
    found: bool,
    refresh_at: Instant,
}

impl OutputWatch {
    pub(super) fn new(name: &str) -> Result<Self> {
        Ok(Self {
            // The worker owns COM and samples all endpoints on its own thread.
            devices: unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? },
            name: name.trim().to_lowercase(),
            outputs: Vec::new(),
            found: false,
            refresh_at: Instant::now(),
        })
    }

    pub(super) fn quiet(&mut self, now: Instant) -> Result<bool> {
        if now >= self.refresh_at {
            self.refresh_at = now + REFRESH;
            self.refresh()?;
        }
        for (meter, manager) in &self.outputs {
            // An app with a running render stream can play between meter samples.
            unsafe {
                if meter.GetPeakValue()? > 0.0 {
                    return Ok(false);
                }
                let sessions = manager.GetSessionEnumerator()?;
                for index in 0..sessions.GetCount()? {
                    if sessions.GetSession(index)?.GetState()? == AudioSessionStateActive {
                        return Ok(false);
                    }
                }
            }
        }
        Ok(self.found)
    }

    /// Whether Windows lists a matching output, connected or not.
    pub(super) fn found(&self) -> bool {
        self.found
    }

    /// Whether a matching output is connected right now. For a Bluetooth
    /// speaker that means this PC holds the audio link.
    pub(super) fn connected(&self) -> bool {
        !self.outputs.is_empty()
    }

    fn refresh(&mut self) -> Result<()> {
        self.outputs.clear();
        self.found = false;
        unsafe {
            let mask = DEVICE_STATE(DEVICE_STATE_ACTIVE.0 | DEVICE_STATE_UNPLUGGED.0);
            let devices = self.devices.EnumAudioEndpoints(eRender, mask)?;
            for index in 0..devices.GetCount()? {
                let device = devices.Item(index)?;
                if !friendly_name(&device)?.to_lowercase().contains(&self.name) {
                    continue;
                }
                if device.GetState()? == DEVICE_STATE_ACTIVE {
                    self.outputs.push((
                        device.Activate(CLSCTX_ALL, None)?,
                        device.Activate(CLSCTX_ALL, None)?,
                    ));
                }
                self.found = true;
            }
        }
        Ok(())
    }
}
