use super::*;

pub(crate) fn choices() -> Choices {
    Choices {
        cameras: vec![
            ("Desk cam".to_string(), "usb#1".to_string()),
            ("Laptop cam".to_string(), "usb#2".to_string()),
        ],
        speakers: vec![
            "Speakers (Realtek Audio)".to_string(),
            "Speaker (Mu-so BT 62EA)".to_string(),
            "Headphones".to_string(),
        ],
        monitors: vec!["\\\\.\\DISPLAY1".to_string(), "\\\\.\\DISPLAY2".to_string()],
    }
}

const PAGES: [Page; 3] = [Page::Detection, Page::Timing, Page::DisplaySound];

pub(crate) fn every_field() -> Vec<Field> {
    PAGES
        .iter()
        .flat_map(|p| blocks(*p))
        .filter_map(|b| match b {
            Block::Row(f) => Some(*f),
            _ => None,
        })
        .collect()
}

/// Every mode that changes which rows show.
pub(crate) fn every_mode() -> Vec<Config> {
    let mut out = Vec::new();
    for detector in ["face", "person", "both"] {
        for confirm in [false, true] {
            for chime in [false, true] {
                let mut c = Config::default();
                c.presence.detector = detector.to_string();
                c.presence.confirm_wakes = confirm;
                c.chime.enabled = chime;
                // Speaker standby shows whenever a Mu-so is configured; with
                // the chime on as well, it is the fullest the last page gets.
                if chime {
                    c.speaker_standby.mu_so_address = "192.168.1.42".into();
                }
                out.push(c);
            }
        }
    }
    out
}

/// Everything on, so every row applies.
fn all_applying() -> Config {
    let mut c = Config::default();
    c.presence.detector = "both".to_string();
    c.chime.enabled = true;
    c.speaker_standby.mu_so_address = "192.168.1.42".into();
    c
}

#[test]
fn speaker_standby_shows_only_once_a_mu_so_is_configured() {
    let ch = choices();
    let mut c = Config::default();
    assert!(!Field::SpeakerQuietPeriod.applies(&c));
    c.speaker_standby.mu_so_address = "192.168.1.42".into();
    assert!(Field::SpeakerQuietPeriod.applies(&c));
    assert_eq!(
        Field::SpeakerQuietPeriod.selected(&c, &ch),
        Some(1),
        "default 5 min"
    );
    Field::SpeakerQuietPeriod.choose(&mut c, &ch, 3);
    assert_eq!(c.speaker_standby.quiet_period, Duration::from_secs(1800));
    c.speaker_standby.quiet_period = Duration::from_secs(120);
    assert!(
        Field::SpeakerQuietPeriod
            .caption(&c, &ch)
            .starts_with("Config says 2 min.")
    );
    let mut cfg = Config::default();
    apply_settings(&mut cfg, &c);
    assert_eq!(cfg.speaker_standby.quiet_period, Duration::from_secs(120));
    assert_eq!(cfg.speaker_standby.mu_so_address, "192.168.1.42");
}

#[test]
fn every_choice_setting_has_one_row() {
    let fields = every_field();
    // The person detector's three rules are live rails on the instrument.
    assert_eq!(fields.len(), 19);
    let mut seen = fields.clone();
    seen.sort_by_key(|f| format!("{f:?}"));
    seen.dedup();
    assert_eq!(seen.len(), fields.len(), "no field twice");
}

#[test]
fn every_row_is_a_choice_of_two_to_four() {
    let ch = choices();
    for f in every_field() {
        let n = f.options(&ch).len();
        assert!((2..=4).contains(&n), "{f:?} has {n} options");
        let n = f.options(&Choices::default()).len();
        assert!((1..=4).contains(&n), "{f:?} with no devices");
    }
}

/// A click has to survive the trip out to the config and back and still light
/// the same segment, and has to write a config the save path accepts.
#[test]
fn every_offered_option_round_trips_and_validates() {
    let ch = choices();
    for f in every_field() {
        for i in 0..f.options(&ch).len() {
            let mut cfg = all_applying();
            f.choose(&mut cfg, &ch, i);
            assert_eq!(f.selected(&cfg, &ch), Some(i), "{f:?} option {i}");
            assert!(
                cfg.validate().is_ok(),
                "{f:?} option {i} writes a bad config"
            );
            let text = toml::to_string(&cfg).unwrap();
            let back: Config = toml::from_str(&text).unwrap();
            assert_eq!(
                f.selected(&back, &ch),
                Some(i),
                "{f:?} option {i} after TOML"
            );
        }
    }
}

#[test]
fn defaults_light_exactly_one_segment_in_every_row() {
    let ch = choices();
    let cfg = Config::default();
    for f in every_field() {
        assert!(
            f.selected(&cfg, &ch).is_some(),
            "{f:?} offers nothing matching the default"
        );
    }
}

#[test]
fn a_value_the_row_does_not_offer_lights_nothing_and_says_what_is_in_force() {
    let ch = choices();
    let mut cfg = Config::default();
    cfg.presence.away_sample = Duration::from_millis(333);
    assert_eq!(Field::AwaySample.selected(&cfg, &ch), None);
    let cap = Field::AwaySample.caption(&cfg, &ch);
    assert!(cap.starts_with("Config says 0.3 s."), "{cap}");
}

