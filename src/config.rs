use crate::error::{Result, VisorError};
use crate::sense::person::DeskRule;
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub presence: PresenceConfig,
    pub camera: CameraConfig,
    pub display: DisplayConfig,
    pub ui: UiConfig,
    pub chime: ChimeConfig,
    pub speaker_standby: SpeakerStandbyConfig,
    pub log: LogConfig,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SpeakerStandbyConfig {
    pub mu_so_address: String,
    pub windows_output: String,
    #[serde(with = "humantime_serde")]
    pub quiet_period: Duration,
}

impl Default for SpeakerStandbyConfig {
    fn default() -> Self {
        Self {
            mu_so_address: String::new(),
            windows_output: "Mu-so".into(),
            quiet_period: Duration::from_secs(300),
        }
    }
}

impl SpeakerStandbyConfig {
    pub fn effective(&self) -> Option<Ipv4Addr> {
        self.mu_so_address.trim().parse().ok()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PresenceConfig {
    #[serde(with = "humantime_serde")]
    pub idle_grace: Duration,
    #[serde(with = "humantime_serde")]
    pub sample_interval: Duration,
    #[serde(with = "humantime_serde")]
    pub dim_after: Duration,
    #[serde(with = "humantime_serde")]
    pub away_after: Duration,
    #[serde(with = "humantime_serde")]
    pub deep_after: Duration,
    #[serde(with = "humantime_serde")]
    pub away_sample: Duration,
    pub face_confirm: u8,
    pub wake_confirm: u8,
    #[serde(with = "humantime_serde")]
    pub wake_probation: Duration,
    pub min_face_ratio: f32,
    /// `body_wake`, `body_min_area` and `body_probation` set the motion
    /// arrival detector, which was removed: lighting changes woke the screen,
    /// and the person detector does its job. A config written before then
    /// still has them, so they are read and ignored rather than failing the
    /// whole file (`deny_unknown_fields`), and never written back.
    #[serde(default, skip_serializing, rename = "body_wake")]
    pub removed_body_wake: Option<toml::Value>,
    #[serde(default, skip_serializing, rename = "body_min_area")]
    pub removed_body_min_area: Option<toml::Value>,
    #[serde(default, skip_serializing, rename = "body_probation")]
    pub removed_body_probation: Option<toml::Value>,
    /// Whether a camera wake has to be confirmed (spec §4.6). `true` holds
    /// the screen on `wake_probation` and falls back to the
    /// rung it woke from if nothing confirms it. `false` treats a sighting as
    /// a sighting: the wake is a normal return to `Watching`, and if nobody
    /// is there the ladder dims the screen again from the top.
    pub confirm_wakes: bool,
    /// What counts as someone at the desk: `"face"` (default), `"person"` or
    /// `"both"`. See `sense::person`.
    ///
    /// - `face`: the face detector alone. The person model is never loaded.
    /// - `person`: a person at the desk (`person_*` below) counts as presence
    ///   the way a face does, so standing at the desk with your head out of
    ///   frame keeps the screen lit.
    /// - `both`: shadow mode. Behaves exactly like `face`; the person
    ///   detector only runs and logs its verdict beside the face verdict.
    pub detector: String,
    /// Lowest person-detector score that counts.
    pub person_min_score: f32,
    /// A person box covering at least this share of the frame (0..1) is at
    /// the desk.
    pub person_min_area: f32,
    /// A person box cut off by the bottom of the frame and at least this share
    /// of its width (0..1) is at the desk.
    pub person_min_edge_width: f32,
}

impl PresenceConfig {
    pub fn desk_rule(&self) -> DeskRule {
        DeskRule {
            min_score: self.person_min_score,
            min_area: self.person_min_area,
            min_edge_width: self.person_min_edge_width,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CameraConfig {
    pub device: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DisplayConfig {
    pub targets: Vec<String>,
    pub strategy: String,
    pub dim_level: u8,
    pub hold_awake_while_present: bool,
}

/// Spec §7 addition: how the tuning window looks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UiConfig {
    /// `"dark"` (default), `"light"`, or `"oled"`.
    ///
    /// `oled` is a true-black ground rather than a darker grey: on an OLED
    /// `#000000` switches the subpixels off, where the default dark theme
    /// leaves every one of them lit. It is offered rather than imposed
    /// because pure black with high-contrast text haloes badly on an LCD.
    pub theme: String,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            theme: "dark".to_string(),
        }
    }
}

/// A short two-note greeting played when VISOR sees you come back to a
/// monitor it had powered off (`Deep`). Not played for `Dimmed` or `Away`:
/// those restore so quickly that a sound would only be noise.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChimeConfig {
    /// Off by default: a program that suddenly makes sounds should be
    /// something you chose.
    pub enabled: bool,
    /// Part of the speaker's name as Windows shows it under Settings > Sound,
    /// for example `"JBL Flip"`. Matched case-insensitively. Empty means the
    /// default output device. A Bluetooth speaker that is paired but not
    /// connected is asked to connect first.
    pub speaker: String,
    /// Loudness of the jingle itself, 1-100 percent, on top of the speaker's
    /// own volume.
    pub volume: u8,
    /// How long to wait for a disconnected Bluetooth speaker to connect
    /// before giving up.
    #[serde(with = "humantime_serde")]
    pub connect_timeout: Duration,
    /// Minimum time between greetings. A false wake (a pet, a shadow) falls
    /// back to `Deep` and can wake again; this keeps that from turning into
    /// a doorbell every twenty seconds.
    #[serde(with = "humantime_serde")]
    pub cooldown: Duration,
}

impl Default for ChimeConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            speaker: String::new(),
            volume: 40,
            connect_timeout: Duration::from_secs(10),
            cooldown: Duration::from_secs(5 * 60),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LogConfig {
    pub level: String,
}

impl Default for PresenceConfig {
    fn default() -> Self {
        Self {
            idle_grace: Duration::from_secs(30),
            sample_interval: Duration::from_secs(2),
            dim_after: Duration::from_secs(20),
            away_after: Duration::from_secs(45),
            deep_after: Duration::from_secs(15 * 60),
            away_sample: Duration::from_secs(1),
            face_confirm: 2,
            wake_confirm: 1,
            wake_probation: Duration::from_secs(10),
            min_face_ratio: 0.15,
            removed_body_wake: None,
            removed_body_min_area: None,
            removed_body_probation: None,
            confirm_wakes: true,
            detector: "face".to_string(),
            person_min_score: DeskRule::default().min_score,
            person_min_area: DeskRule::default().min_area,
            person_min_edge_width: DeskRule::default().min_edge_width,
        }
    }
}

impl Default for DisplayConfig {
    fn default() -> Self {
        Self {
            targets: Vec::new(),
            strategy: "auto".to_string(),
            dim_level: 20,
            hold_awake_while_present: false,
        }
    }
}

impl Default for LogConfig {
    fn default() -> Self {
        Self {
            level: "info".to_string(),
        }
    }
}

impl Config {
    /// `%APPDATA%\VISOR\config.toml`, or beside the exe in portable mode
    /// (see `app::paths`).
    pub fn default_path() -> PathBuf {
        crate::app::paths::data_dir().join("config.toml")
    }

    /// Spec §7: a config that fails to parse or validate falls back to
    /// defaults and logs loudly rather than refusing to start.
    pub fn load_or_default(path: &Path) -> Config {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!(path = %path.display(), error = %e,
                    "no config file; using defaults");
                return Config::default();
            }
        };
        let cfg: Config = match toml::from_str(&text) {
            Ok(c) => c,
            Err(e) => {
                tracing::error!(path = %path.display(), error = %e,
                    "config failed to parse; falling back to defaults");
                return Config::default();
            }
        };
        if let Err(e) = cfg.validate() {
            tracing::error!(path = %path.display(), error = %e,
                "config failed validation; falling back to defaults");
            return Config::default();
        }
        cfg
    }

