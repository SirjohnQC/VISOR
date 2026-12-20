//! The tuning window: a real top-level Win32 window, every pixel painted by us.
//!
//! **Pump-thread only.** This is a top-level window, so it belongs to the
//! thread that runs the message loop â€” the same rule (ruling F7) that put the
//! overlay windows there. It is created, drawn and destroyed from `ui::tray`'s
//! loop and never crosses a thread boundary.
//!
//! Rendering is Direct2D + DirectWrite, which cost no new dependencies: both
//! are feature flags on the `windows` crate already in the tree. That is what
//! lets a zero-dependency window still have antialiased geometry and real
//! typography instead of looking like a 2005 properties dialog.
//!
//! The render target is an `ID2D1HwndRenderTarget` rather than a device
//! context on a DXGI swap chain. The swap chain would buy per-monitor DPI v2
//! and partial presents (worth having for the 4 Hz playhead); the Hwnd target
//! is a fraction of the code and correct for a window this size. Swapping it
//! later touches only `Renderer::create`.

use crate::core::machine::Progress;
use crate::core::types::State;
use crate::sense::camera::CaptureState;
use crate::sense::preview::PreviewFrame;
use crate::ui::controls::{Axis, Scale, TIME_SNAPS, clamp_above, clamp_below, snap};
use crate::ui::signal::{
    CameraStatus, Confirmation, Envelope, SMOOTH_ALPHA, SignalState, classify, quantise, smooth,
    suggested,
};
use crate::ui::theme::{Palette, Rgb, Theme, palette};
use std::cell::Cell;
use std::cell::RefCell;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_IGNORE, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES, D2D1_DRAW_TEXT_OPTIONS_NONE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_HWND_RENDER_TARGET_PROPERTIES,
    D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES, D2D1_ROUNDED_RECT, D2D1CreateFactory,
    ID2D1Bitmap, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT, DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
    DWRITE_TEXT_ALIGNMENT, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat,
};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, PAINTSTRUCT};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA,
    GetWindowLongPtrW, HMENU, IDC_ARROW, IsIconic, IsWindowVisible, LoadCursorW, RegisterClassW,
    SW_HIDE, SW_RESTORE, SW_SHOW, SetForegroundWindow, SetWindowLongPtrW, ShowWindow, WM_CLOSE,
    WM_DESTROY, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCCREATE, WM_PAINT, WM_SIZE,
    WNDCLASSW, WS_CAPTION, WS_EX_APPWINDOW, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU,
};
use windows::core::PCWSTR;

/// Logical size from the design spec. Fixed, deliberately: a window that never
/// resizes needs no scrollbar control and every coordinate is a constant.
pub const WIN_W: f32 = 420.0;
pub const WIN_H: f32 = 696.0;
const MARGIN: f32 = 22.0;
const CONTENT_R: f32 = WIN_W - MARGIN;

const CLASS_NAME: &str = "VISOR.TuningWindow";

/// The preview plate in face mode, 320 wide; the gauge column sits beside it
/// at x354. Person modes shorten it to make room for their rails
/// (`TuningWindow::plate`).
const PLATE: (f32, f32, f32, f32) = (MARGIN, 108.0, 342.0, 348.0);
/// The preview toggle, in its two positions. One rect each, used by BOTH the
/// painter and the hit test -- two copies of these numbers is how a button
/// ends up drawn in one place and clickable in another.
///
/// With the camera shut the button is the call to action, so it sits in the
/// middle of an empty plate. Once video is running the middle of the plate is
/// the user's face, so it moves to the top corner where the picture is almost
/// always ceiling or wall.
///
/// Sized for their labels with room to spare, and the label is centred and
/// never wrapped: "Turn off preview" is about 90px of 12px Segoe UI, and the
/// old 96px button with a 12px left inset wrapped it onto a second line that
/// spilled out of the button.
const PREVIEW_BTN_IDLE: (f32, f32, f32, f32) = (110.0, 268.0, 254.0, 300.0);
const PREVIEW_BTN_LIVE: (f32, f32, f32, f32) = (212.0, 116.0, 336.0, 140.0);