#[test]
fn clicking_the_lit_segment_changes_nothing() {
    let mut s = SettingsState::new();
    let lit = Field::SampleInterval
        .selected(&s.draft, &s.choices)
        .unwrap();
    s.choose(Field::SampleInterval, lit);
    assert!(!s.dirty);
    s.choose(Field::SampleInterval, (lit + 1) % 4);
    assert!(s.dirty);
}

#[test]
fn a_click_changes_only_its_own_field() {
    // A hand-edited value elsewhere must survive a click on another row.
    let mut s = SettingsState::new();
    s.draft.presence.away_sample = Duration::from_millis(333);
    s.choose(Field::FaceConfirm, 3);
    assert_eq!(s.draft.presence.face_confirm, 4);
    assert_eq!(s.draft.presence.away_sample, Duration::from_millis(333));
}

#[test]
fn device_rows_offer_the_default_and_three_devices_by_short_name() {
    let ch = choices();
    assert_eq!(
        Field::ChimeSpeaker.options(&ch),
        vec!["Default", "Realtek Audio", "Mu-so BT 62EA", "Headphones"]
    );
    let mut cfg = Config::default();
    Field::ChimeSpeaker.choose(&mut cfg, &ch, 2);
    assert_eq!(
        cfg.chime.speaker, "Speaker (Mu-so BT 62EA)",
        "stores the full name"
    );
    Field::CameraDevice.choose(&mut cfg, &ch, 1);
    assert_eq!(cfg.camera.device, "usb#1", "stores the id");
    assert_eq!(Field::CameraDevice.options(&ch)[1], "Desk cam");
    Field::Targets.choose(&mut cfg, &ch, 2);
    assert_eq!(cfg.display.targets, vec!["\\\\.\\DISPLAY2".to_string()]);
    Field::Targets.choose(&mut cfg, &ch, 0);
    assert!(cfg.display.targets.is_empty());
    // A speaker the list no longer has lights nothing and is named.
    cfg.chime.speaker = "Old speaker".to_string();
    assert_eq!(Field::ChimeSpeaker.selected(&cfg, &ch), None);
    assert!(
        Field::ChimeSpeaker
            .caption(&cfg, &ch)
            .contains("Old speaker")
    );
}

#[test]
fn a_long_device_name_is_shortened_to_fit_a_segment() {
    assert_eq!(
        short_name("Speaker (Mu-so BT 62EA)", 10),
        "Mu-so BT\u{2026}"
    );
    assert_eq!(short_name("Headphones", 10), "Headphones");
    assert_eq!(
        short_name("A very long monitor name", 16),
        "A very long mon\u{2026}"
    );
}

#[test]
fn rows_that_do_not_apply_are_left_out() {
    let c = Config::default();
    let shown = visible_blocks(Page::Detection, &c);
    assert!(
        !shown.contains(&Block::Row(Field::WakeProbation)),
        "the Detection page never had it"
    );
    let shown = visible_blocks(Page::DisplaySound, &c);
    assert!(
        !shown.contains(&Block::Row(Field::ChimeVolume)),
        "chime off"
    );
    let mut c = Config::default();
    c.presence.confirm_wakes = false;
    assert!(!visible_blocks(Page::Timing, &c).contains(&Block::Row(Field::WakeProbation)));
}

#[test]
fn ddc_power_off_is_offered_with_its_warning() {
    let ch = choices();
    let mut c = Config::default();
    assert_eq!(Field::Strategy.options(&ch)[1], "DDC");
    Field::Strategy.choose(&mut c, &ch, 1);
    assert_eq!(c.display.strategy, "ddc");
    assert!(Field::Strategy.caption(&c, &ch).contains("README"));
}

#[test]
fn a_change_that_fails_validation_is_refused_with_a_reason() {
    // A config hand-edited out of order: a click must not be saved on top of
    // it, and the footer says why.
    let mut s = SettingsState::new();
    s.draft.presence.dim_after = Duration::from_secs(600);
    s.choose(Field::FaceConfirm, 3);
    assert!(!s.dirty, "nothing to save");
    assert_eq!(s.draft.presence.face_confirm, 2, "draft untouched");
    assert!(s.error.as_deref().unwrap().contains("dim_after"));
}

#[test]
fn the_draft_follows_the_config_until_there_is_a_change_to_save() {
    let mut s = SettingsState::new();
    let mut cfg = Config::default();
    cfg.chime.volume = 60;
    assert!(s.follow(&cfg));
    assert_eq!(s.draft.chime.volume, 60);
    s.choose(Field::HoldAwake, 1);
    cfg.chime.volume = 20;
    assert!(!s.follow(&cfg), "an unsaved change is not overwritten");
    assert_eq!(s.draft.chime.volume, 60);
}

