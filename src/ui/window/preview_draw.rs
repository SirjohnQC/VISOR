//! What is drawn over the video on the preview plate: the person boxes and
//! the face brackets.

use super::person_rules::{judge, label, reason};
use super::*;
use crate::sense::person::DeskRule;
use windows::Win32::Graphics::Direct2D::ID2D1StrokeStyle;

/// Where the video sits on the plate: its top-left corner and the scale
/// from frame pixels to plate pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Fit {
    pub dx: f32,
    pub dy: f32,
    pub scale: f32,
}

impl Fit {
    /// A rectangle in frame pixels, as `(left, top, right, bottom)` on the
    /// plate.
    pub(super) fn rect(&self, x: u32, y: u32, w: u32, h: u32) -> (f32, f32, f32, f32) {
        let (l, t) = (
            self.dx + x as f32 * self.scale,
            self.dy + y as f32 * self.scale,
        );
        (l, t, l + w as f32 * self.scale, t + h as f32 * self.scale)
    }
}

/// Colour and line width for a person box. Firm and bright when the box
/// passes the desk rule, faint when it does not, so the rule can be watched
/// while it is tuned. Neutral, from the on-plate palette: chroma on the plate
/// belongs to the face measurement, and the plate is dark in every theme.
pub(super) fn person_stroke(p: &Palette, at_desk: bool) -> (Rgb, f32) {
    let pp = p.on_plate();
    if at_desk { (pp.t1, 1.5) } else { (pp.t3, 1.0) }
}

/// The ghost box in frame pixels `(x, y, w, h)`, and its dashed stroke.
pub(super) type Ghost<'a> = ((f32, f32, f32, f32), &'a ID2D1StrokeStyle);

