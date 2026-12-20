//! The pages on screen: the footer's ghost buttons, the settings rows'
//! hit-testing, the window's save hand-off, and pictures for review.

use super::settings::tests::{choices, every_field, every_mode};
use super::settings::{Block, Field, Page, visible_blocks};
use super::settings_draw::{
    FOOT_LEFT, FOOT_RIGHT, FOOTER_HAIRLINE, block_height, layout, segment_at, segment_rect,
};
use super::tests::window;
use super::*;
use crate::config::Config;
use std::time::Duration;

fn centre(b: (f32, f32, f32, f32)) -> (f32, f32) {
    ((b.0 + b.2) / 2.0, (b.1 + b.3) / 2.0)
}

/// With no scrollbar, a row past the footer is a row nobody can reach.
#[test]
fn every_settings_page_fits_above_the_footer_in_every_mode() {
    for cfg in every_mode() {
        for page in [Page::Detection, Page::Timing, Page::DisplaySound] {
            let mut lowest = 0.0;
            for (b, top) in layout(page, &cfg) {
                assert!(top >= lowest, "{page:?} {b:?} overlaps the block above");
                lowest = top + block_height(b);
            }
            assert!(
                lowest <= FOOTER_HAIRLINE,
                "{page:?} runs {} px past the footer ({} {} {})",
                lowest - FOOTER_HAIRLINE,
                cfg.presence.detector,
                cfg.presence.confirm_wakes,
                cfg.chime.enabled
            );
        }
    }
}

#[test]
fn every_choice_setting_shows_on_some_page_when_it_applies() {
    let mut cfg = Config::default();
    cfg.presence.detector = "both".to_string();
    cfg.chime.enabled = true;
    cfg.speaker_standby.mu_so_address = "192.168.1.42".into();
    let shown: Vec<Field> = [Page::Detection, Page::Timing, Page::DisplaySound]
        .iter()
        .flat_map(|p| visible_blocks(*p, &cfg))
        .filter_map(|b| match b {
            Block::Row(f) => Some(f),
            _ => None,
        })
        .collect();
    assert_eq!(shown.len(), every_field().len());
}

#[test]
fn a_segment_is_clickable_exactly_where_it_is_drawn() {
    let w = window(Theme::Dark);
    w.set_choices(choices());
    let mut cfg = Config::default();
    cfg.presence.detector = "both".to_string();
    cfg.chime.enabled = true;
    w.set_config(&cfg);
    for page in [Page::Detection, Page::Timing, Page::DisplaySound] {
        w.settings.borrow_mut().page = page;
        let s = w.settings.borrow();
        for (b, top) in layout(page, &s.draft) {
            let Block::Row(f) = b else { continue };
            let n = f.options(&s.choices).len();
            for i in 0..n {
                let (x, y) = centre(segment_rect(n, i, top));
                assert_eq!(segment_at(&s, x, y), Some((f, i)), "{f:?} option {i}");
            }
            // The gap between two segments belongs to neither.
            let (_, _, r0, _) = segment_rect(n, 0, top);
            let (l1, t, _, b) = segment_rect(n, 1, top);
            assert_eq!(
                segment_at(&s, (r0 + l1) / 2.0, (t + b) / 2.0),
                None,
                "{f:?} gap"
            );
        }
    }
}

#[test]
fn the_footer_walks_the_pages_and_back() {
    let w = window(Theme::Dark);
    let (more, back) = (centre(FOOT_RIGHT), centre(FOOT_LEFT));
    assert_eq!(w.page(), Page::Instrument);
    for page in [Page::Detection, Page::Timing, Page::DisplaySound] {
        w.on_click(more.0, more.1);
        assert_eq!(w.page(), page);
    }
    w.on_click(more.0, more.1);
    assert_eq!(w.page(), Page::DisplaySound, "the last page has no More");
    for page in [Page::Timing, Page::Detection, Page::Instrument] {
        w.on_click(back.0, back.1);
        assert_eq!(w.page(), page);
    }
}

