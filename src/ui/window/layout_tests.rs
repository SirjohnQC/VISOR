//! Every page, in every theme and detector mode, painted for real: no two
//! pieces of text may overlap, and none may leave the window.

use super::settings::Page;
use super::*;
use crate::config::Config;
use crate::sense::preview::{FaceBox, PersonMark};

/// A 640x480 grey frame with a face unless in person mode, and a torso cut
/// off by the bottom edge unless in face mode.
pub(super) fn sample_frame(mode: &str) -> PreviewFrame {
    let face = FaceBox {
        x: 260,
        y: 120,
        w: 110,
        h: 130,
    };
    let torso = PersonMark {
        x: 150,
        y: 200,
        w: 330,
        h: 280,
        score: 86,
        touches_bottom: true,
        at_desk: true,
    };
    PreviewFrame {
        width: 640,
        height: 480,
        luma: (0..640 * 480).map(|i| ((i % 640) / 5 + 40) as u8).collect(),
        faces: if mode == "person" {
            Vec::new()
        } else {
            vec![face]
        },
        people: if mode == "face" {
            Vec::new()
        } else {
            vec![torso]
        },
    }
}

fn overlap(a: &D2D_RECT_F, b: &D2D_RECT_F) -> f32 {
    let w = a.right.min(b.right) - a.left.max(b.left);
    let h = a.bottom.min(b.bottom) - a.top.max(b.top);
    if w > 0.0 && h > 0.0 { w * h } else { 0.0 }
}

/// Paint once and check what was drawn. `what` names the case in failures.
fn check(w: &TuningWindow, what: &str) {
    text_log::start();
    w.paint();
    let drawn = text_log::take();
    assert!(drawn.len() > 5, "{what}: nothing recorded");
    for (s, r) in &drawn {
        assert!(
            r.left >= -0.5 && r.top >= -0.5 && r.right <= WIN_W + 0.5 && r.bottom <= WIN_H + 0.5,
            "{what}: {s:?} leaves the window: {:?}",
            (r.left, r.top, r.right, r.bottom)
        );
    }
    for (i, (a, ra)) in drawn.iter().enumerate() {
        for (b, rb) in &drawn[i + 1..] {
            // A pixel of anti-aliasing where two lines' boxes meet is not
            // an overlap anyone can see.
            assert!(
                overlap(ra, rb) <= 2.0,
                "{what}: {a:?} {:?} overlaps {b:?} {:?}",
                (ra.left, ra.top, ra.right, ra.bottom),
                (rb.left, rb.top, rb.right, rb.bottom)
            );
        }
    }
}

/// The middle of the footer's right-hand ghost button: Settings, then More.
const MORE: (f32, f32) = (CONTENT_R - 50.0, 676.0);

#[test]
fn no_text_overlaps_on_the_instrument_in_any_theme_or_mode() {
    for theme in [Theme::Light, Theme::Dark, Theme::Oled] {
        for mode in ["face", "person", "both"] {
            let w = super::tests::window(theme);
            let mut cfg = Config::default();
            cfg.presence.detector = mode.to_string();
            let status = WindowStatus {
                monitor: "LG ULTRAGEAR (DISPLAY1)".into(),
                ..status_of(&cfg)
            };
            w.set_status(status.clone());
            let case = |what: &str| format!("{theme:?} {mode} {what}");
            check(&w, &case("preview off"));
            w.set_preview_state(true);
            check(&w, &case("waiting for frames"));
            w.set_frame(sample_frame(mode));
            check(&w, &case("preview on"));
            // A line set too high: hatch, ghost box, "Use" and the verdict.
            w.set_status(WindowStatus {
                threshold: 0.5,
                person_min_area: 0.7,
                ..status
            });
            w.envelope.borrow_mut().clear();
            w.set_frame(sample_frame(mode));
            check(&w, &case("below the line"));
            // The longest person verdicts: unsure, and small and narrow.
            for (score, wpx, hpx, bottom) in [(62u8, 150u32, 180u32, false), (90, 90, 60, true)] {
                let mut f = sample_frame(mode);
                f.people = vec![PersonMark {
                    x: 300,
                    y: 480 - hpx,
                    w: wpx,
                    h: hpx,
                    score,
                    touches_bottom: bottom,
                    at_desk: false,
                }];
                w.set_frame(f);
                check(&w, &case(&format!("person {score}% sure, {wpx}px wide")));
            }
            w.set_status(WindowStatus {
                state: crate::core::types::State::Paused,
                ..status_of(&cfg)
            });
            check(&w, &case("paused"));
        }
    }
}

#[test]
fn no_text_overlaps_on_any_settings_page_in_any_theme_or_mode() {
    for theme in [Theme::Light, Theme::Dark, Theme::Oled] {
        let w = super::tests::window(theme);
        w.set_choices(super::settings::tests::choices());
        for cfg in super::settings::tests::every_mode() {
            w.set_config(&cfg);
            w.settings.borrow_mut().page = Page::Instrument;
            let case = |page: Page| {
                format!(
                    "{theme:?} {} confirm={} chime={} {page:?}",
                    cfg.presence.detector, cfg.presence.confirm_wakes, cfg.chime.enabled
                )
            };
            for page in [Page::Detection, Page::Timing, Page::DisplaySound] {
                w.on_click(MORE.0, MORE.1);
                assert_eq!(w.page(), page);
                check(&w, &case(page));
            }
            w.set_save_error(Some("dim_after < away_after < deep_after must hold".into()));
            check(&w, &case(Page::DisplaySound));
            w.set_save_error(None);
        }
    }
}
