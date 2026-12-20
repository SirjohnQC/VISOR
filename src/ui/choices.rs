//! What the settings pages offer to choose from: the cameras, speakers and
//! monitors Windows reports. Asked once each time the window is opened, on
//! the pump thread, which owns the window.

use crate::ui::window::Choices;
use windows::Devices::Enumeration::{DeviceClass, DeviceInformation};

pub fn gather() -> Choices {
    Choices {
        cameras: cameras().unwrap_or_else(|e| {
            tracing::warn!(error = %e, "could not list cameras");
            Vec::new()
        }),
        speakers: speakers(),
        monitors: crate::actions::monitors::enumerate()
            .into_iter()
            .map(|m| m.description)
            .collect(),
    }
}

/// `(name, id)`. The id is what `camera.device` holds: it is the
/// `VideoDeviceId` the camera adapter opens.
fn cameras() -> windows::core::Result<Vec<(String, String)>> {
    let all = DeviceInformation::FindAllAsyncDeviceClass(DeviceClass::VideoCapture)?.get()?;
    let mut out = Vec::new();
    for d in &all {
        out.push((d.Name()?.to_string(), d.Id()?.to_string()));
    }
    Ok(out)
}

fn speakers() -> Vec<String> {
    // The audio endpoint list needs COM on this thread. A second
    // initialisation, in whatever mode, leaves it usable, so the result is
    // only logged.
    // SAFETY: initialises COM for this thread; never uninitialised, as the
    // pump thread lives as long as the process.
    let com = unsafe {
        windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
        )
    };
    tracing::debug!(hr = ?com, "COM for the speaker list");
    match crate::actions::chime::speakers() {
        Ok(list) => list.into_iter().map(|(name, _)| name).collect(),
        Err(e) => {
            tracing::warn!(error = %e, "could not list speakers");
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "asks Windows for real devices; run with --nocapture"]
    fn gathering_the_choices_is_quick() {
        let start = std::time::Instant::now();
        let c = super::gather();
        println!(
            "choices in {:.0} ms: {} cameras, {} speakers, {} monitors",
            start.elapsed().as_secs_f64() * 1000.0,
            c.cameras.len(),
            c.speakers.len(),
            c.monitors.len()
        );
    }
}
