//! The settings pages' model: every value the instrument face does not edit,
//! most as a C6 Choice, a row of 2–4 segments over a small set of sensible
//! values (design doc §4).
//!
//! Pure: no window. The pages, their layout and their hit-testing live in
//! `settings_draw`, which walks the tables here.
//!
//! A value the config holds that no segment offers lights no segment, and the
//! caption says what is in force. Clicking a lit segment does nothing; any
//! other click changes only that one field, so a hand-edited value elsewhere
//! in the file is never rewritten.

use super::Editable;
use crate::config::Config;
use std::time::Duration;

/// The window's pages. One is the instrument; the rest are reached by ghost
/// buttons in the footer, never by tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Instrument,
    Detection,
    Timing,
    DisplaySound,
}

impl Page {
    /// What the footer calls the page.
    pub fn title(self) -> &'static str {
        match self {
            Page::Instrument => "Tuning",
            Page::Detection => "Detection",
            Page::Timing => "Timing",
            Page::DisplaySound => "Display and sound",
        }
    }

    /// The page "More" goes to, if any.
    pub fn next(self) -> Option<Page> {
        match self {
            Page::Instrument => Some(Page::Detection),
            Page::Detection => Some(Page::Timing),
            Page::Timing => Some(Page::DisplaySound),
            Page::DisplaySound => None,
        }
    }

    /// The page "Back" goes to.
    pub fn back(self) -> Page {
        match self {
            Page::Instrument | Page::Detection => Page::Instrument,
            Page::Timing => Page::Detection,
            Page::DisplaySound => Page::Timing,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Detector,
    CameraDevice,
    SampleInterval,
    AwaySample,
    FaceConfirm,
    WakeConfirm,
    BriefWakeReturn,
    WakeProbation,
    Theme,
    LogLevel,
    Strategy,
    Targets,
    HoldAwake,
    ChimeEnabled,
    ChimeSpeaker,
    ChimeVolume,
    ConnectTimeout,
    Cooldown,
    SpeakerQuietPeriod,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Block {
    Section(&'static str),
    Row(Field),
    SpeakerAddress,
}

use Block::{Row, Section};
use Field::*;

pub const DETECTION: &[Block] = &[
    Section("D E T E C T I O N"),
    Row(Detector),
    Row(CameraDevice),
    Section("L O G"),
    Row(LogLevel),
];

pub const TIMING: &[Block] = &[
    Section("W A T C H I N G"),
    Row(SampleInterval),
    Row(AwaySample),
    Row(FaceConfirm),
    Section("W A K I N G"),
    Row(WakeConfirm),
    Row(BriefWakeReturn),
    Row(WakeProbation),
    Row(HoldAwake),
    Section("W I N D O W"),
    Row(Theme),
];

pub const DISPLAY_SOUND: &[Block] = &[
    Section("D I S P L A Y"),
    Row(Strategy),
    Row(Targets),
    Section("G R E E T I N G   C H I M E"),
    Row(ChimeEnabled),
    Row(ChimeSpeaker),
    Row(ChimeVolume),
    Row(ConnectTimeout),
    Row(Cooldown),
    Block::SpeakerAddress,
    Row(SpeakerQuietPeriod),
];

pub fn blocks(page: Page) -> &'static [Block] {
    match page {
        Page::Instrument => &[],
        Page::Detection => DETECTION,
        Page::Timing => TIMING,
        Page::DisplaySound => DISPLAY_SOUND,
    }
}

/// The blocks a page shows for this config: rows that do nothing in the
/// current mode are left out, and so is a section left with no rows.
pub fn visible_blocks(page: Page, cfg: &Config) -> Vec<Block> {
    let all = blocks(page);
    let mut out = Vec::new();
    for (i, b) in all.iter().enumerate() {
        match b {
            Row(f) if f.applies(cfg) => out.push(*b),
            Row(_) => {}
            Block::SpeakerAddress => out.push(*b),
            Section(_) => {
                let any = all[i + 1..]
                    .iter()
                    .take_while(|n| matches!(n, Row(_)))
                    .any(|n| matches!(n, Row(f) if f.applies(cfg)));
                if any {
                    out.push(*b);
                }
            }
        }
    }
    out
}

/// What Windows reports, which the window cannot find out by itself. Filled
/// by the pump when the window opens.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Choices {
    /// `(name, device id)`.
    pub cameras: Vec<(String, String)>,
    pub speakers: Vec<String>,
    pub monitors: Vec<String>,
}

/// A segment row holds at most four options, so a device list offers the
/// default and the first three devices.
const DEVICES: usize = 3;

const DETECTORS: [&str; 3] = ["face", "person", "both"];
const THEMES: [&str; 3] = ["dark", "light", "oled"];
const LEVELS: [&str; 4] = ["error", "warn", "info", "debug"];
const STRATEGIES: [&str; 4] = ["auto", "ddc", "overlay", "broadcast"];
const SAMPLE_SECS: [f32; 4] = [1.0, 2.0, 3.0, 5.0];
const AWAY_SECS: [f32; 4] = [1.0, 2.0, 5.0, 10.0];
const CONFIRMS: [u8; 4] = [1, 2, 3, 4];
const PROBATION_SECS: [f32; 4] = [5.0, 10.0, 20.0, 30.0];
const VOLUMES: [u8; 4] = [20, 40, 60, 80];
const CONNECT_SECS: [f32; 4] = [5.0, 10.0, 20.0, 30.0];
const COOLDOWN_SECS: [f32; 4] = [60.0, 300.0, 900.0, 1800.0];
const QUIET_SECS: [f32; 4] = [60.0, 300.0, 900.0, 1800.0];

/// Exact match, not nearest: a hand-edited value the row does not offer must
/// light nothing rather than claim its neighbour.
fn index_secs(list: &[f32], d: Duration) -> Option<usize> {
    list.iter()
        .position(|&c| (c - d.as_secs_f32()).abs() < 0.05)
}

fn secs(v: f32) -> String {
    super::timing_text(v)
}

/// A device name short enough for a segment: the part in brackets if there
/// is one ("Speaker (Mu-so BT 62EA)" is the Mu-so), cut to `room` characters.
pub fn short_name(name: &str, room: usize) -> String {
    let inner = match (name.find('('), name.rfind(')')) {
        (Some(a), Some(b)) if b > a + 1 => &name[a + 1..b],
        _ => name,
    };
    let inner = inner.trim();
    if inner.chars().count() <= room {
        inner.to_string()
    } else {
        let cut: String = inner.chars().take(room.saturating_sub(1)).collect();
        format!("{}\u{2026}", cut.trim_end())
    }
}

/// The values a device row offers: the default (`""`) first, then devices.
fn device_values(field: Field, ch: &Choices) -> Vec<String> {
    let devices: Vec<String> = match field {
        CameraDevice => ch.cameras.iter().map(|(_, id)| id.clone()).collect(),
        Targets => ch.monitors.clone(),
        _ => ch.speakers.clone(),
    };
    std::iter::once(String::new())
        .chain(devices.into_iter().take(DEVICES))
        .collect()
}

/// A device id or name as the user would recognise it.
fn device_name(field: Field, ch: &Choices, value: &str) -> String {
    match field {
        CameraDevice => ch
            .cameras
            .iter()
            .find(|(_, id)| id == value)
            .map_or_else(|| value.to_string(), |(n, _)| n.clone()),
        _ => value.to_string(),
    }
}

impl Field {
    /// What the row asks, in the user's words.
    pub fn label(self) -> &'static str {
        match self {
            Detector => "Who counts as here",
            CameraDevice => "Camera",
            SampleInterval => "Baseline presence checks while lit or dim",
            AwaySample => "Baseline presence checks while black or asleep",
            FaceConfirm => "Consecutive sightings to count as present",
            WakeConfirm => "Consecutive sightings to wake the screen",
            BriefWakeReturn => "Go back to sleep after a brief sighting",
            WakeProbation => "Time to confirm presence after waking",
            Theme => "Theme",
            LogLevel => "Log detail",
            Strategy => "How to switch the screen off",
            Targets => "Monitors to control",
            HoldAwake => "Keep Windows awake while you are there",
            ChimeEnabled => "Chime when you come back",
            ChimeSpeaker => "Speaker",
            ChimeVolume => "Chime volume",
            ConnectTimeout => "Wait for a Bluetooth speaker",
            Cooldown => "Least time between chimes",
            SpeakerQuietPeriod => "Speaker standby after",
        }
    }

    /// The row's permanent one-line consequence. Not a tooltip: the design
    /// forbids hover explanations.
    fn base_caption(self, cfg: &Config) -> &'static str {
        match self {
            Detector => match cfg.presence.detector.as_str() {
                "person" => "A body at the desk keeps the screen on, face or not.",
                "both" => "Faces decide; the person detector only logs.",
                _ => "Only a face keeps the screen on.",
            },
            CameraDevice => "Takes effect when VISOR restarts.",
            SampleInterval => "Motion can trigger an earlier presence check.",
            AwaySample => "Motion can speed up checks. Empty scenes can double the wait.",
            FaceConfirm => "Keeps the screen on and confirms presence after a wake.",
            WakeConfirm => "Windows input wakes the screen immediately.",
            BriefWakeReturn => "Off uses the normal dim and sleep timers after a camera wake.",
            WakeProbation => "If unconfirmed, the screen returns to dim, black, or sleep.",
            Theme => "OLED is a true black ground \u{2014} it haloes on an LCD.",
            LogLevel => {
                "High also saves wake images and the key or mouse action that woke the screen."
            }
            Strategy if cfg.display.strategy == "ddc" => {
                "Only if your monitor wakes from it; see README."
            }
            Strategy => "Auto picks per monitor. Force one only if auto is wrong.",
            Targets => "Which screens VISOR dims and switches off.",
            HoldAwake => "Windows will not sleep or lock while you are seen.",
            ChimeEnabled => "Two soft notes when a powered-off screen sees you.",
            ChimeSpeaker => "A paired Bluetooth speaker is asked to connect first.",
            ChimeVolume => "On top of the speaker's own volume.",
            ConnectTimeout => "How long to wait before giving up on it.",
            Cooldown => "At most one chime in this long.",
            SpeakerQuietPeriod => "Quiet time after the display sleeps.",
        }
    }

    /// Whether the row does anything with the config as it is. Rows that do
    /// not are left off the page.
    pub fn applies(self, cfg: &Config) -> bool {
        let p = &cfg.presence;
        match self {
            WakeProbation => p.confirm_wakes,
            ChimeSpeaker | ChimeVolume | ConnectTimeout | Cooldown => cfg.chime.enabled,
            // Only does anything once a Mu-so address is configured.
            SpeakerQuietPeriod => cfg.speaker_standby.effective().is_some(),
            _ => true,
        }
    }

    /// The segment labels.
    pub fn options(self, ch: &Choices) -> Vec<String> {
        let fixed = |l: &[&str]| l.iter().map(|s| s.to_string()).collect();
        let secs_all = |l: &[f32]| l.iter().map(|&v| secs(v)).collect();
        match self {
            Detector => fixed(&["Face", "Person", "Both"]),
            BriefWakeReturn | HoldAwake | ChimeEnabled => fixed(&["Off", "On"]),
            SampleInterval => secs_all(&SAMPLE_SECS),
            AwaySample => secs_all(&AWAY_SECS),
            FaceConfirm | WakeConfirm => CONFIRMS.iter().map(|c| c.to_string()).collect(),
            WakeProbation => secs_all(&PROBATION_SECS),
            Theme => fixed(&["Dark", "Light", "OLED"]),
            LogLevel => fixed(&["Errors", "Warnings", "Normal", "High"]),
            Strategy => fixed(&["Auto", "DDC", "Overlay", "Broadcast"]),
            ChimeVolume => VOLUMES.iter().map(|v| format!("{v}%")).collect(),
            ConnectTimeout => secs_all(&CONNECT_SECS),
            Cooldown => secs_all(&COOLDOWN_SECS),
            SpeakerQuietPeriod => secs_all(&QUIET_SECS),
            CameraDevice | Targets | ChimeSpeaker => {
                let values = device_values(self, ch);
                let room = [26, 26, 18, 13][values.len().min(4) - 1];
                values
                    .iter()
                    .map(|v| match (v.is_empty(), self) {
                        (true, Targets) => "All".to_string(),
                        (true, _) => "Default".to_string(),
                        (false, _) => short_name(&device_name(self, ch, v), room),
                    })
                    .collect()
            }
        }
    }

    /// Which segment is lit, or `None` when the config holds a value the row
    /// does not offer.
    pub fn selected(self, cfg: &Config, ch: &Choices) -> Option<usize> {
        let p = &cfg.presence;
        let find = |l: &[&str], v: &str| l.iter().position(|x| *x == v);
        match self {
            Detector => find(&DETECTORS, &p.detector),
            BriefWakeReturn => Some(p.confirm_wakes as usize),
            HoldAwake => Some(cfg.display.hold_awake_while_present as usize),
            ChimeEnabled => Some(cfg.chime.enabled as usize),
            SampleInterval => index_secs(&SAMPLE_SECS, p.sample_interval),
            AwaySample => index_secs(&AWAY_SECS, p.away_sample),
            FaceConfirm => CONFIRMS.iter().position(|&c| c == p.face_confirm),
            WakeConfirm => CONFIRMS.iter().position(|&c| c == p.wake_confirm),
            WakeProbation => index_secs(&PROBATION_SECS, p.wake_probation),
            Theme => find(&THEMES, &cfg.ui.theme),
            LogLevel => find(&LEVELS, &cfg.log.level),
            Strategy => find(&STRATEGIES, &cfg.display.strategy),
            ChimeVolume => VOLUMES.iter().position(|&v| v == cfg.chime.volume),
            ConnectTimeout => index_secs(&CONNECT_SECS, cfg.chime.connect_timeout),
            Cooldown => index_secs(&COOLDOWN_SECS, cfg.chime.cooldown),
            SpeakerQuietPeriod => index_secs(&QUIET_SECS, cfg.speaker_standby.quiet_period),
            CameraDevice => device_values(self, ch)
                .iter()
                .position(|v| *v == cfg.camera.device),
            Targets => match cfg.display.targets.as_slice() {
                [] => Some(0),
                [one] => device_values(self, ch).iter().position(|v| v == one),
                _ => None,
            },
            ChimeSpeaker => device_values(self, ch)
                .iter()
                .position(|v| *v == cfg.chime.speaker),
        }
    }

    /// What the config holds, for a row that lights nothing.
    pub fn current(self, cfg: &Config, ch: &Choices) -> String {
        let p = &cfg.presence;
        match self {
            Detector => p.detector.clone(),
            SampleInterval => secs(p.sample_interval.as_secs_f32()),
            AwaySample => secs(p.away_sample.as_secs_f32()),
            FaceConfirm => p.face_confirm.to_string(),
            WakeConfirm => p.wake_confirm.to_string(),
            WakeProbation => secs(p.wake_probation.as_secs_f32()),
            Theme => cfg.ui.theme.clone(),
            LogLevel => cfg.log.level.clone(),
            Strategy => cfg.display.strategy.clone(),
            ChimeVolume => format!("{}%", cfg.chime.volume),
            ConnectTimeout => secs(cfg.chime.connect_timeout.as_secs_f32()),
            Cooldown => secs(cfg.chime.cooldown.as_secs_f32()),
            SpeakerQuietPeriod => secs(cfg.speaker_standby.quiet_period.as_secs_f32()),
            CameraDevice => device_name(self, ch, &cfg.camera.device),
            Targets => cfg.display.targets.join(", "),
            ChimeSpeaker => cfg.chime.speaker.clone(),
            BriefWakeReturn | HoldAwake | ChimeEnabled => String::new(),
        }
    }

    /// The caption as drawn: the consequence, plus what is in force when no
    /// segment says it.
    pub fn caption(self, cfg: &Config, ch: &Choices) -> String {
        let base = self.base_caption(cfg);
        match self.selected(cfg, ch) {
            Some(_) => base.to_string(),
            None => format!("Config says {}. {base}", self.current(cfg, ch)),
        }
    }

    /// Apply a click on segment `i`. An index the row does not have is
    /// ignored rather than clamped, so a hit-test bug shows up in a test.
    pub fn choose(self, cfg: &mut Config, ch: &Choices, i: usize) {
        let dur = |l: &[f32], d: &mut Duration| {
            if let Some(&v) = l.get(i) {
                *d = Duration::from_secs_f32(v);
            }
        };
        let text = |l: &[&str], s: &mut String| {
            if let Some(v) = l.get(i) {
                *s = v.to_string();
            }
        };
        let p = &mut cfg.presence;
        match self {
            Detector => text(&DETECTORS, &mut p.detector),
            BriefWakeReturn if i < 2 => p.confirm_wakes = i == 1,
            HoldAwake if i < 2 => cfg.display.hold_awake_while_present = i == 1,
            ChimeEnabled if i < 2 => cfg.chime.enabled = i == 1,
            BriefWakeReturn | HoldAwake | ChimeEnabled => {}
            SampleInterval => dur(&SAMPLE_SECS, &mut p.sample_interval),
            AwaySample => dur(&AWAY_SECS, &mut p.away_sample),
            FaceConfirm => {
                if let Some(&v) = CONFIRMS.get(i) {
                    p.face_confirm = v;
                }
            }
            WakeConfirm => {
                if let Some(&v) = CONFIRMS.get(i) {
                    p.wake_confirm = v;
                }
            }
            WakeProbation => dur(&PROBATION_SECS, &mut p.wake_probation),
            Theme => text(&THEMES, &mut cfg.ui.theme),
            LogLevel => text(&LEVELS, &mut cfg.log.level),
            Strategy => text(&STRATEGIES, &mut cfg.display.strategy),
            ChimeVolume => {
                if let Some(&v) = VOLUMES.get(i) {
                    cfg.chime.volume = v;
                }
            }
            ConnectTimeout => dur(&CONNECT_SECS, &mut cfg.chime.connect_timeout),
            Cooldown => dur(&COOLDOWN_SECS, &mut cfg.chime.cooldown),
            SpeakerQuietPeriod => dur(&QUIET_SECS, &mut cfg.speaker_standby.quiet_period),
            CameraDevice | Targets | ChimeSpeaker => {
                let Some(v) = device_values(self, ch).get(i).cloned() else {
                    return;
                };
                match self {
                    CameraDevice => cfg.camera.device = v,
                    Targets if v.is_empty() => cfg.display.targets = Vec::new(),
                    Targets => cfg.display.targets = vec![v],
                    _ => cfg.chime.speaker = v,
                }
            }
        }
    }
}