#[test]
fn pause_is_the_instruments_left_footer_button() {
    let w = window(Theme::Dark);
    let (x, y) = centre(FOOT_LEFT);
    w.on_click(x, y);
    assert_eq!(w.take_pause_request(), Some(true));
    w.set_status(WindowStatus {
        state: crate::core::types::State::Paused,
        ..WindowStatus::default()
    });
    w.on_click(x, y);
    assert_eq!(w.take_pause_request(), Some(false), "Resume");
}

#[test]
fn leaving_the_instrument_turns_the_preview_off() {
    let w = window(Theme::Dark);
    w.set_preview_state(true);
    let (x, y) = centre(FOOT_RIGHT);
    w.on_click(x, y);
    assert_eq!(w.take_preview_request(), Some(false));
}

/// Click segment `i` of `field` on the page the window shows.
fn click(w: &TuningWindow, field: Field, i: usize) {
    let (n, top) = {
        let s = w.settings.borrow();
        let top = layout(s.page, &s.draft)
            .into_iter()
            .find(|(b, _)| *b == Block::Row(field))
            .unwrap()
            .1;
        (field.options(&s.choices).len(), top)
    };
    let (x, y) = centre(segment_rect(n, i, top));
    w.on_click(x, y);
}

#[test]
fn a_click_on_the_window_reaches_the_config_to_save() {
    let w = window(Theme::Dark);
    let mut cfg = Config::default();
    cfg.presence.deep_after = Duration::from_secs(1180);
    w.set_config(&cfg);
    assert!(w.take_settings().is_none(), "nothing changed yet");
    w.settings.borrow_mut().page = Page::DisplaySound;
    click(&w, Field::ChimeEnabled, 1);
    let saved = w.take_settings().expect("a change to save");
    assert!(saved.chime.enabled);
    assert_eq!(saved.presence.deep_after, Duration::from_secs(1180));
    assert!(w.take_settings().is_none(), "drained once");
}

#[test]
fn brief_wake_switch_in_timing_saves_independently_of_the_sighting_count() {
    let w = window(Theme::Dark);
    let mut cfg = Config::default();
    cfg.presence.wake_confirm = 3;
    cfg.presence.wake_probation = Duration::from_secs(20);
    w.set_config(&cfg);
    let switch = Block::Row(Field::BriefWakeReturn);
    let wait = Block::Row(Field::WakeProbation);
    assert!(!visible_blocks(Page::Detection, &cfg).contains(&switch));
    w.settings.borrow_mut().page = Page::Timing;

    click(&w, Field::BriefWakeReturn, 0);
    apply_settings(&mut cfg, &w.take_settings().expect("switch off queued"));
    let shown = visible_blocks(Page::Timing, &cfg);
    assert!(shown.contains(&switch));
    assert!(shown.contains(&Block::Row(Field::WakeConfirm)));
    assert!(!shown.contains(&wait));
    assert!(!cfg.presence.confirm_wakes);
    assert_eq!(cfg.presence.wake_confirm, 3);

    click(&w, Field::BriefWakeReturn, 1);
    apply_settings(&mut cfg, &w.take_settings().expect("switch on queued"));
    assert!(cfg.presence.confirm_wakes);
    assert!(visible_blocks(Page::Timing, &cfg).contains(&wait));
    assert_eq!(cfg.presence.wake_confirm, 3);
    assert_eq!(cfg.presence.wake_probation, Duration::from_secs(20));
}

