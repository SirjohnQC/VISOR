//! The tuning window's wording: pure functions from state to sentences.

use super::*;

/// Name and sub-line for a state. Says the consequence, never the mechanism.
pub(super) fn state_copy(state: State, dim_level: u8) -> (&'static str, String) {
    match state {
        State::Active => ("Active", "Recent keyboard or mouse input.".into()),
        State::Watching => ("Watching", "Checking for presence.".into()),
        State::Dimmed => ("Dimmed", format!("Screen at {dim_level}%.")),
        State::Away => ("Away", "Screen black, panel still powered.".into()),
        State::Deep => ("Deep", "Monitor powered down.".into()),
        State::Paused => ("Paused", "Nothing will dim until you resume.".into()),
        State::Degraded => ("Degraded", "Camera failed \u{2014} dimming is off.".into()),
    }
}

/// The two lines the System tab shows under Display: which monitor, and how
/// VISOR dims it, in words rather than mechanism names.
pub(super) fn diagnostics(st: &WindowStatus) -> (String, String) {
    let monitor = if st.monitor.is_empty() {
        "Monitor: none found".to_string()
    } else {
        format!("Monitor: {}", st.monitor)
    };
    let how = if st.ddc && st.brightness_confirmed {
        format!("Dims by turning the backlight down to {}%.", st.dim_level)
    } else if st.ddc {
        "The monitor ignores brightness changes, so VISOR dims it with a dark overlay.".to_string()
    } else {
        "This monitor can't be dimmed directly, so VISOR covers it with a dark overlay.".to_string()
    };
    (monitor, how)
}
