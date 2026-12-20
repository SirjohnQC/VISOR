use super::*;
use crate::ui::window::preview_draw::person_stroke;

#[test]
fn the_window_is_the_size_the_design_specifies() {
    assert_eq!((WIN_W, WIN_H), (420.0, 696.0));
}

#[test]
#[ignore = "shows a real window; run this test alone with hidden process startup"]
fn tuning_window_opens_and_restores_after_hidden_startup() {
    use windows::Win32::UI::WindowsAndMessaging::SW_MINIMIZE;

    let w = window(Theme::Dark);
    w.show();
    // SAFETY: the test owns this live window on the current thread.
    unsafe {
        assert!(
            IsWindowVisible(w.hwnd).as_bool(),
            "first show must reveal the window"
        );
        let _ = ShowWindow(w.hwnd, SW_MINIMIZE);
        assert!(IsIconic(w.hwnd).as_bool());
        w.show();
        assert!(w.is_visible());
        assert!(
            !IsIconic(w.hwnd).as_bool(),
            "show must restore a minimized window"
        );
        w.show();
        assert!(w.is_visible(), "repeating show must keep it open");
        w.hide();
        assert!(!w.is_visible());
    }
}

/// Run explicitly:
/// `cargo test --lib tuning_window_is_visible_by_eye -- --ignored --nocapture`
#[test]
#[ignore = "manual: shows the window and needs a human to look at it"]
fn tuning_window_is_visible_by_eye() {
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
    };
    let themes = [Theme::Dark, Theme::Oled, Theme::Light];
    let w = window(Theme::Dark);
    w.show();
    for theme in themes {
        println!("showing {theme:?} for 4s");
        w.set_theme(theme);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
        while std::time::Instant::now() < deadline {
            let mut msg = MSG::default();
            // SAFETY: a standard pump; `msg` is a valid owned MSG.
            while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                // SAFETY: `msg` was just filled by a successful PeekMessageW.
                unsafe {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
    }
    w.hide();
}

pub(super) fn frame(w: u32, h: u32, face_h: u32) -> PreviewFrame {
    PreviewFrame {
        width: w,
        height: h,
        luma: (0..(w * h)).map(|i| (i % 255) as u8).collect(),
        faces: vec![crate::sense::preview::FaceBox {
            x: w / 4,
            y: h / 4,
            w: face_h / 2,
            h: face_h,
        }],
        people: Vec::new(),
    }
}

#[test]
fn the_button_is_clickable_where_it_is_drawn() {
    // One rect feeds both the painter and the hit test. Two copies of
    // these numbers is exactly how a button ends up drawn in one place
    // and clickable in another.
    let (l, t, r, b) = PREVIEW_BTN_IDLE;
    assert!(
        hit(PREVIEW_BTN_IDLE, (l + r) / 2.0, (t + b) / 2.0),
        "centre"
    );
    assert!(hit(PREVIEW_BTN_IDLE, l, t), "top-left corner is inside");
    assert!(!hit(PREVIEW_BTN_IDLE, r, b), "bottom-right is exclusive");
    assert!(!hit(PREVIEW_BTN_IDLE, l - 1.0, (t + b) / 2.0));
    // Both positions sit within the plate they are drawn on.
    for (bl, bt, br, bb) in [PREVIEW_BTN_IDLE, PREVIEW_BTN_LIVE] {
        assert!(
            bl >= PLATE.0 && br <= PLATE.2 && bt >= PLATE.1 && bb <= PLATE.3,
            "button {bl},{bt},{br},{bb} escapes the plate"
        );
    }
    // The live position must clear the middle of the plate, or it lands on
    // the face it is supposed to let you see.
    let (_, _, _, live_bottom) = PREVIEW_BTN_LIVE;
    assert!(
        live_bottom < (PLATE.1 + PLATE.3) / 2.0,
        "the live button must stay out of the centre of the frame"
    );
}

#[test]
fn clicking_the_button_asks_the_engine_rather_than_acting() {
    // The window does not own the camera or the command channel. It
    // leaves a note; the pump posts it. That is what keeps the label, the
    // engine and the camera LED from ever disagreeing.
    let w = window(Theme::Dark);
    assert_eq!(w.take_preview_request(), None, "nothing pending at rest");

    let (l, t, r, b) = PREVIEW_BTN_IDLE;
    w.on_click((l + r) / 2.0, (t + b) / 2.0);
    assert_eq!(w.take_preview_request(), Some(true));
    assert_eq!(w.take_preview_request(), None, "draining consumes it");

    // Once live the button MOVES off the middle of the plate, because the
    // middle of the plate is now the user's face. The old spot must go
    // dead and the new one must work.
    w.set_preview_state(true);
    w.on_click((l + r) / 2.0, (t + b) / 2.0);
    assert_eq!(
        w.take_preview_request(),
        None,
        "the idle position must not stay clickable once the button moved"
    );
    let (l2, t2, r2, b2) = PREVIEW_BTN_LIVE;
    w.on_click((l2 + r2) / 2.0, (t2 + b2) / 2.0);
    assert_eq!(w.take_preview_request(), Some(false), "it toggles");
}

#[test]
fn a_click_outside_the_button_does_nothing() {
    let w = window(Theme::Dark);
    w.on_click(5.0, 5.0);
    w.on_click(WIN_W - 5.0, WIN_H - 5.0);
    assert_eq!(w.take_preview_request(), None);
}

#[test]
fn hiding_the_window_gives_the_camera_back() {
    // The one rule that must not have an exception: no path may leave the
    // lens held open behind a window nobody can see.
    let w = window(Theme::Dark);
    w.set_preview_state(true);
    let _ = w.take_preview_request();
    w.hide();
    assert_eq!(
        w.take_preview_request(),
        Some(false),
        "hiding must release the camera"
    );
}

#[test]
fn hiding_a_window_that_never_held_the_camera_asks_for_nothing() {
    let w = window(Theme::Dark);
    w.hide();
    assert_eq!(w.take_preview_request(), None);
}

#[test]
fn a_frame_is_drawn_letterboxed_without_crashing() {
    // Exercises the whole upload path -- luminance expanded to BGRA, the
    // bitmap created then reused, the brackets scaled onto it -- at two
    // aspect ratios, because the letterbox arithmetic is where cropping
    // would silently creep back in.
    let w = window(Theme::Dark);
    w.set_preview_state(true);
    w.set_frame(frame(640, 480, 120)); // 4:3, fills the plate
    w.paint();
    assert!(w.bitmap.borrow().is_some(), "a bitmap should be cached");

    w.set_frame(frame(640, 360, 90)); // 16:9, letterboxed
    w.paint();
    let cached = w.bitmap.borrow().as_ref().map(|(_, bw, bh)| (*bw, *bh));
    assert_eq!(
        cached,
        Some((640, 360)),
        "the bitmap follows the frame size"
    );

    // Same size again must reuse rather than recreate.
    w.set_frame(frame(640, 360, 60));
    w.paint();
    assert_eq!(
        w.bitmap.borrow().as_ref().map(|(_, bw, bh)| (*bw, *bh)),
        Some((640, 360))
    );
}

#[test]
fn a_malformed_frame_is_refused_rather_than_read_past() {
    let w = window(Theme::Dark);
    w.set_preview_state(true);
    w.set_frame(PreviewFrame {
        width: 64,
        height: 64,
        luma: vec![7; 10], // far too short for what it claims
        faces: Vec::new(),
        people: Vec::new(),
    });
    w.paint(); // must not panic or read out of bounds
    assert!(w.bitmap.borrow().is_none(), "nothing should be uploaded");
}

#[test]
fn turning_the_preview_off_drops_the_last_frame() {
    // Otherwise the plate keeps showing a picture of the user beside a
    // chip that says the camera is off.
    let w = window(Theme::Dark);
    w.set_preview_state(true);
    w.set_frame(frame(64, 48, 12));
    assert!(w.frame.borrow().is_some());
    w.set_preview_state(false);
    w.set_frame(frame(64, 48, 12));
    assert!(w.frame.borrow().is_none(), "a stale frame is not a preview");
}

#[test]
fn progress_is_stored_and_cleared() {
    let w = window(Theme::Dark);
    let p = Progress {
        at: std::time::Instant::now(),
        secs: 12.0,
        running: true,
    };
    w.set_progress(Some(p));
    assert_eq!(w.progress.get(), Some(p));
    w.set_progress(None);
    assert_eq!(w.progress.get(), None, "paused: no bar at all");
}

#[test]
fn capture_status_updates_without_the_preview() {
    let w = window(Theme::Dark);
    for capture in [
        CaptureState::Starting,
        CaptureState::Streaming,
        CaptureState::Unavailable,
        CaptureState::Closed,
    ] {
        w.set_status(WindowStatus {
            capture,
            ..WindowStatus::default()
        });
        assert_eq!(w.status.borrow().capture, capture);
        assert!(!w.preview_on.get());
    }
}

pub(super) fn window(theme: Theme) -> Box<TuningWindow> {
    TuningWindow::create(theme).expect("could not create the tuning window")
}

/// Where the gauge's threshold grip is drawn, as the painter last placed it.
fn grip_y(w: &TuningWindow) -> f32 {
    let (gt, gb) = w.gauge_extent.get();
    gauge_axis(gt, gb, w.person_mode()).pixel_of(w.threshold_now())
}

#[test]
fn the_threshold_follows_the_pointer_and_survives_release() {
    let w = window(Theme::Dark);
    let start = w.edits.get().threshold;

    // Grab it where it is drawn, then drag upward (a smaller pixel y).
    let y = grip_y(&w);
    assert_eq!(w.hit_handle(370.0, y), Some(Grab::Threshold));
    w.on_click(370.0, y);
    w.drag_to(370.0, y - 40.0);

    let moved = w.edits.get().threshold;
    assert!(moved > start, "dragging up must raise the line: {moved}");
    assert!(w.take_edits().is_none(), "not saved until released");
    w.end_drag();
    assert_eq!(w.take_edits().map(|e| e.threshold), Some(moved));
    assert!(w.take_edits().is_none(), "draining consumes it");
}

#[test]
fn the_threshold_cannot_leave_the_scale() {
    let w = window(Theme::Dark);
    let (gt, gb) = w.gauge_extent.get();
    w.on_click(370.0, grip_y(&w));
    w.drag_to(370.0, gb + 500.0);
    assert!(w.edits.get().threshold >= 0.02, "0.0 would match noise");
    w.drag_to(370.0, gt - 500.0);
    assert!(
        w.edits.get().threshold <= GAUGE_TOP,
        "off the top of the gauge"
    );
}

#[test]
fn in_person_mode_the_gauge_sets_how_close_counts() {
    let w = window(Theme::Dark);
    w.set_status(WindowStatus {
        detector: "person".into(),
        person_min_area: 0.2,
        ..WindowStatus::default()
    });
    let face = w.edits.get().threshold;
    let (gt, gb) = w.gauge_extent.get();
    let axis = gauge_axis(gt, gb, true);
    w.on_click(370.0, axis.pixel_of(0.2));
    w.drag_to(370.0, axis.pixel_of(0.35));
    w.end_drag();
    let e = w.take_edits().unwrap();
    assert!(
        (e.person_min_area - 0.35).abs() < 0.011,
        "{}",
        e.person_min_area
    );
    assert_eq!(e.threshold, face, "the face setting is not touched");
}

#[test]
fn use_sets_the_suggested_line_and_saves_it() {
    let w = window(Theme::Dark);
    w.set_status(WindowStatus {
        threshold: 0.5,
        ..WindowStatus::default()
    });
    w.set_preview_state(true);
    w.set_frame(frame(640, 480, 120)); // a 0.25 face against a 0.50 line
    let (signal, _, low) = w.signal();
    let v = use_value(signal, low).expect("the line is too high");
    let (l, t, r, b) = w.use_btn();
    w.on_click((l + r) / 2.0, (t + b) / 2.0);
    assert_eq!(w.take_edits().map(|e| e.threshold), Some(v));
}

#[test]
fn moving_the_camera_marker_slides_the_whole_sequence() {
    // The three ladder values are stored RELATIVE to idle_grace, so this
    // falls out of the representation. Asserting it pins the behaviour
    // against someone later "fixing" them to be absolute.
    let w = window(Theme::Dark);
    let before = w.edits.get();
    let a = rail_axis();

    let x = a.pixel_of(before.idle_grace);
    assert_eq!(w.hit_handle(x, 469.0), Some(Grab::IdleGrace));
    w.on_click(x, 469.0);
    w.drag_to(a.pixel_of(60.0), 469.0);
    w.end_drag();

    let after = w.edits.get();
    assert!(after.idle_grace > before.idle_grace, "the camera moved");
    assert_eq!(
        after.dim_after, before.dim_after,
        "relative values untouched"
    );
    assert_eq!(after.away_after, before.away_after);
    assert_eq!(after.deep_after, before.deep_after);
}

#[test]
fn a_ladder_marker_stops_dead_against_its_neighbour() {
    // Hard clamp, not cascade: dragging dim past black must not silently
    // shove black further out. You went to change one number.
    let w = window(Theme::Dark);
    let before = w.edits.get();
    let a = rail_axis();

    let x = a.pixel_of(before.idle_grace + before.dim_after);
    assert_eq!(w.hit_handle(x, 469.0), Some(Grab::DimAfter));
    w.on_click(x, 469.0);
    // Aim far past black.
    w.drag_to(a.pixel_of(before.idle_grace + before.deep_after), 469.0);
    w.end_drag();

    let after = w.edits.get();
    assert!(after.dim_after < after.away_after, "order must hold");
    assert_eq!(
        after.away_after, before.away_after,
        "the neighbour must not have been pushed"
    );
}

#[test]
fn a_status_push_does_not_yank_the_handle_out_of_your_hand() {
    // The pump pushes status every 250ms. Mid-drag that would reseat the
    // value from config and the handle would snap back under the mouse.
    let w = window(Theme::Dark);
    let y = grip_y(&w);
    w.on_click(370.0, y);
    w.drag_to(370.0, y - 30.0);
    let held = w.edits.get().threshold;

    w.set_status(WindowStatus {
        threshold: 0.42,
        dim_level: 77,
        ..WindowStatus::default()
    });
    assert_eq!(w.edits.get().threshold, held, "the drag wins");

    // And after release, unsaved edits still win until they are drained.
    w.end_drag();
    w.set_status(WindowStatus {
        threshold: 0.42,
        monitor: "x".into(),
        ..WindowStatus::default()
    });
    assert_eq!(w.edits.get().threshold, held, "unsaved edits are not stale");

    // Once drained, a push seeds normally again.
    let _ = w.take_edits();
    w.set_status(WindowStatus {
        threshold: 0.42,
        monitor: "y".into(),
        ..WindowStatus::default()
    });
    assert_eq!(w.edits.get().threshold, 0.42);
}

#[test]
fn the_dim_slider_snaps_to_fives() {
    // Nobody wants to hunt for 37%.
    let w = window(Theme::Dark);
    w.on_click(dim_axis().pixel_of(20.0), 556.0);
    w.drag_to(dim_axis().pixel_of(63.0), 556.0);
    let v = w.edits.get().dim_level;
    assert_eq!(v % 5, 0, "snapped to a five: {v}");
    assert!((60..=65).contains(&v), "near where it was dragged: {v}");
    w.end_drag();
    assert_eq!(w.take_edits().map(|e| e.dim_level), Some(v));
}

#[test]
fn clicking_empty_space_grabs_nothing() {
    let w = window(Theme::Dark);
    assert_eq!(w.hit_handle(200.0, 418.0), None, "between sections");
    assert_eq!(w.hit_handle(10.0, 690.0), None, "the footer");
    w.on_click(200.0, 418.0);
    w.drag_to(200.0, 300.0); // a drag with nothing held must do nothing
    w.end_drag();
    assert!(w.take_edits().is_none(), "nothing was edited");
}

#[test]
fn double_clicking_a_time_shows_and_saves_whole_seconds() {
    use crate::config::Config;
    use std::time::Duration;
    use windows::Win32::UI::WindowsAndMessaging::{
        GW_CHILD, GetWindow, GetWindowTextW, SendMessageW, SetWindowTextW, WM_KEYDOWN,
        WM_LBUTTONDBLCLK,
    };

    let w = window(Theme::Dark);
    let mut cfg = Config::default();
    cfg.presence.away_after = Duration::new(24 * 60, 328_857_422);
    cfg.presence.deep_after = Duration::from_secs(30 * 60);
    w.set_config(&cfg);
    unsafe {
        SendMessageW(
            w.hwnd,
            WM_LBUTTONDBLCLK,
            WPARAM(0),
            LPARAM(225 | (530 << 16)),
        );
        let edit = GetWindow(w.hwnd, GW_CHILD).expect("inline time editor");
        let mut text = [0; 64];
        let len = GetWindowTextW(edit, &mut text) as usize;
        assert_eq!(String::from_utf16_lossy(&text[..len]), "24m");
        assert!(w.take_timing_edits().is_empty());
        SetWindowTextW(edit, PCWSTR(wide("2m31s 600ms").as_ptr())).unwrap();
        SendMessageW(edit, WM_KEYDOWN, WPARAM(13), LPARAM(0));
        assert!(GetWindow(w.hwnd, GW_CHILD).is_err(), "the editor closed");
    }
    let edits = w.take_timing_edits();
    assert_eq!(edits.len(), 1);
    edits[0].apply(&mut cfg);
    assert_eq!(cfg.presence.away_after, Duration::from_secs(152));
    assert_eq!(cfg.presence.dim_after, Config::default().presence.dim_after);
    assert!(w.take_timing_edits().is_empty());
}

#[test]
fn invalid_time_stays_open_and_escape_discards_the_edit() {
    use windows::Win32::UI::WindowsAndMessaging::{
        GW_CHILD, GetWindow, SendMessageW, SetWindowTextW, WM_KEYDOWN, WM_LBUTTONDBLCLK,
    };

    let w = window(Theme::Dark);
    unsafe {
        SendMessageW(
            w.hwnd,
            WM_LBUTTONDBLCLK,
            WPARAM(0),
            LPARAM(130 | (530 << 16)),
        );
        let edit = GetWindow(w.hwnd, GW_CHILD).expect("inline time editor");
        for (input, error) in [
            ("later", "Use a time like 2m30s."),
            ("2m30s", "Use Dim < Black < Power off."),
        ] {
            SetWindowTextW(edit, PCWSTR(wide(input).as_ptr())).unwrap();
            SendMessageW(edit, WM_KEYDOWN, WPARAM(13), LPARAM(0));
            assert_eq!(GetWindow(w.hwnd, GW_CHILD).unwrap(), edit);
            assert_eq!(w.settings.borrow().error.as_deref(), Some(error));
            assert!(w.take_timing_edits().is_empty());
        }
        SendMessageW(edit, WM_KEYDOWN, WPARAM(27), LPARAM(0));
        assert!(GetWindow(w.hwnd, GW_CHILD).is_err());
    }
    assert!(w.settings.borrow().error.is_none());
    assert!(w.take_timing_edits().is_empty());
}

#[test]
fn timing_readouts_show_units_and_values_beyond_the_rail() {
    assert_eq!(timing_text(21.203), "21.2 s");
    assert_eq!(timing_text(45.0), "45 s");
    assert_eq!(timing_text(59.99), "1 min");
    assert_eq!(timing_text(75.0), "1 min 15 s");
    assert_eq!(timing_text(12.0 * 3600.0), "12 h");
    assert_eq!(timing_text(5400.0), "1 h 30 min");
    // Past an hour, seconds round to the nearest minute.
    assert_eq!(timing_text(3600.0 + 29.0), "1 h");
    assert_eq!(timing_text(3600.0 + 31.0), "1 h 1 min");
    assert_eq!(timing_text(3599.6), "1 h");
}

#[test]
fn painting_does_not_crash() {
    // The paint path -- render target creation, eight text formats, the
    // clipped rail layer -- had never executed before this test. All of it
    // fails softly by design (VISOR must keep dimming), so without this a
    // window that draws nothing at all looks exactly like a working one.
    let w = window(Theme::Oled);
    // With a progress bar, so its draw path runs too.
    w.set_progress(Some(Progress {
        at: std::time::Instant::now(),
        secs: 40.0,
        running: true,
    }));
    w.paint();
    w.set_theme(Theme::Light);
    w.paint();
    assert!(
        w.renderer.borrow().is_some(),
        "a successful paint must leave a live render target behind"
    );
}

#[test]
fn a_tuning_window_can_be_created_and_starts_hidden() {
    // Creation is the part that fails on a bad window class or a missing
    // D2D factory, and it fails silently by design (VISOR must keep
    // dimming), so a test is the only thing that would notice.
    let w = window(Theme::Dark);
    assert!(!w.is_visible(), "must not appear until asked for");
    assert!(!w.hwnd.0.is_null(), "a real HWND was created");
}

/// The width DirectWrite gives `s` in the window's caption face.
fn caption_width(s: &str) -> f32 {
    // SAFETY: standard factory and layout creation; every pointer passed is
    // a live local.
    unsafe {
        let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).unwrap();
        let fonts = Fonts::create(&dw).unwrap();
        let text: Vec<u16> = s.encode_utf16().collect();
        let layout = dw
            .CreateTextLayout(&text, &fonts.caption, 1000.0, 100.0)
            .unwrap();
        let mut m = Default::default();
        layout.GetMetrics(&mut m).unwrap();
        m.width
    }
}