#[test]
fn apply_settings_leaves_the_instruments_values_alone() {
    let mut cfg = Config::default();
    cfg.presence.min_face_ratio = 0.3;
    cfg.presence.person_min_area = 0.33;
    let mut draft = Config::default();
    draft.chime.volume = 80;
    draft.presence.detector = "person".to_string();
    apply_settings(&mut cfg, &draft);
    assert_eq!(cfg.chime.volume, 80);
    assert_eq!(cfg.presence.detector, "person");
    assert_eq!(cfg.presence.min_face_ratio, 0.3, "the gauge's value kept");
    assert_eq!(cfg.presence.person_min_area, 0.33, "the person gauge's too");
}

fn edits_of(cfg: &Config) -> Editable {
    super::super::status_of(cfg).edits()
}

#[test]
fn a_save_round_trip_keeps_hand_edited_values_exactly() {
    let dir = std::env::temp_dir().join("visor-settings-roundtrip");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("config.toml");
    std::fs::write(
        &path,
        "[presence]\ndeep_after = \"19m 40s\"\naway_sample = \"333ms\"\nmin_face_ratio = 0.123\n",
    )
    .unwrap();
    let mut cfg = Config::load_or_default(&path);
    let before = cfg.clone();

    // The instrument changes one rail; a settings page one row.
    let mut e = edits_of(&cfg);
    e.dim_level = 35;
    apply_edits(&mut cfg, &e);
    let mut draft = cfg.clone();
    draft.chime.enabled = true;
    apply_settings(&mut cfg, &draft);
    cfg.save(&path).unwrap();

    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("deep_after = \"19m 40s\""), "{text}");
    assert!(text.contains("away_sample = \"333ms\""), "{text}");
    let after = Config::load_or_default(&path);
    assert_eq!(after.presence, before.presence, "presence untouched");
    assert_eq!(after.display.dim_level, 35);
    assert!(after.chime.enabled);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn apply_edits_writes_only_what_moved() {
    let mut cfg = Config::default();
    cfg.presence.deep_after = Duration::from_millis(1_180_001);
    let mut e = edits_of(&cfg);
    e.away_after = 60.0;
    apply_edits(&mut cfg, &e);
    assert_eq!(cfg.presence.away_after, Duration::from_secs(60));
    assert_eq!(
        cfg.presence.deep_after,
        Duration::from_millis(1_180_001),
        "an untouched duration keeps its exact value"
    );
}

#[test]
fn a_dragged_duration_is_written_in_whole_seconds() {
    // The owner's config holds `dim_after = "8s 483ms 894us 348ns"` from a
    // drag before this rounding existed.
    let mut cfg = Config::default();
    cfg.presence.deep_after = Duration::from_secs(1180);
    let mut e = edits_of(&cfg);
    e.dim_after = 8.483_894;
    apply_edits(&mut cfg, &e);
    assert_eq!(cfg.presence.dim_after, Duration::from_secs(8));
    assert_eq!(
        cfg.presence.deep_after,
        Duration::from_secs(1180),
        "not moved, so not rounded to 1185"
    );
    // Rounding cannot collide two markers into a config validate refuses.
    let mut e = edits_of(&cfg);
    e.away_after = 1179.6;
    apply_edits(&mut cfg, &e);
    assert!(cfg.presence.away_after < cfg.presence.deep_after);
    assert!(cfg.validate().is_ok());
}

#[test]
fn quantising_the_ladder_cannot_collide_two_markers() {
    // 925 and 930 both round to 930 at the 15 s step above two minutes.
    let mut cfg = Config::default();
    let mut e = edits_of(&cfg);
    e.dim_after = 20.0;
    e.away_after = 925.0;
    e.deep_after = 930.0;
    apply_edits(&mut cfg, &e);
    assert!(cfg.validate().is_ok());
    // The same collision exists below two minutes at 1 s steps.
    let mut cfg = Config::default();
    let mut e = edits_of(&cfg);
    e.dim_after = 20.2;
    e.away_after = 20.4;
    e.deep_after = 26.0;
    apply_edits(&mut cfg, &e);
    assert!(cfg.presence.dim_after < cfg.presence.away_after);
    assert!(cfg.presence.away_after < cfg.presence.deep_after);
    assert!(cfg.validate().is_ok());
}

#[test]
fn a_hand_edited_person_threshold_is_not_rewritten_unless_dragged() {
    // The owner's file holds person_min_score = 0.699999988. The rail shows
    // it as 70%; saving anything else must leave it exactly as written.
    let mut cfg = Config::default();
    cfg.presence.detector = "person".to_string();
    cfg.presence.person_min_score = 0.7;
    let mut e = edits_of(&cfg);
    e.dim_level = 35;
    apply_edits(&mut cfg, &e);
    assert_eq!(cfg.presence.person_min_score, 0.7);
    // Dragged, it takes the whole percent the rail snapped to.
    let mut e = edits_of(&cfg);
    e.person_min_score = 0.72;
    e.person_min_edge_width = 0.3;
    apply_edits(&mut cfg, &e);
    assert_eq!(cfg.presence.person_min_score, 0.72);
    assert_eq!(cfg.presence.person_min_edge_width, 0.3);
    assert!(cfg.validate().is_ok());
}