#[test]
fn editing_the_speaker_address_saves_ipv4_and_blank_disables_standby() {
    use super::settings_draw::speaker_address_rect;
    use windows::Win32::UI::WindowsAndMessaging::{
        GW_CHILD, GetWindow, SendMessageW, SetWindowTextW, WM_KEYDOWN,
    };

    let w = window(Theme::Dark);
    let mut cfg = Config::default();
    cfg.speaker_standby.windows_output = "Desk speaker".into();
    w.set_config(&cfg);
    w.settings.borrow_mut().page = Page::DisplaySound;
    let open = || {
        let (_, top) = layout(Page::DisplaySound, &w.settings.borrow().draft)
            .into_iter()
            .find(|(block, _)| *block == Block::SpeakerAddress)
            .expect("address field visible");
        let (x, y) = centre(speaker_address_rect(top));
        w.on_click(x, y);
        unsafe { GetWindow(w.hwnd, GW_CHILD) }.expect("inline address editor")
    };
    let enter = |edit, address: &str| unsafe {
        SetWindowTextW(edit, PCWSTR(wide(address).as_ptr())).unwrap();
        SendMessageW(edit, WM_KEYDOWN, WPARAM(13), LPARAM(0));
    };

    let edit = open();
    enter(edit, "192.168.1.999");
    assert!(w.take_settings().is_none());
    assert!(w.settings.borrow().error.is_some());
    enter(edit, " 192.168.1.42 ");
    apply_settings(&mut cfg, &w.take_settings().unwrap());
    assert_eq!(cfg.speaker_standby.mu_so_address, "192.168.1.42");
    assert!(Field::SpeakerQuietPeriod.applies(&cfg));
    assert_eq!(cfg.speaker_standby.windows_output, "Desk speaker");
    assert!(w.settings.borrow().error.is_none());

    w.set_config(&cfg);
    enter(open(), "");
    apply_settings(&mut cfg, &w.take_settings().unwrap());
    assert!(cfg.speaker_standby.mu_so_address.is_empty());
    assert!(!Field::SpeakerQuietPeriod.applies(&cfg));
}

#[test]
fn a_refused_save_is_shown_and_the_draft_returns_to_the_saved_config() {
    let w = window(Theme::Dark);
    let cfg = Config::default();
    w.set_config(&cfg);
    w.settings.borrow_mut().page = Page::Timing;
    click(&w, Field::FaceConfirm, 2);
    assert_eq!(w.take_settings().unwrap().presence.face_confirm, 3);
    w.set_save_error(Some("disk full".to_string()));
    w.set_config(&cfg);
    let s = w.settings.borrow();
    assert_eq!(
        s.draft.presence.face_confirm, 2,
        "shows what is really saved"
    );
    assert_eq!(s.error.as_deref(), Some("disk full"));
}

/// Copy the window's client area into a 32-bit BMP at `path`.
fn capture(w: &TuningWindow, path: &std::path::Path) {
    use windows::Win32::Graphics::Gdi::*;
    let (cw, ch) = (WIN_W as i32, WIN_H as i32);
    let mut bits = vec![0u8; (cw * ch * 4) as usize];
    // SAFETY: test-only GDI copy of a live window this thread owns; every
    // handle is released before returning.
    unsafe {
        let src = GetDC(w.hwnd);
        let mem = CreateCompatibleDC(src);
        let bmp = CreateCompatibleBitmap(src, cw, ch);
        let old = SelectObject(mem, bmp);
        let _ = BitBlt(mem, 0, 0, cw, ch, src, 0, 0, SRCCOPY);
        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = cw;
        info.bmiHeader.biHeight = ch;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        GetDIBits(
            mem,
            bmp,
            0,
            ch as u32,
            Some(bits.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );
        SelectObject(mem, old);
        let _ = DeleteObject(bmp);
        let _ = DeleteDC(mem);
        ReleaseDC(w.hwnd, src);
    }
    let mut out = Vec::new();
    let size = 54 + bits.len() as u32;
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&[0, 0, 0, 0, 54, 0, 0, 0, 40, 0, 0, 0]);
    out.extend_from_slice(&cw.to_le_bytes());
    out.extend_from_slice(&ch.to_le_bytes());
    out.extend_from_slice(&[1, 0, 32, 0, 0, 0, 0, 0]);
    out.extend_from_slice(&(bits.len() as u32).to_le_bytes());
    out.extend_from_slice(&[0; 16]);
    out.extend_from_slice(&bits);
    std::fs::write(path, out).unwrap();
}