#[test]
fn every_button_label_fits_inside_its_button() {
    // "Turn off preview" used to wrap onto a second line that spilled out of
    // its 96px button. Measured with the real font, so a narrower button or a
    // longer label fails here rather than on screen.
    for (label, b) in [
        ("Turn on preview", PREVIEW_BTN_IDLE),
        ("Turn off preview", PREVIEW_BTN_LIVE),
        ("Resume", super::settings_draw::FOOT_LEFT),
        ("Settings \u{2192}", super::settings_draw::FOOT_RIGHT),
        ("Use 0.11", window(Theme::Dark).use_btn()),
    ] {
        let room = b.2 - b.0 - 16.0;
        let w = caption_width(label);
        assert!(
            w <= room,
            "{label:?} is {w:.0}px; the button leaves {room:.0}px"
        );
    }
}

#[test]
fn person_boxes_map_from_frame_pixels_onto_the_plate() {
    // A 640x480 frame on the plate is scaled by 0.5 and offset; a box at
    // (100, 40) sized 200x300 lands at half size from that offset.
    let fit = Fit {
        dx: 30.0,
        dy: 120.0,
        scale: 0.5,
    };
    assert_eq!(fit.rect(100, 40, 200, 300), (80.0, 140.0, 180.0, 290.0));
    assert_eq!(fit.rect(0, 0, 0, 0), (30.0, 120.0, 30.0, 120.0));
}