/// The settings pages' working copy of the config, and what became of the
/// last change.
#[derive(Debug, Clone)]
pub struct SettingsState {
    pub page: Page,
    pub draft: Config,
    pub choices: Choices,
    /// A valid change the pump has not saved yet.
    pub dirty: bool,
    /// Why the last change or save was refused, shown in the footer.
    pub error: Option<String>,
}

impl SettingsState {
    pub fn new() -> Self {
        Self {
            page: Page::Instrument,
            draft: Config::default(),
            choices: Choices::default(),
            dirty: false,
            error: None,
        }
    }

    /// Follow the config on disk, unless there is a change waiting to be saved.
    /// Returns whether anything changed.
    pub fn follow(&mut self, cfg: &Config) -> bool {
        if self.dirty || self.draft == *cfg {
            return false;
        }
        self.draft = cfg.clone();
        true
    }

    /// Apply a click on segment `i`, keeping the result only if it validates.
    /// The lit segment does nothing.
    pub fn choose(&mut self, field: Field, i: usize) {
        if !field.applies(&self.draft) || field.selected(&self.draft, &self.choices) == Some(i) {
            return;
        }
        let mut next = self.draft.clone();
        field.choose(&mut next, &self.choices, i);
        if let Err(error) = self.accept(next) {
            self.error = Some(error);
        }
    }

