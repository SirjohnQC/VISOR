use super::text_edit::EditTarget;
use super::{CONTENT_R, Editable, MARGIN, TuningWindow, hit};
use crate::config::{Config, PresenceConfig};
use crate::ui::window::settings::Page;
use std::time::Duration;

#[derive(Clone, Copy)]
pub(super) enum TimingField {
    Camera,
    Dim,
    Black,
    PowerOff,
}

impl TimingField {
    pub(super) const ALL: [Self; 4] = [Self::Camera, Self::Dim, Self::Black, Self::PowerOff];

    pub(super) fn bounds(self) -> (f32, f32, f32, f32) {
        let width = (CONTENT_R - MARGIN) / Self::ALL.len() as f32;
        let left = MARGIN + self as usize as f32 * width;
        (left, 523.0, left + width, 542.0)
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Camera => "Camera opens",
            Self::Dim => "Dim",
            Self::Black => "Black",
            Self::PowerOff => "Power off",
        }
    }

    pub(super) fn prefix(self) -> &'static str {
        if matches!(self, Self::Camera) {
            ""
        } else {
            "+"
        }
    }

    pub(super) fn seconds(self, edits: Editable) -> f32 {
        match self {
            Self::Camera => edits.idle_grace,
            Self::Dim => edits.dim_after,
            Self::Black => edits.away_after,
            Self::PowerOff => edits.deep_after,
        }
    }

    fn duration(self, presence: &mut PresenceConfig) -> &mut Duration {
        match self {
            Self::Camera => &mut presence.idle_grace,
            Self::Dim => &mut presence.dim_after,
            Self::Black => &mut presence.away_after,
            Self::PowerOff => &mut presence.deep_after,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct TimingEdit {
    field: TimingField,
    value: Duration,
}

impl TimingEdit {
    pub(crate) fn apply(self, cfg: &mut Config) {
        *self.field.duration(&mut cfg.presence) = self.value;
    }
}

impl TuningWindow {
    pub(super) fn edit_timing_at(&self, x: f32, y: f32) -> bool {
        if self.page() != Page::Instrument {
            return false;
        }
        let Some(field) = TimingField::ALL.into_iter().find(|f| hit(f.bounds(), x, y)) else {
            return false;
        };
        let (left, top, right, bottom) = field.bounds();
        let current = *field.duration(&mut self.timing_config().presence);
        self.open_text_editor(
            EditTarget::Timing(field),
            (left, top, right - 4.0, bottom),
            &humantime::format_duration(whole_seconds(current)).to_string(),
        );
        true
    }

    fn timing_config(&self) -> Config {
        let mut cfg = self.settings.borrow().draft.clone();
        if self.dirty.get() {
            super::apply_edits(&mut cfg, &self.edits.get());
        }
        for edit in self.timing_edits.borrow().iter() {
            edit.apply(&mut cfg);
        }
        cfg
    }

    pub(super) fn queue_timing_edit(
        &self,
        field: TimingField,
        text: &str,
    ) -> Result<(), &'static str> {
        let value = parse_time(text).ok_or("Use a time like 2m30s.")?;
        let mut cfg = self.timing_config();
        if *field.duration(&mut cfg.presence) == value {
            return Ok(());
        }
        let edit = TimingEdit { field, value };
        edit.apply(&mut cfg);
        if cfg.validate().is_err() {
            return Err("Use Dim < Black < Power off.");
        }
        self.timing_edits.borrow_mut().push(edit);
        Ok(())
    }

    pub(crate) fn take_timing_edits(&self) -> Vec<TimingEdit> {
        self.timing_edits.take()
    }
}

fn whole_seconds(value: Duration) -> Duration {
    let round_up = u64::from(value.subsec_millis() >= 500);
    Duration::from_secs(value.as_secs().saturating_add(round_up).max(1))
}

fn parse_time(input: &str) -> Option<Duration> {
    let input = input.trim();
    let value = if input.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        humantime::parse_duration(&format!("{input}s"))
    } else {
        humantime::parse_duration(input)
    };
    value.ok().filter(|d| !d.is_zero()).map(whole_seconds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timing_input_accepts_compound_durations_and_bare_seconds() {
        for input in ["2m30s", " 2m 30s ", "150"] {
            assert_eq!(parse_time(input), Some(Duration::from_secs(150)));
        }
        for input in ["", "0s", "-15", "later"] {
            assert_eq!(parse_time(input), None);
        }
    }

    #[test]
    fn fractional_times_round_to_whole_seconds_with_a_one_second_minimum() {
        for (input, seconds) in [("200ms", 1), ("1.25", 1), ("1.5s", 2)] {
            assert_eq!(parse_time(input), Some(Duration::from_secs(seconds)));
        }
    }
}