/// Relative luminance, as WCAG defines it, for a contrast check.
fn luminance(c: Rgb) -> f32 {
    let lin = |v: f32| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    let (r, g, b) = c.to_f32();
    0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
}

fn contrast(a: Rgb, b: Rgb) -> f32 {
    let (hi, lo) = {
        let (x, y) = (luminance(a), luminance(b));
        (x.max(y), x.min(y))
    };
    (hi + 0.05) / (lo + 0.05)
}

#[test]
fn person_boxes_read_on_the_plate_in_every_theme() {
    // The plate is dark in every theme, so a box chosen from the window's own
    // light-theme text colour would vanish on it. Both looks must read, and
    // the one that passes the desk rule must stand out from the one that
    // does not.
    for theme in [Theme::Light, Theme::Dark, Theme::Oled] {
        let p = palette(theme);
        let (at, at_w) = person_stroke(&p, true);
        let (not, not_w) = person_stroke(&p, false);
        assert!(contrast(at, p.plate) >= 7.0, "{theme:?} at desk");
        assert!(contrast(not, p.plate) >= 3.0, "{theme:?} not at desk");
        assert!(luminance(at) > luminance(not), "{theme:?}");
        assert!(at_w > not_w, "{theme:?}");
    }
}

#[test]
fn a_frame_with_people_paints_in_every_theme() {
    for theme in [Theme::Light, Theme::Dark, Theme::Oled] {
        let w = window(theme);
        w.set_preview_state(true);
        let mut f = frame(64, 48, 10);
        f.people = vec![
            crate::sense::preview::PersonMark {
                x: 8,
                y: 16,
                w: 40,
                h: 32,
                score: 85,
                touches_bottom: true,
                at_desk: true,
            },
            crate::sense::preview::PersonMark {
                x: 50,
                y: 4,
                w: 6,
                h: 12,
                score: 31,
                touches_bottom: false,
                at_desk: false,
            },
        ];
        w.set_frame(f);
        w.paint(); // must not panic
    }
}