/// What the mouse currently owns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Grab {
    Threshold,
    PersonRail(person_rails::Rail),
    DimLevel,
    IdleGrace,
    DimAfter,
    AwayAfter,
    DeepAfter,
}

/// The sequence rail's pixel run. Inset from the track so a handle at either
/// extreme is not half outside it.
const RAIL_LO: f32 = 29.0;
const RAIL_HI: f32 = 391.0;
/// Handle lane and track, for hit-testing.
const RAIL_TOP: f32 = 455.0;
const RAIL_BOTTOM: f32 = 505.0;
/// Smallest gap between two ladder thresholds, in seconds.
const LADDER_GAP: f32 = 5.0;

fn rail_axis() -> Axis {
    Axis {
        lo: RAIL_LO,
        hi: RAIL_HI,
        scale: Scale::Log {
            t0: 5.0,
            t1: 3600.0,
        },
    }
}

/// A duration for the timing readouts, in the same "5 s / 1 min / 1 h" style
/// as the rail's tick labels. Past an hour it is rounded to the minute: a
/// readout column has room for "+1 h 30 min" but not for seconds as well, and
/// nobody tunes a power-off delay to the second.
fn timing_text(seconds: f32) -> String {
    let tenths = (seconds * 10.0).round();
    if tenths < 600.0 && tenths % 10.0 != 0.0 {
        return format!("{:.1} s", tenths / 10.0);
    }

    let total = seconds.round() as u64;
    if total >= 3600 {
        let minutes = total.saturating_add(30) / 60;
        return match (minutes / 60, minutes % 60) {
            (h, 0) => format!("{h} h"),
            (h, m) => format!("{h} h {m} min"),
        };
    }
    match (total / 60, total % 60) {
        (0, s) => format!("{s} s"),
        (m, 0) => format!("{m} min"),
        (m, s) => format!("{m} min {s} s"),
    }
}

fn dim_axis() -> Axis {
    Axis {
        lo: 74.0,
        hi: 330.0,
        scale: Scale::Linear {
            min: 1.0,
            max: 99.0,
        },
    }
}

fn hit(r: (f32, f32, f32, f32), x: f32, y: f32) -> bool {
    x >= r.0 && x < r.2 && y >= r.1 && y < r.3
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn colour(c: Rgb) -> D2D1_COLOR_F {
    let (r, g, b) = c.to_f32();
    D2D1_COLOR_F { r, g, b, a: 1.0 }
}

fn rect(l: f32, t: f32, r: f32, b: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left: l,
        top: t,
        right: r,
        bottom: b,
    }
}

/// The cached text formats, one per level of the type scale.
///
/// No wordmark level: the native title bar already says VISOR, and a second
/// wordmark drawn under it was brand noise occupying the one row that had a
/// genuine use -- the camera status, which has to be visible at a glance and
/// has to agree with the hardware LED.
struct Fonts {
    numeral: IDWriteTextFormat,
    title: IDWriteTextFormat,
    body: IDWriteTextFormat,
    body_strong: IDWriteTextFormat,
    caption: IDWriteTextFormat,
    micro: IDWriteTextFormat,
    section: IDWriteTextFormat,
}

impl Fonts {
    fn create(dw: &IDWriteFactory) -> windows::core::Result<Fonts> {
        // Segoe UI Variable ships with Windows 11; DirectWrite falls back on
        // its own if it is missing, so no download and no bundled face.
        let make = |size: f32, weight: u16| -> windows::core::Result<IDWriteTextFormat> {
            let f = unsafe {
                dw.CreateTextFormat(
                    PCWSTR(wide("Segoe UI Variable Text").as_ptr()),
                    None,
                    DWRITE_FONT_WEIGHT(weight as i32),
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    PCWSTR(wide("en-us").as_ptr()),
                )?
            };
            unsafe {
                f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)?;
            }
            Ok(f)
        };
        let numeral = make(34.0, 300)?;
        // Uniform 36px lines (design doc §2): the font's own line box is
        // 45px, which would push the fraction into the verdict under it.
        unsafe {
            numeral.SetLineSpacing(
                windows::Win32::Graphics::DirectWrite::DWRITE_LINE_SPACING_METHOD_UNIFORM,
                36.0,
                29.0,
            )?;
        }
        Ok(Fonts {
            numeral,
            title: make(20.0, 600)?,
            body: make(13.0, 400)?,
            body_strong: make(13.0, 600)?,
            caption: make(12.0, 400)?,
            micro: make(10.5, 400)?,
            section: make(11.0, 600)?,
        })
    }
}