#[test]
#[ignore = "shows the window and writes pictures; set VISOR_SHOT_DIR"]
fn screenshots_of_every_page() {
    let Ok(dir) = std::env::var("VISOR_SHOT_DIR") else {
        return;
    };
    for (theme, name) in [(Theme::Dark, "dark"), (Theme::Light, "light")] {
        for mode in ["face", "person"] {
            let w = window(theme);
            // The owner's own settings.
            let mut cfg = Config::default();
            cfg.presence.detector = mode.to_string();
            cfg.presence.confirm_wakes = false;
            cfg.presence.person_min_score = 0.7;
            cfg.chime.enabled = true;
            cfg.chime.speaker = "Speaker (Mu-so BT 62EA)".to_string();
            cfg.speaker_standby.mu_so_address = "192.168.1.42".into();
            let status = WindowStatus {
                monitor: "LG ULTRAGEAR (DISPLAY1)".into(),
                ..status_of(&cfg)
            };
            w.set_config(&cfg);
            w.set_status(status.clone());
            w.set_choices(choices());
            w.show();
            w.set_preview_state(true);
            w.set_frame(super::layout_tests::sample_frame(mode));
            let shoot = |page: &str| {
                w.paint();
                std::thread::sleep(std::time::Duration::from_millis(300));
                w.paint();
                let file = format!("{name}-{mode}-{page}.bmp");
                capture(&w, &std::path::Path::new(&dir).join(file));
            };
            shoot("1-instrument");
            // The same frame against a line set too high.
            w.set_status(WindowStatus {
                threshold: 0.5,
                person_min_area: 0.6,
                ..status
            });
            w.envelope.borrow_mut().clear();
            let mut far = super::layout_tests::sample_frame(mode);
            // A person standing back from the desk, not cut off below.
            for m in &mut far.people {
                (m.x, m.y, m.w, m.h, m.at_desk) = (250, 120, 150, 220, false);
            }
            w.set_frame(far);
            shoot("1-instrument-below");
            let (x, y) = centre(FOOT_RIGHT);
            for page in ["2-detection", "3-timing", "4-display-sound"] {
                w.on_click(x, y);
                shoot(page);
            }
            w.hide();
        }
    }
}

#[test]
#[ignore = "shows the window and writes pictures; set VISOR_SHOT_DIR"]
fn screenshots_of_the_person_rules() {
    use crate::sense::preview::PersonMark;
    let Ok(dir) = std::env::var("VISOR_SHOT_DIR") else {
        return;
    };
    let mark = |x, y, w, h, score, touches_bottom| PersonMark {
        x,
        y,
        w,
        h,
        score,
        touches_bottom,
        at_desk: false,
    };
    // Counts by size; fails on how sure; counts by the bottom-edge width.
    let fits = mark(20, 60, 270, 240, 86, false);
    let unsure = mark(330, 20, 150, 180, 62, false);
    let edge = mark(400, 330, 200, 150, 81, true);
    let scenes = [
        ("all-three", vec![fits, unsure, edge]),
        ("edge-only", vec![edge]),
        ("unsure-only", vec![unsure]),
    ];
    for (theme, name) in [(Theme::Dark, "dark"), (Theme::Light, "light")] {
        for (scene, people) in &scenes {
            let w = window(theme);
            // The owner's own settings.
            let mut cfg = Config::default();
            cfg.presence.detector = "person".to_string();
            cfg.presence.person_min_score = 0.7;
            cfg.presence.person_min_area = 0.2;
            cfg.presence.person_min_edge_width = 0.25;
            w.set_status(WindowStatus {
                monitor: "LG ULTRAGEAR (DISPLAY1)".into(),
                ..status_of(&cfg)
            });
            w.show();
            w.set_preview_state(true);
            let mut f = super::layout_tests::sample_frame("person");
            f.people = people.clone();
            w.set_frame(f);
            w.paint();
            std::thread::sleep(std::time::Duration::from_millis(300));
            w.paint();
            let file = format!("{name}-person-{scene}.bmp");
            capture(&w, &std::path::Path::new(&dir).join(file));
            w.hide();
        }
    }
}
