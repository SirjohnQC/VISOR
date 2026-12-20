//! What the pump tells the window about the rest of VISOR, and what the
//! window hands back: plain data, no window.

use crate::config::Config;
use crate::core::types::State;
use crate::sense::camera::CaptureState;

/// What the window is told about the rest of VISOR each tick.
///
/// The window derives nothing it can be handed: the threshold and the state
/// come from the same config and machine everything else uses, so the number
/// on screen cannot drift from the number being acted on.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowStatus {
    pub state: State,
    pub capture: CaptureState,
    pub threshold: f32,
    pub dim_level: u8,
    pub monitor: String,
    pub ddc: bool,
    pub brightness_confirmed: bool,
    pub idle_grace: f32,
    pub dim_after: f32,
    pub away_after: f32,
    pub deep_after: f32,
    /// `presence.detector`: which sensitivity control the window shows.
    pub detector: String,
    pub person_min_area: f32,
    pub person_min_score: f32,
    pub person_min_edge_width: f32,
}

impl Default for WindowStatus {
    fn default() -> Self {
        Self {
            state: State::Active,
            capture: CaptureState::Closed,
            threshold: 0.15,
            dim_level: 20,
            monitor: String::new(),
            ddc: false,
            brightness_confirmed: false,
            idle_grace: 30.0,
            dim_after: 20.0,
            away_after: 45.0,
            deep_after: 900.0,
            detector: "face".to_string(),
            person_min_area: 0.2,
            person_min_score: 0.35,
            person_min_edge_width: 0.25,
        }
    }
}

/// The values the window edits, in the units the axes work in: a ratio, a
/// percentage, four durations in seconds, and the person detector's desk
/// threshold.
///
/// Held separately from [`WindowStatus`] because these are what the user is
/// currently dragging, and a status push arriving mid-drag must not yank the
/// handle out from under them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Editable {
    pub threshold: f32,
    pub dim_level: u8,
    pub idle_grace: f32,
    pub dim_after: f32,
    pub away_after: f32,
    pub deep_after: f32,
    pub person_min_area: f32,
    pub person_min_score: f32,
    pub person_min_edge_width: f32,
}

impl WindowStatus {
    /// What the window starts editing from.
    pub fn edits(&self) -> Editable {
        Editable {
            threshold: self.threshold,
            dim_level: self.dim_level,
            idle_grace: self.idle_grace,
            dim_after: self.dim_after,
            away_after: self.away_after,
            deep_after: self.deep_after,
            person_min_area: self.person_min_area,
            person_min_score: self.person_min_score,
            person_min_edge_width: self.person_min_edge_width,
        }
    }
}

/// The parts of [`WindowStatus`] that come from the config; the rest
/// (state, camera, monitor) is left at its default for the caller to fill.
pub fn status_of(cfg: &Config) -> WindowStatus {
    let p = &cfg.presence;
    WindowStatus {
        threshold: p.min_face_ratio,
        dim_level: cfg.display.dim_level,
        idle_grace: p.idle_grace.as_secs_f32(),
        dim_after: p.dim_after.as_secs_f32(),
        away_after: p.away_after.as_secs_f32(),
        deep_after: p.deep_after.as_secs_f32(),
        detector: p.detector.clone(),
        person_min_area: p.person_min_area,
        person_min_score: p.person_min_score,
        person_min_edge_width: p.person_min_edge_width,
        ..WindowStatus::default()
    }
}