#[test]
fn a_new_timeout_from_the_config_reaches_the_rail() {
    let w = window(Theme::Dark);
    w.set_status(WindowStatus {
        deep_after: 1180.0,
        ..WindowStatus::default()
    });
    assert_eq!(w.edits.get().deep_after, 1180.0);
}

#[test]
fn a_body_cut_off_below_reads_as_counted_not_failing() {
    let w = window(Theme::Dark);
    w.set_status(WindowStatus {
        detector: "person".into(),
        person_min_area: 0.7,
        ..WindowStatus::default()
    });
    w.set_preview_state(true);
    // A torso at the desk, cut off below, filling 0.30 against a 0.70 line.
    w.set_frame(super::layout_tests::sample_frame("person"));
    assert_eq!(w.signal().0, SignalState::Good);
}

#[test]
fn a_person_rail_follows_the_pointer_in_whole_percent_and_saves_on_release() {
    let w = window(Theme::Dark);
    w.set_status(WindowStatus {
        detector: "person".into(),
        person_min_score: 0.7,
        person_min_edge_width: 0.25,
        ..WindowStatus::default()
    });
    let rail = super::person_rails::Rail::Sure;
    let y = super::person_rails::rail_top(0, 2) + 12.0;
    let a = rail.axis();
    // A click on the track puts the handle there.
    w.on_click(a.pixel_of(0.553), y);
    assert_eq!(w.edits.get().person_min_score, 0.55);
    assert!(w.take_edits().is_none(), "not saved until released");
    w.drag_to(a.pixel_of(0.8), y);
    w.end_drag();
    let e = w.take_edits().unwrap();
    assert_eq!(e.person_min_score, 0.8);
    assert_eq!(e.person_min_edge_width, 0.25, "the other rail is untouched");
    // The width rail is the second row.
    let y2 = super::person_rails::rail_top(1, 2) + 12.0;
    assert_eq!(
        w.hit_handle(a.pixel_of(0.3), y2),
        Some(Grab::PersonRail(super::person_rails::Rail::Width))
    );
}

#[test]
fn a_refused_save_puts_the_handles_back_on_the_running_values() {
    let w = window(Theme::Dark);
    let running = w.edits.get();
    let mut moved = running;
    moved.dim_level = (running.dim_level + 7) % 100;
    w.edits.set(moved);
    w.dirty.set(true);
    assert!(w.take_edits().is_some());
    w.revert_edits(running);
    assert_eq!(w.edits.get().dim_level, running.dim_level);
}
