//! Drawing helpers every page shares: text that the layout test can see,
//! centred button labels, rounded outlines, and the C4 ghost button.

use super::*;

/// # Safety
/// Must be called inside a draw pass on `r.target`.
pub(super) unsafe fn text_at(r: &Renderer, s: &str, f: &IDWriteTextFormat, at: D2D_RECT_F, c: Rgb) {
    // SAFETY: the caller guarantees a live draw pass.
    unsafe { text_aligned(r, s, f, at, c, DWRITE_TEXT_ALIGNMENT_LEADING) }
}

/// `text_at` with another alignment, put back to leading afterwards: the
/// formats are shared by every caller.
///
/// # Safety
/// Must be called inside a draw pass on `r.target`.
pub(super) unsafe fn text_aligned(
    r: &Renderer,
    s: &str,
    f: &IDWriteTextFormat,
    at: D2D_RECT_F,
    c: Rgb,
    align: DWRITE_TEXT_ALIGNMENT,
) {
    let w = wide(s);
    // SAFETY: the caller guarantees a live draw pass.
    unsafe {
        let _ = f.SetTextAlignment(align);
        super::text_log::note(&w[..w.len() - 1], f, &at);
        if let Ok(b) = r.target.CreateSolidColorBrush(&colour(c), None) {
            r.target.DrawText(
                &w[..w.len() - 1],
                f,
                &at,
                &b,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
        let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
    }
}

/// Centred, unwrapped text, as the window's buttons draw their labels.
///
/// # Safety
/// Must be called inside a draw pass on `r.target`.
pub(super) unsafe fn centred(
    r: &Renderer,
    s: &str,
    f: &IDWriteTextFormat,
    box_: (f32, f32, f32, f32),
    c: Rgb,
) {
    let line = 17.0;
    let top = box_.1 + ((box_.3 - box_.1) - line) / 2.0;
    let at = rect(box_.0, top, box_.2, top + line);
    // SAFETY: the caller guarantees a live draw pass.
    unsafe {
        let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
        text_aligned(r, s, f, at, c, DWRITE_TEXT_ALIGNMENT_CENTER);
        let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
    }
}

/// # Safety
/// Must be called inside a draw pass on `r.target`.
pub(super) unsafe fn outline(r: &Renderer, box_: (f32, f32, f32, f32), c: Rgb, fill: Option<Rgb>) {
    let rr = D2D1_ROUNDED_RECT {
        rect: rect(box_.0, box_.1, box_.2, box_.3),
        radiusX: 6.0,
        radiusY: 6.0,
    };
    // SAFETY: the caller guarantees a live draw pass.
    unsafe {
        if let Some(f) = fill
            && let Ok(b) = r.target.CreateSolidColorBrush(&colour(f), None)
        {
            r.target.FillRoundedRectangle(&rr, &b);
        }
        if let Ok(b) = r.target.CreateSolidColorBrush(&colour(c), None) {
            r.target.DrawRoundedRectangle(&rr, &b, 1.0, None);
        }
    }
}

/// How wide `s` is in `f`, trailing spaces included, for laying out a label
/// made of pieces in different colours.
pub(super) fn text_width(s: &str, f: &IDWriteTextFormat) -> f32 {
    use windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_METRICS;
    let w = wide(s);
    // SAFETY: the shared factory and a layout over a live slice; nothing is
    // kept past this call.
    unsafe {
        let Ok(dw) = DWriteCreateFactory::<IDWriteFactory>(DWRITE_FACTORY_TYPE_SHARED) else {
            return 0.0;
        };
        let Ok(layout) = dw.CreateTextLayout(&w[..w.len() - 1], f, 1000.0, 100.0) else {
            return 0.0;
        };
        let mut m = DWRITE_TEXT_METRICS::default();
        if layout.GetMetrics(&mut m).is_err() {
            return 0.0;
        }
        m.widthIncludingTrailingWhitespace
    }
}

/// A C4 ghost button: text only, no fill, no border (design doc §4).
///
/// # Safety
/// Must be called inside a draw pass on `r.target`.
pub(super) unsafe fn ghost(r: &Renderer, label: &str, box_: (f32, f32, f32, f32), c: Rgb) {
    // SAFETY: the caller guarantees a live draw pass.
    unsafe { centred(r, label, &r.fonts.body, box_, c) }
}