    pub(super) fn set_speaker_address(&mut self, input: &str) -> Result<(), String> {
        let address = input.trim();
        let mut next = self.draft.clone();
        next.speaker_standby.mu_so_address = address.to_owned();
        if !address.is_empty() && next.speaker_standby.effective().is_none() {
            return Err("Enter a valid IPv4 address.".into());
        }
        self.accept(next)
    }

    fn accept(&mut self, next: Config) -> Result<(), String> {
        if next == self.draft {
            return Ok(());
        }
        next.validate().map_err(|e| e.to_string())?;
        self.draft = next;
        self.dirty = true;
        self.error = None;
        Ok(())
    }
}

/// Copy the settings pages' fields from `draft` into `cfg`, leaving the
/// instrument's values to the instrument.
pub fn apply_settings(cfg: &mut Config, draft: &Config) {
    let (p, d) = (&mut cfg.presence, &draft.presence);
    p.sample_interval = d.sample_interval;
    p.away_sample = d.away_sample;
    p.face_confirm = d.face_confirm;
    p.wake_confirm = d.wake_confirm;
    p.confirm_wakes = d.confirm_wakes;
    p.wake_probation = d.wake_probation;
    p.detector = d.detector.clone();
    cfg.camera = draft.camera.clone();
    cfg.display.targets = draft.display.targets.clone();
    cfg.display.strategy = draft.display.strategy.clone();
    cfg.display.hold_awake_while_present = draft.display.hold_awake_while_present;
    cfg.ui = draft.ui.clone();
    cfg.chime = draft.chime.clone();
    cfg.speaker_standby.mu_so_address = draft.speaker_standby.mu_so_address.clone();
    cfg.speaker_standby.quiet_period = draft.speaker_standby.quiet_period;
    cfg.log = draft.log.clone();
}