/// Draw the overlays for frame `f`, fitted to the plate by `fit`.
///
/// # Safety
/// Must be called inside a draw pass on `t`.
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn draw_overlays(
    t: &ID2D1HwndRenderTarget,
    p: &Palette,
    f: &PreviewFrame,
    fit: Fit,
    b_accent: &ID2D1SolidColorBrush,
    micro: &IDWriteTextFormat,
    ghost: Option<Ghost>,
    rule: &DeskRule,
) {
    let Fit { dx, dy, scale } = fit;
    // SAFETY: the caller guarantees a live draw pass.
    unsafe {
        // Whole thin rectangles, so they never read as the face's corner
        // brackets, drawn under those brackets. Each says which rule each of
        // its numbers is for, and whether it passes, against the thresholds
        // as they are being dragged.
        let video = rect(
            dx,
            dy,
            dx + f.width as f32 * scale,
            dy + f.height as f32 * scale,
        );
        let pp = p.on_plate();
        let brush = |c: Rgb| t.CreateSolidColorBrush(&colour(c), None).ok();
        let _ = micro.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
        let _ = micro.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
        for pm in &f.people {
            let j = judge(pm, f.width, f.height, rule);
            let (colour_, width) = person_stroke(p, j.counts);
            let Some(b_box) = brush(colour_) else {
                continue;
            };
            let (l, top, r, b) = fit.rect(pm.x, pm.y, pm.w, pm.h);
            t.DrawRectangle(&rect(l, top, r, b), &b_box, width, None);
            // The bottom-edge width, as a bracket along the bottom of the
            // box, when that is the rule in play.
            if j.wide.is_some()
                && !j.fills_ok
                && let Some(bb) = brush(if j.wide_ok { pp.good } else { pp.below })
            {
                // Above the tuning scrim, which covers the video's last 24px.
                let y = b.min(video.bottom - 27.0) - 2.0;
                t.DrawLine(
                    D2D_POINT_2F { x: l + 2.0, y },
                    D2D_POINT_2F { x: r - 2.0, y },
                    &bb,
                    2.0,
                    None,
                );
                for x in [l + 2.0, r - 2.0] {
                    t.DrawLine(
                        D2D_POINT_2F { x, y },
                        D2D_POINT_2F { x, y: y - 7.0 },
                        &bb,
                        2.0,
                        None,
                    );
                }
            }
            // The label: numbers on one line, the reason on a second, on a
            // dark ground, kept inside the video.
            let pieces = label(&j);
            let widths: Vec<f32> = pieces
                .iter()
                .map(|(s, _)| draw_kit::text_width(s, micro))
                .collect();
            let why = reason(&j);
            let line_w = widths
                .iter()
                .sum::<f32>()
                .max(why.map_or(0.0, |w| draw_kit::text_width(w, micro)));
            let lines = if why.is_some() { 2.0 } else { 1.0 };
            let (gw, gh) = (line_w + 8.0, lines * 14.0 + 2.0);
            let gx = (l + 1.0).min(video.right - gw).max(video.left);
            let mut gy = (top + 1.0).min(video.bottom - gh).max(video.top);
            // Never under the preview button: drop to the box's bottom instead.
            let btn = PREVIEW_BTN_LIVE;
            if gx < btn.2 && gx + gw > btn.0 && gy < btn.3 && gy + gh > btn.1 {
                gy = (b - gh - 1.0)
                    .min(video.bottom - 26.0 - gh)
                    .max(btn.3 + 2.0);
            }
            if let Ok(b_ground) = t.CreateSolidColorBrush(
                &D2D1_COLOR_F {
                    a: 0.7,
                    ..colour(Rgb(0, 0, 0))
                },
                None,
            ) {
                t.FillRectangle(&rect(gx, gy, gx + gw, gy + gh), &b_ground);
            }
            let mut x = gx + 4.0;
            for ((s, pass), w) in pieces.iter().zip(&widths) {
                let c = match pass {
                    Some(true) => pp.good,
                    Some(false) => pp.below,
                    None => pp.t3,
                };
                if let Some(bp) = brush(c) {
                    let s16 = wide(s);
                    t.DrawText(
                        &s16[..s16.len() - 1],
                        micro,
                        &rect(x, gy + 1.0, x + w + 2.0, gy + 15.0),
                        &bp,
                        D2D1_DRAW_TEXT_OPTIONS_NONE,
                        DWRITE_MEASURING_MODE_NATURAL,
                    );
                }
                x += w;
            }
            if let Some(why) = why
                && let Some(bp) = brush(pp.t1)
            {
                let s16 = wide(why);
                t.DrawText(
                    &s16[..s16.len() - 1],
                    micro,
                    &rect(gx + 4.0, gy + 15.0, gx + gw, gy + 29.0),
                    &bp,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                    DWRITE_MEASURING_MODE_NATURAL,
                );
            }
        }
        let _ = micro.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);

        for fb in &f.faces {
            let (bx, by) = (dx + fb.x as f32 * scale, dy + fb.y as f32 * scale);
            let (bw2, bh2) = (fb.w as f32 * scale, fb.h as f32 * scale);
            let arm = (bh2 / 4.0).clamp(4.0, 18.0);
            // The caliper: the box's height, no number, so the eye connects
            // "this height" to the gauge beside the plate.
            t.DrawLine(
                D2D_POINT_2F { x: bx - 6.0, y: by },
                D2D_POINT_2F {
                    x: bx - 6.0,
                    y: by + bh2,
                },
                b_accent,
                1.0,
                None,
            );
            for (cx, cy, sx, sy) in [
                (bx, by, 1.0f32, 1.0f32),
                (bx + bw2, by, -1.0, 1.0),
                (bx, by + bh2, 1.0, -1.0),
                (bx + bw2, by + bh2, -1.0, -1.0),
            ] {
                t.DrawLine(
                    D2D_POINT_2F { x: cx, y: cy },
                    D2D_POINT_2F {
                        x: cx + arm * sx,
                        y: cy,
                    },
                    b_accent,
                    2.0,
                    None,
                );
                t.DrawLine(
                    D2D_POINT_2F { x: cx, y: cy },
                    D2D_POINT_2F {
                        x: cx,
                        y: cy + arm * sy,
                    },
                    b_accent,
                    2.0,
                    None,
                );
            }
        }

        // The ghost box: the measured thing at the size the line needs, the
        // same shortfall the gauge's hatch shows, in physical terms.
        if let Some(((gx, gy, gw, gh), dash)) = ghost {
            let (l, top) = (dx + gx * scale, dy + gy * scale);
            let g = rect(l, top, l + gw * scale, top + gh * scale);
            // The needed size can run past the picture; it stays on the video.
            let video = rect(
                dx,
                dy,
                dx + f.width as f32 * scale,
                dy + f.height as f32 * scale,
            );
            t.PushAxisAlignedClip(
                &video,
                windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            );
            t.DrawRectangle(&g, b_accent, 1.0, dash);
            t.PopAxisAlignedClip();
            let _ = micro.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            let label = wide("needed");
            let (lx, ly) = (g.left.max(video.left), g.top.max(video.top));
            let at = rect(lx + 3.0, ly + 2.0, lx + 60.0, ly + 16.0);
            t.DrawText(
                &label[..label.len() - 1],
                micro,
                &at,
                b_accent,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }
}