    /// Write defaults to `path` on first run. Best effort — a failure here
    /// must not stop VISOR from running.
    pub fn write_defaults_if_missing(path: &Path) {
        if path.exists() {
            return;
        }
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        match toml::to_string_pretty(&Config::default()) {
            Ok(text) => {
                if let Err(e) = std::fs::write(path, text) {
                    tracing::warn!(path = %path.display(), error = %e,
                        "could not write default config");
                }
            }
            Err(e) => tracing::warn!(error = %e, "could not serialise default config"),
        }
    }

    /// Write the config back to disk.
    ///
    /// Validated first: the tuning window clamps as you drag, but a value that
    /// somehow arrived out of order must not be written, because
    /// `load_or_default` would then silently fall back to defaults on the next
    /// start and the user would find every setting reverted with no
    /// explanation.
    ///
    /// **This rewrites the whole file**, so hand-written comments and any
    /// ordering the user chose are lost. The serializer also writes the
    /// default configuration on first run.
    ///
    /// Writes through a temporary file and renames: a half-written config is
    /// a config that fails to parse, and this program is supposed to survive
    /// being killed at any moment.
    pub fn save(&self, path: &Path) -> Result<()> {
        self.validate()?;
        let text = toml::to_string_pretty(self)
            .map_err(|e| VisorError::Config(format!("could not serialise config: {e}")))?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| VisorError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text).map_err(|source| VisorError::Io {
            path: tmp.clone(),
            source,
        })?;
        std::fs::rename(&tmp, path).map_err(|source| VisorError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        tracing::info!(path = %path.display(), "config saved");
        Ok(())
    }