/// Direct2D resources. Recreated wholesale if the device is ever lost.
struct Renderer {
    target: ID2D1HwndRenderTarget,
    fonts: Fonts,
}

impl Renderer {
    fn create(
        d2d: &ID2D1Factory,
        dw: &IDWriteFactory,
        hwnd: HWND,
        w: u32,
        h: u32,
    ) -> windows::core::Result<Renderer> {
        let props = D2D1_RENDER_TARGET_PROPERTIES::default();
        let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd,
            pixelSize: windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U {
                width: w,
                height: h,
            },
            presentOptions: D2D1_PRESENT_OPTIONS_NONE,
        };
        let target = unsafe { d2d.CreateHwndRenderTarget(&props, &hwnd_props)? };
        Ok(Renderer {
            target,
            fonts: Fonts::create(dw)?,
        })
    }
}

/// Everything the window needs to draw itself.
///
/// Owned by the window via `GWLP_USERDATA`; `RefCell` because the WndProc is
/// re-entered by Windows and cannot hold a `&mut` across a call into it.
pub struct TuningWindow {
    hwnd: HWND,
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    renderer: RefCell<Option<Renderer>>,
    palette: RefCell<Palette>,
    /// The most recent preview frame, and the D2D bitmap it was uploaded into.
    frame: RefCell<Option<PreviewFrame>>,
    /// The engine's progress towards dimming, drawn across the rail.
    progress: Cell<Option<Progress>>,
    bitmap: RefCell<Option<(ID2D1Bitmap, u32, u32)>>,
    /// Whether `frame` arrived after `bitmap` was last filled.
    frame_fresh: Cell<bool>,
    /// The gauge's pixel extent from the last paint. The gauge follows the
    /// video, which is only known once a frame has been drawn, so hit-testing
    /// reads what the painter last decided rather than guess.
    gauge_extent: Cell<(f32, f32)>,
    /// Scratch BGRA buffer, reused so a 10 fps preview does not allocate
    /// per frame.
    bgra: RefCell<Vec<u8>>,
    preview_on: Cell<bool>,
    status: RefCell<WindowStatus>,
    /// The rolling min/max the verdict is judged on. Lives here rather than in
    /// the engine because it is a property of what the user is being shown,
    /// not of what VISOR is deciding.
    envelope: RefCell<Envelope>,
    confirmation: RefCell<Confirmation>,
    smoothed: Cell<Option<f32>>,
    shown: Cell<Option<f32>>,
    /// What the user is editing. Seeded from status, then owned by the window
    /// until it is saved.
    edits: Cell<Editable>,
    grab: Cell<Option<Grab>>,
    text_editor: Cell<Option<text_edit::TextEditor>>,
    timing_edits: RefCell<Vec<timing_edit::TimingEdit>>,
    /// Set on drag release; the pump drains it and writes config.toml.
    dirty: Cell<bool>,
    /// A click on Pause or Resume, drained by the pump like the preview's.
    pending_pause: Cell<Option<bool>>,
    /// Set by a click, drained by the pump. The window cannot talk to the
    /// engine itself -- it does not own the command channel -- so it leaves a
    /// note and `ui::tray` posts it.
    pending_preview: Cell<Option<bool>>,
    /// The page on show and the settings pages' working copy of the config.
    settings: RefCell<settings::SettingsState>,
}

impl TuningWindow {
    /// Create the window, hidden. Returns `None` (after logging) rather than
    /// panicking: VISOR's job is dimming, and it must keep doing it even if
    /// the window cannot be built.
    pub fn create(theme: Theme) -> Option<Box<TuningWindow>> {
        match Self::try_create(theme) {
            Ok(w) => Some(w),
            Err(e) => {
                tracing::error!(error = %e, "could not create the tuning window");
                None
            }
        }
    }

    fn try_create(theme: Theme) -> windows::core::Result<Box<TuningWindow>> {
        // SAFETY: standard factory creation; both calls either return a live
        // interface or an error, and neither takes a pointer we own.
        let d2d: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let dwrite: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };

        register_class();

        let mut me = Box::new(TuningWindow {
            hwnd: HWND(std::ptr::null_mut()),
            d2d,
            dwrite,
            renderer: RefCell::new(None),
            palette: RefCell::new(palette(theme)),
            frame: RefCell::new(None),
            progress: Cell::new(None),
            bitmap: RefCell::new(None),
            frame_fresh: Cell::new(false),
            gauge_extent: Cell::new((PLATE.1, PLATE.3)),
            bgra: RefCell::new(Vec::new()),
            preview_on: Cell::new(false),
            status: RefCell::new(WindowStatus::default()),
            envelope: RefCell::new(Envelope::new()),
            confirmation: RefCell::new(Confirmation::new()),
            smoothed: Cell::new(None),
            shown: Cell::new(None),
            edits: Cell::new(WindowStatus::default().edits()),
            grab: Cell::new(None),
            text_editor: Cell::new(None),
            timing_edits: RefCell::new(Vec::new()),
            dirty: Cell::new(false),
            pending_pause: Cell::new(None),
            pending_preview: Cell::new(None),
            settings: RefCell::new(settings::SettingsState::new()),
        });

        let class = wide(CLASS_NAME);
        let title = wide("VISOR");

        // CreateWindowExW takes the OUTER size, but every coordinate in the
        // design is a client coordinate. Passing 420x696 straight in gives a
        // client area smaller by the caption and borders -- roughly 32px of
        // the bottom, which is the whole footer -- and silently squeezes the
        // layout. Ask Windows how big the frame needs to be instead.
        let style = WS_OVERLAPPED
            | WS_CAPTION
            | WS_SYSMENU
            | WS_MINIMIZEBOX
            | windows::Win32::UI::WindowsAndMessaging::WS_CLIPCHILDREN;
        let mut outer = RECT {
            left: 0,
            top: 0,
            right: WIN_W as i32,
            bottom: WIN_H as i32,
        };
        // SAFETY: `outer` is a local RECT the call only writes into.
        unsafe {
            let _ = AdjustWindowRectEx(&mut outer, style, false, WS_EX_APPWINDOW);
        }
        // The box is passed as the creation param so the WndProc can find it
        // from the very first message; see `wndproc`'s WM_NCCREATE arm.
        let ptr: *mut TuningWindow = &mut *me;
        // SAFETY: `class`/`title` are null-terminated and outlive the call.
        // `ptr` stays valid because `me` is boxed and returned to the caller,
        // who keeps it alive for as long as the window exists.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_APPWINDOW,
                PCWSTR(class.as_ptr()),
                PCWSTR(title.as_ptr()),
                // No WS_THICKFRAME and no WS_MAXIMIZEBOX: the layout is a
                // table of constants, so the window does not resize.
                style,
                windows::Win32::UI::WindowsAndMessaging::CW_USEDEFAULT,
                windows::Win32::UI::WindowsAndMessaging::CW_USEDEFAULT,
                outer.right - outer.left,
                outer.bottom - outer.top,
                None,
                HMENU(std::ptr::null_mut()),
                None,
                Some(ptr as *const core::ffi::c_void),
            )?
        };
        me.hwnd = hwnd;
        Ok(me)
    }

    pub fn set_theme(&self, theme: Theme) {
        *self.palette.borrow_mut() = palette(theme);
        self.invalidate();
    }

    pub fn is_visible(&self) -> bool {
        // SAFETY: `self.hwnd` is live for as long as this struct is.
        unsafe { IsWindowVisible(self.hwnd).as_bool() }
    }

    /// A preview frame from the engine.
    ///
    /// This is also where the measurement is taken: the envelope gets the RAW
    /// ratio (its job is to catch the dips smoothing would hide) while the
    /// number on screen gets the smoothed, dead-banded one.
    pub fn set_frame(&self, frame: PreviewFrame) {
        if !self.preview_on.get() {
            return;
        }
        let now = std::time::Instant::now();
        match gauge::reading(&frame, self.person_mode(), &self.desk_rule()) {
            Some(r) => {
                self.envelope.borrow_mut().push(now, r);
                let sm = smooth(self.smoothed.get(), r, SMOOTH_ALPHA);
                self.smoothed.set(Some(sm));
                self.shown.set(Some(quantise(self.shown.get(), sm)));
            }
            None => {
                // No face is not a reading of zero -- recording one would drag
                // the envelope minimum to the floor and make every threshold
                // look unsafe. Just let the window age out.
                self.envelope.borrow_mut().expire(now);
                self.smoothed.set(None);
                self.shown.set(None);
            }
        }
        *self.frame.borrow_mut() = Some(frame);
        self.frame_fresh.set(true);
        if self.is_visible() {
            self.invalidate();
        }
    }

    /// The engine's progress towards dimming. Repaints on every call while
    /// the clock is running, so the bar glides rather than jumping once per
    /// engine tick; otherwise only when it changed.
    pub fn set_progress(&self, progress: Option<Progress>) {
        let changed = self.progress.replace(progress) != progress;
        let moving = progress.is_some_and(|p| p.running);
        if (changed || moving) && self.is_visible() {
            self.invalidate();
        }
    }

    /// State, threshold and display diagnostics, pushed by the pump each tick.
    pub fn set_status(&self, status: WindowStatus) {
        // Every field, including the four durations: a check that skipped
        // them left a hand-edited timeout showing its old value after a
        // reload.
        let changed = *self.status.borrow() != status;
        if changed {
            // Never reseed while the user has hold of something, or the handle
            // jumps out from under the mouse. Nor while there are unsaved
            // edits: the pump is about to write them, and the config it is
            // pushing is the one they replace.
            if self.grab.get().is_none() && !self.dirty.get() {
                self.edits.set(status.edits());
            }
            // The gauge measures something else now; readings of the old
            // quantity would only mislead.
            if self.status.borrow().detector != status.detector {
                self.envelope.borrow_mut().clear();
                self.smoothed.set(None);
                self.shown.set(None);
            }
            *self.status.borrow_mut() = status;
            if self.is_visible() {
                self.invalidate();
            }
        }
    }

    /// Put the handles back on the values VISOR is running, after a save
    /// that failed. `take_edits` already cleared `dirty`, and an unchanged
    /// status never reseeds them, so they would keep showing the refused values.
    pub fn revert_edits(&self, running: Editable) {
        if self.grab.get().is_none() && !self.dirty.get() {
            self.edits.set(running);
            self.invalidate();
        }
    }

    /// The current edits, and whether they need saving. Drained by the pump.
    pub fn take_edits(&self) -> Option<Editable> {
        if self.dirty.replace(false) {
            Some(self.edits.get())
        } else {
            None
        }
    }

    /// The measurement, as the window will draw it.
    fn signal(&self) -> (SignalState, Option<f32>, Option<f32>) {
        let threshold = self.threshold_now();
        let cam = if !self.preview_on.get() {
            CameraStatus::Closed
        } else if self.frame.borrow().is_some() {
            CameraStatus::Live
        } else {
            CameraStatus::Unavailable
        };
        let low = self.envelope.borrow().min();
        let mut state = classify(cam, low, threshold);
        // A body cut off by the bottom edge counts however small it is, so the
        // instrument must not colour it as failing.
        let edge = self
            .frame
            .borrow()
            .as_ref()
            .is_some_and(|f| counts_by_edge(f, self.person_mode(), &self.desk_rule()));
        if edge && matches!(state, SignalState::Below | SignalState::Marginal) {
            state = SignalState::Good;
        }
        (state, self.shown.get(), low)
    }

    /// A click asked to pause (`true`) or resume (`false`). Drained by the pump.
    pub fn take_pause_request(&self) -> Option<bool> {
        self.pending_pause.take()
    }

    /// A click asked to turn the preview on or off; `None` if nothing is
    /// waiting. Drained by the pump, which owns the command channel.
    pub fn take_preview_request(&self) -> Option<bool> {
        self.pending_preview.take()
    }

    /// Told by the pump what actually happened, so the button label and the
    /// engine can never disagree.
    pub fn set_preview_state(&self, on: bool) {
        self.preview_on.set(on);
        if !on {
            *self.frame.borrow_mut() = None;
            self.envelope.borrow_mut().clear();
            self.smoothed.set(None);
            self.shown.set(None);
            self.confirmation.borrow_mut().cancel();
        } else {
            // A fresh look starts a fresh confirmation.
            self.envelope.borrow_mut().clear();
            self.confirmation
                .borrow_mut()
                .restart(std::time::Instant::now());
        }
        self.invalidate();
    }

    pub fn show(&self) {
        // SAFETY: `self.hwnd` is live for as long as this struct is.
        unsafe {
            let command = if IsIconic(self.hwnd).as_bool() {
                SW_RESTORE
            } else {
                SW_SHOW
            };
            let _ = ShowWindow(self.hwnd, command);
            // Windows can apply the launcher's show state to the first call.
            // Check the resulting state before treating the window as open.
            if !self.is_visible() || IsIconic(self.hwnd).as_bool() {
                let _ = ShowWindow(self.hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(self.hwnd);
        }
        self.invalidate();
    }

    pub fn hide(&self) {
        self.cancel_text_editor();
        // Never leave the camera held open behind an invisible window. The
        // request goes through the pump like any other, so the engine and the
        // LED agree with what the user can see.
        if self.preview_on.get() {
            self.pending_preview.set(Some(false));
        }
        // SAFETY: as above.
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    fn preview_btn(&self) -> (f32, f32, f32, f32) {
        if self.preview_on.get() {
            PREVIEW_BTN_LIVE
        } else if self.rails().is_empty() {
            PREVIEW_BTN_IDLE
        } else {
            let bottom = self.plate().3;
            (
                PREVIEW_BTN_IDLE.0,
                bottom - 46.0,
                PREVIEW_BTN_IDLE.2,
                bottom - 14.0,
            )
        }
    }

    fn invalidate(&self) {
        // SAFETY: `self.hwnd` is live; a null rect invalidates the whole
        // client area.
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(self.hwnd, None, false);
        }
    }

    fn paint(&self) {
        let mut slot = self.renderer.borrow_mut();
        if slot.is_none() {
            match Renderer::create(
                &self.d2d,
                &self.dwrite,
                self.hwnd,
                WIN_W as u32,
                WIN_H as u32,
            ) {
                Ok(r) => *slot = Some(r),
                Err(e) => {
                    tracing::error!(error = %e, "could not create the render target");
                    return;
                }
            }
        }
        let Some(r) = slot.as_ref() else { return };
        let p = *self.palette.borrow();

        // SAFETY: a standard Direct2D draw pass. Every call below targets the
        // render target created above and is bracketed by Begin/EndDraw.
        unsafe {
            r.target.BeginDraw();
            r.target.Clear(Some(&colour(p.bg)));
            if self.page() == settings::Page::Instrument {
                self.draw_chrome(r, &p);
            } else {
                self.draw_settings(r, &p);
            }
            self.draw_footer(r, &p);
            // A lost device shows up here; dropping the renderer makes the
            // next paint rebuild it rather than drawing into a dead target.
            if r.target.EndDraw(None, None).is_err() {
                drop(slot);
                *self.renderer.borrow_mut() = None;
                // The cached bitmap belongs to the dead target.
                *self.bitmap.borrow_mut() = None;
            }
        }
    }
}

/// The top of the gauge's scale. Real faces live in 0.05..0.45; 0.60 gives
/// headroom without wasting two thirds of the column.
const GAUGE_TOP: f32 = 0.60;

impl Drop for TuningWindow {
    fn drop(&mut self) {
        if !self.hwnd.0.is_null() {
            // SAFETY: destroyed exactly once, here.
            unsafe {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

mod class;
mod copy;
mod draw_kit;
mod gauge;
mod input;
mod paint;
mod person_rails;
mod person_rules;
mod preview_draw;
mod settings;
mod settings_draw;
mod status;
mod text_edit;
mod text_log;
mod timing_edit;

use class::*;
use copy::*;
use draw_kit::text_at;
use gauge::*;
use preview_draw::{Fit, draw_overlays};
pub use settings::{Choices, apply_edits, apply_settings};
pub use status::{Editable, WindowStatus, status_of};

#[cfg(test)]
mod layout_tests;
#[cfg(test)]
mod pages_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod timing_tests;