/// Copy the instrument's edits into `cfg`, touching only the values that
/// differ from it. A duration goes through `f32` seconds on its way to the
/// window, so writing an unchanged one back could turn a hand-edited
/// "19m 40s" into a value a few nanoseconds off.
///
/// A dragged duration is quantised on its way to the file (visor-v1,
/// ebcb972): the rail is continuous, and `Duration::from_secs_f32` would
/// otherwise write `dim_after = "8s 483ms 894us 348ns"`, which is a real line
/// from the owner's config. Only the values that moved are rounded; one that
/// did not move keeps its exact value unless rounding a neighbour would
/// collide with it, in which case it is pushed one step, so the save cannot
/// fail validation.
pub fn apply_edits(cfg: &mut Config, e: &Editable) {
    use crate::ui::controls::{quantise_seconds, step_at};
    let p = &mut cfg.presence;
    let moved = |d: Duration, v: f32| (d.as_secs_f32() - v).abs() > 1e-3;
    let pick = |d: Duration, v: f32| {
        if moved(d, v) {
            quantise_seconds(v)
        } else {
            d.as_secs_f32()
        }
    };
    // Quantised values can collide: the drag clamp guarantees only 5 s between
    // neighbours, but above two minutes the step is 15 s, so 925 and 930 both
    // land on 930 and `Config::validate` refuses a write the window still
    // shows as saved.
    let dim = pick(p.dim_after, e.dim_after);
    let mut away = pick(p.away_after, e.away_after);
    if away <= dim {
        away = dim + step_at(dim);
    }
    let mut deep = pick(p.deep_after, e.deep_after);
    if deep <= away {
        deep = away + step_at(away);
    }
    let set = |d: &mut Duration, v: f32| {
        if moved(*d, v) {
            *d = Duration::from_secs_f32(v);
        }
    };
    if (p.min_face_ratio - e.threshold).abs() > 1e-6 {
        p.min_face_ratio = e.threshold;
    }
    let idle = pick(p.idle_grace, e.idle_grace);
    set(&mut p.idle_grace, idle);
    set(&mut p.dim_after, dim);
    set(&mut p.away_after, away);
    set(&mut p.deep_after, deep);
    // The person rules: exact comparison, so a hand-edited 0.699999988 that
    // shows as 70% is written back only when its rail is actually dragged.
    if p.person_min_area != e.person_min_area {
        p.person_min_area = e.person_min_area;
    }
    if p.person_min_score != e.person_min_score {
        p.person_min_score = e.person_min_score;
    }
    if p.person_min_edge_width != e.person_min_edge_width {
        p.person_min_edge_width = e.person_min_edge_width;
    }
    cfg.display.dim_level = e.dim_level;
}

#[cfg(test)]
#[path = "settings_tests.rs"]
pub(super) mod tests;