    /// Spec §7: dim_after < away_after < deep_after, all durations positive,
    /// min_face_ratio in (0,1), dim_level in 1..=99.
    pub fn validate(&self) -> Result<()> {
        let p = &self.presence;
        let bad = |m: &str| Err(VisorError::Config(m.to_string()));

        if !(p.dim_after < p.away_after && p.away_after < p.deep_after) {
            return bad("dim_after < away_after < deep_after must hold");
        }
        for (name, d) in [
            ("idle_grace", p.idle_grace),
            ("sample_interval", p.sample_interval),
            ("dim_after", p.dim_after),
            ("away_sample", p.away_sample),
            ("wake_probation", p.wake_probation),
        ] {
            if d.is_zero() {
                return bad(&format!("{name} must be greater than zero"));
            }
        }
        if !(p.min_face_ratio > 0.0 && p.min_face_ratio < 1.0) {
            return bad("min_face_ratio must be between 0 and 1 exclusive");
        }
        if !matches!(p.detector.as_str(), "face" | "person" | "both") {
            return bad("detector must be face, person or both");
        }
        for (name, v) in [
            ("person_min_score", p.person_min_score),
            ("person_min_area", p.person_min_area),
            ("person_min_edge_width", p.person_min_edge_width),
        ] {
            if !(v > 0.0 && v < 1.0) {
                return bad(&format!("{name} must be between 0 and 1 exclusive"));
            }
        }
        if p.face_confirm == 0 || p.wake_confirm == 0 {
            return bad("face_confirm and wake_confirm must be at least 1");
        }
        if !(1..=99).contains(&self.display.dim_level) {
            return bad("dim_level must be between 1 and 99");
        }
        if !matches!(
            self.display.strategy.as_str(),
            "auto" | "ddc" | "overlay" | "broadcast"
        ) {
            return bad("strategy must be auto, ddc, overlay or broadcast");
        }
        if !(1..=100).contains(&self.chime.volume) {
            return bad("chime volume must be between 1 and 100");
        }
        let standby = &self.speaker_standby;
        if !standby.mu_so_address.trim().is_empty() && standby.effective().is_none() {
            return bad("speaker standby Mu-so address must be an IPv4 address");
        }
        if standby.effective().is_some()
            && (standby.quiet_period.is_zero() || standby.windows_output.trim().is_empty())
        {
            return bad(
                "speaker standby requires a positive quiet period and a Windows output name",
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn defaults_match_the_spec() {
        let c = Config::default();
        assert_eq!(c.presence.idle_grace, Duration::from_secs(30));
        assert_eq!(c.presence.dim_after, Duration::from_secs(20));
        assert_eq!(c.presence.away_after, Duration::from_secs(45));
        assert_eq!(c.presence.deep_after, Duration::from_secs(15 * 60));
        assert_eq!(c.presence.away_sample, Duration::from_secs(1));
        assert_eq!(c.presence.face_confirm, 2);
        assert_eq!(c.presence.wake_confirm, 1);
        assert_eq!(c.display.dim_level, 20);
        assert!(!c.display.hold_awake_while_present);
    }

    #[test]
    fn parses_humantime_durations() {
        let toml = r#"
            [presence]
            idle_grace = "45s"
            deep_after = "10m"
        "#;
        let c: Config = toml::from_str(toml).unwrap();
        assert_eq!(c.presence.idle_grace, Duration::from_secs(45));
        assert_eq!(c.presence.deep_after, Duration::from_secs(600));
        // unspecified fields fall back to defaults
        assert_eq!(c.presence.away_after, Duration::from_secs(45));
    }

    #[test]
    fn a_saved_config_reloads_to_exactly_what_was_saved() {
        // The tuning window writes through this on every drag release. If a
        // round trip lost or altered anything, a setting would appear to take
        // and then quietly revert on the next start.
        let dir = std::env::temp_dir().join("visor-save-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");

        let mut cfg = Config::default();
        cfg.presence.min_face_ratio = 0.085;
        cfg.presence.dim_after = Duration::from_secs(37);
        cfg.presence.away_after = Duration::from_secs(95);
        cfg.display.dim_level = 35;
        cfg.ui.theme = "oled".to_string();

        cfg.save(&path).unwrap();
        assert_eq!(Config::load_or_default(&path), cfg);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn an_invalid_config_is_refused_rather_than_written() {
        // Writing it would be worse than refusing: load_or_default would fall
        // back to defaults next start, and the user would find EVERY setting
        // reverted with nothing to explain why.
        let dir = std::env::temp_dir().join("visor-save-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bad.toml");

        let mut cfg = Config::default();
        cfg.presence.dim_after = Duration::from_secs(600); // past away_after
        assert!(cfg.save(&path).is_err());
        assert!(!path.exists(), "nothing may be left on disk");
    }

    #[test]
    fn validate_rejects_non_increasing_thresholds() {
        let mut c = Config::default();
        c.presence.away_after = Duration::from_secs(10); // below dim_after
        assert!(c.validate().is_err());
    }

    #[test]
    fn validate_rejects_out_of_range_ratio_and_dim_level() {
        let mut c = Config::default();
        c.presence.min_face_ratio = 1.5;
        assert!(c.validate().is_err());

        let mut c = Config::default();
        c.display.dim_level = 0;
        assert!(c.validate().is_err());
    }

    #[test]
    fn detector_defaults_to_face_and_accepts_each_mode() {
        let c = Config::default();
        assert_eq!(c.presence.detector, "face");
        for mode in ["face", "person", "both"] {
            let c: Config = toml::from_str(&format!(
                "[presence]
detector = \"{mode}\"
"
            ))
            .unwrap();
            assert_eq!(c.presence.detector, mode);
            assert!(c.validate().is_ok(), "{mode}");
        }
        let mut c = Config::default();
        c.presence.detector = "body".to_string();
        assert!(c.validate().is_err());
    }

    #[test]
    fn person_desk_rule_is_read_from_config_and_range_checked() {
        let c: Config = toml::from_str(
            "[presence]
person_min_score = 0.5
person_min_area = 0.3
person_min_edge_width = 0.4
",
        )
        .unwrap();
        assert_eq!(
            c.presence.desk_rule(),
            DeskRule {
                min_score: 0.5,
                min_area: 0.3,
                min_edge_width: 0.4,
            }
        );
        assert_eq!(Config::default().presence.desk_rule(), DeskRule::default());
        for set in [
            |p: &mut PresenceConfig| p.person_min_score = 0.0,
            |p: &mut PresenceConfig| p.person_min_area = 1.0,
            |p: &mut PresenceConfig| p.person_min_edge_width = -0.1,
        ] {
            let mut c = Config::default();
            set(&mut c.presence);
            assert!(c.validate().is_err());
        }
    }

    #[test]
    fn chime_is_off_by_default_and_volume_is_range_checked() {
        let c = Config::default();
        assert!(!c.chime.enabled);
        assert!(c.validate().is_ok());

        let mut c = Config::default();
        c.chime.volume = 0;
        assert!(c.validate().is_err());
    }

    #[test]
    fn speaker_standby_fields_are_only_checked_when_it_is_in_use() {
        let mut c = Config::default();
        c.speaker_standby.windows_output.clear();
        c.speaker_standby.quiet_period = std::time::Duration::ZERO;
        assert!(c.validate().is_ok(), "no Mu-so address: standby is off");

        c.speaker_standby.mu_so_address = "192.168.1.20".into();
        assert!(c.validate().is_err(), "standby on needs both fields");
    }

    #[test]
    fn a_config_with_the_removed_arrival_settings_still_loads_and_drops_them() {
        // The owner's own file has these. Failing on them would throw away
        // every other setting and fall back to defaults.
        let dir = std::env::temp_dir().join("visor-removed-keys-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            "[presence]
deep_after = \"19m 40s\"
detector = \"person\"
             body_wake = true
body_min_area = 0.25
body_probation = \"20s\"
",
        )
        .unwrap();
        let c = Config::load_or_default(&path);
        assert_eq!(c.presence.detector, "person", "not reset to defaults");
        assert_eq!(c.presence.deep_after, Duration::from_secs(1180));
        assert!(c.validate().is_ok());

        c.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("body_"), "not written back: {text}");
        assert_eq!(Config::load_or_default(&path).presence.detector, "person");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    #[ignore = "checks the file named by VISOR_CONFIG_CHECK"]
    fn a_real_config_file_parses_and_validates() {
        // `load_or_default` would hide a failure behind the defaults, so this
        // parses and validates directly.
        let Ok(path) = std::env::var("VISOR_CONFIG_CHECK") else {
            return;
        };
        let text = std::fs::read_to_string(&path).unwrap();
        let c: Config = toml::from_str(&text).expect("parses");
        c.validate().expect("validates");
        println!(
            "{path}: parses and validates; detector {}",
            c.presence.detector
        );
    }

    #[test]
    fn a_config_written_before_the_chime_existed_still_loads() {
        // Existing users' files have no [chime] table. deny_unknown_fields
        // must not turn its absence into a parse failure and a silent reset.
        let c: Config = toml::from_str(
            "[display]
dim_level = 30
",
        )
        .unwrap();
        assert_eq!(c.display.dim_level, 30);
        assert_eq!(c.chime, ChimeConfig::default());

        let c: Config = toml::from_str(
            "[chime]
enabled = true
speaker = \"JBL\"
",
        )
        .unwrap();
        assert!(c.chime.enabled);
        assert_eq!(c.chime.speaker, "JBL");
    }

    #[test]
    fn invalid_config_falls_back_to_defaults_rather_than_failing() {
        let dir = std::env::temp_dir().join("visor_cfg_test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bad.toml");
        std::fs::write(&path, "this is not valid toml {{{").unwrap();

        let c = Config::load_or_default(&path);
        assert_eq!(c, Config::default());
        std::fs::remove_file(&path).ok();
    }
}
