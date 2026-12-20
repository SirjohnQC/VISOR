//! C2, the gauge, and the readout under the plate (design doc §5).
//!
//! The gauge measures whatever decides for the current detector. Face mode,
//! and "both" where faces decide: the largest face's height against
//! `min_face_ratio`, as the creator built it. Person mode: the nearest
//! person's share of the picture against `person_min_area`, with the same
//! fill, envelope, low tick, deficit hatch, ghost box and "Use" suggestion.
//! One instrument, one comparison; only the quantity changes.

use super::*;
use crate::sense::person::DeskRule;
use crate::sense::preview::PreviewFrame;

/// The top of the person scale. Someone filling more than 80% of the picture
/// is at the desk under any sensible setting.
pub(super) const PERSON_MAX: f32 = 0.80;
/// The gauge's track, inside its 44-wide column at x354.
const TRACK: (f32, f32) = (362.0, 382.0);
/// The gauge's axis, aligned to the video extent so a height on the plate
/// means the same height on the gauge.
pub(super) fn gauge_axis(top: f32, bottom: f32, person: bool) -> Axis {
    Axis {
        lo: bottom,
        hi: top,
        scale: Scale::Linear {
            min: 0.0,
            max: if person { PERSON_MAX } else { GAUGE_TOP },
        },
    }
}

/// What the gauge measures on this frame, or `None` when nobody is seen: the
/// face's height, or in person mode how much of the picture the nearest
/// person fills, judged against the rules as they are being dragged.
pub(super) fn reading(f: &PreviewFrame, person: bool, rule: &DeskRule) -> Option<f32> {
    if person {
        person_rules::best(f, rule).map(|j| j.fills)
    } else {
        f.largest_ratio()
    }
}

/// In person mode a body cut off by the bottom edge and wide enough counts
/// however small it is. When that is what is happening, the size comparison
/// is beside the point: no hatch, no ghost box, no suggestion.
pub(super) fn counts_by_edge(f: &PreviewFrame, person: bool, rule: &DeskRule) -> bool {
    person && person_rules::best(f, rule).is_some_and(|j| j.counts && !j.fills_ok)
}

/// Where the measured thing would have to be to clear `threshold`, in frame
/// pixels `(x, y, w, h)`: the same centre, scaled. The ghost box on the plate.
pub(super) fn ghost_box(
    f: &PreviewFrame,
    person: bool,
    threshold: f32,
) -> Option<(f32, f32, f32, f32)> {
    let (x, y, w, h, k) = if person {
        let total = (f.width * f.height) as f32;
        let m = f.people.iter().max_by_key(|m| m.w * m.h)?;
        let share = (m.w * m.h) as f32 / total;
        (m.x, m.y, m.w, m.h, (threshold / share.max(1e-6)).sqrt())
    } else {
        let b = f.faces.iter().max_by_key(|b| b.h)?;
        (
            b.x,
            b.y,
            b.w,
            b.h,
            threshold * f.height as f32 / (b.h.max(1)) as f32,
        )
    };
    let (cx, cy) = (x as f32 + w as f32 / 2.0, y as f32 + h as f32 / 2.0);
    let (nw, nh) = (w as f32 * k, h as f32 * k);
    Some((cx - nw / 2.0, cy - nh / 2.0, nw, nh))
}

/// The value the "Use" button would set, when the line is too close or too
/// high: the tray check's suggestion, in hundredths like the numeral.
pub(super) fn use_value(signal: SignalState, low: Option<f32>) -> Option<f32> {
    match (signal, low) {
        (SignalState::Marginal | SignalState::Below, Some(lo)) => {
            Some((suggested(lo) * 100.0).round() / 100.0)
        }
        _ => None,
    }
}

/// What the gauge and readout draw from: the signal state, the smoothed
/// reading, the envelope minimum, the state colour, and whether a body cut off
/// below counts regardless of size.
#[derive(Debug, Clone, Copy)]
pub(super) struct Measure {
    pub signal: SignalState,
    pub shown: Option<f32>,
    pub low: Option<f32>,
    pub accent: Rgb,
    pub edge: bool,
}

/// How the confirmation window stands: running (with progress) or done.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Check {
    None,
    Running(f32),
    Confirmed,
}

/// What the readout's fraction measures, in words: the gauge's rule.
pub(super) fn size_caption(person: bool) -> &'static str {
    if person {
        "How much of the picture it must fill"
    } else {
        "Face size: share of the picture's height"
    }
}

/// One sentence saying the consequence, never the mechanism. Face mode only;
/// person mode says which of its three rules the nearest person passes
/// (`person_rules::verdict`).
pub(super) fn verdict(
    signal: SignalState,
    low: Option<f32>,
    threshold: f32,
    check: Check,
) -> String {
    let head = |lo: f32| ((lo / threshold - 1.0) * 100.0).round() as i32;
    match (signal, low) {
        (SignalState::Below, _) => "Too small \u{2014} VISOR would treat you as away.".into(),
        (SignalState::NoFace, _) => "Camera is running but sees no face. Check the angle.".into(),
        (SignalState::Good | SignalState::Marginal, _) if matches!(check, Check::Running(_)) => {
            "Checking \u{2014} move around, lean back, turn your head.".into()
        }
        (SignalState::Good, Some(lo)) if check == Check::Confirmed => {
            format!("\u{25CF} Confirmed \u{2014} no dips below in 10 s. Lowest {lo:.2}.")
        }
        (SignalState::Good, Some(lo)) => {
            format!("\u{25CF} Clear by {}% \u{2014} lowest {lo:.2}.", head(lo))
        }
        (SignalState::Marginal, Some(lo)) => {
            format!(
                "Only {}% above the line \u{2014} lean back and it loses you.",
                head(lo)
            )
        }
        _ => String::new(),
    }
}

impl TuningWindow {
    pub(super) fn person_mode(&self) -> bool {
        self.status.borrow().detector == "person"
    }

    /// The threshold the gauge compares against, as the user is editing it.
    pub(super) fn threshold_now(&self) -> f32 {
        let e = self.edits.get();
        if self.person_mode() {
            e.person_min_area
        } else {
            e.threshold
        }
    }

    /// Set the threshold the gauge edits, and start a fresh confirmation.
    pub(super) fn set_threshold(&self, v: f32) {
        let mut e = self.edits.get();
        if self.person_mode() {
            e.person_min_area = v.clamp(0.05, PERSON_MAX);
        } else {
            e.threshold = v.clamp(0.02, GAUGE_TOP);
        }
        self.edits.set(e);
    }

    /// The gauge column: track, envelope band, fill, deficit hatch, low tick
    /// and the threshold grip. No numbers: they live in the readout.
    ///
    /// # Safety
    /// Must be called inside a draw pass on `r.target`.
    pub(super) unsafe fn draw_gauge(&self, r: &Renderer, p: &Palette, m: Measure) {
        let (signal, shown, low, accent, edge) = (m.signal, m.shown, m.low, m.accent, m.edge);
        let t = &r.target;
        let (gt, gb) = self.gauge_extent.get();
        let axis = gauge_axis(gt, gb, self.person_mode());
        let y_of = |v: f32| axis.pixel_of(v);
        let threshold = self.threshold_now();
        // SAFETY: brushes are created on the live target of this draw pass.
        let brush = |c: Rgb, a: f32| unsafe {
            t.CreateSolidColorBrush(&D2D1_COLOR_F { a, ..colour(c) }, None)
                .ok()
        };
        // SAFETY: the caller guarantees a live draw pass.
        unsafe {
            let track = D2D1_ROUNDED_RECT {
                rect: rect(TRACK.0, gt, TRACK.1, gb),
                radiusX: 10.0,
                radiusY: 10.0,
            };
            if let Some(b) = brush(p.well, 1.0) {
                t.FillRoundedRectangle(&track, &b);
            }
            // Ticks every 0.10, stronger at 0.30, no labels.
            for i in 1..8 {
                let v = i as f32 * 0.1;
                if v >= axis.scale.from_unit(1.0) {
                    break;
                }
                let strong = i == 3;
                if let Some(b) = brush(p.hair, if strong { 1.0 } else { 0.6 }) {
                    let y = y_of(v);
                    let w = if strong { 6.0 } else { 4.0 };
                    t.FillRectangle(&rect(TRACK.0 - w, y - 0.5, TRACK.0, y + 0.5), &b);
                }
            }
            if let (Some(lo), Some(hi)) = (low, self.envelope.borrow().max())
                && let Some(b) = brush(accent, 0.28)
            {
                t.FillRectangle(&rect(358.0, y_of(hi), 386.0, y_of(lo)), &b);
            }
            if let Some(v) = shown
                && let Some(b) = brush(accent, 1.0)
            {
                t.FillRectangle(&rect(TRACK.0 + 1.0, y_of(v), TRACK.1 - 1.0, gb - 1.0), &b);
                // The instant cap.
                t.FillRectangle(
                    &rect(TRACK.0 - 2.0, y_of(v) - 1.0, TRACK.1 + 2.0, y_of(v) + 1.0),
                    &b,
                );
                // The deficit: the gap from measured to the line, as an area on
                // the same scale as the measurement.
                if signal == SignalState::Below && !edge && v < threshold {
                    let gap = rect(TRACK.0 + 1.0, y_of(threshold), TRACK.1 - 1.0, y_of(v));
                    t.PushAxisAlignedClip(
                        &gap,
                        windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                    );
                    let mut x = gap.left - (gap.bottom - gap.top);
                    while x < gap.right {
                        t.DrawLine(
                            D2D_POINT_2F { x, y: gap.bottom },
                            D2D_POINT_2F {
                                x: x + (gap.bottom - gap.top),
                                y: gap.top,
                            },
                            &b,
                            1.0,
                            None,
                        );
                        x += 5.0;
                    }
                    t.PopAxisAlignedClip();
                }
            }
            if let Some(b) = brush(p.hair, 1.0) {
                t.DrawRoundedRectangle(&track, &b, 1.0, None);
            }
            // The envelope minimum gets its own tick: it is the number that
            // actually decides whether VISOR will dim on you.
            if let Some(lo) = low
                && let Some(b) = brush(accent, 1.0)
            {
                t.FillRectangle(&rect(358.0, y_of(lo) - 0.5, 386.0, y_of(lo) + 0.5), &b);
            }
            // The user's line. Neutral: it is not a measurement.
            let ty = y_of(threshold);
            if let Some(b) = brush(p.t1, 1.0) {
                t.FillRectangle(&rect(354.0, ty - 0.75, CONTENT_R, ty + 0.75), &b);
                let grip = D2D1_ROUNDED_RECT {
                    rect: rect(356.0, ty - 5.0, 388.0, ty + 5.0),
                    radiusX: 3.0,
                    radiusY: 3.0,
                };
                t.FillRoundedRectangle(&grip, &b);
            }
        }
    }

    /// The readout under the plate: one fraction, measured over threshold,
    /// the "Use" suggestion when there is one, and the verdict sentence.
    ///
    /// # Safety
    /// Must be called inside a draw pass on `r.target`.
    pub(super) unsafe fn draw_readout(&self, r: &Renderer, p: &Palette, m: Measure) {
        let (signal, shown, low, accent, edge) = (m.signal, m.shown, m.low, m.accent, m.edge);
        let threshold = self.threshold_now();
        let now = std::time::Instant::now();
        let check = match self.confirmation.borrow_mut().tick(now, signal) {
            Some(x) if x < 1.0 => Check::Running(x),
            Some(_) => Check::Confirmed,
            None => Check::None,
        };
        // Person mode speaks in percent of the picture, like its rails.
        let person = self.person_mode();
        let num = |v: f32| {
            if person {
                format!("{}%", person_rules::pct(v))
            } else {
                format!("{v:.2}")
            }
        };
        let measured = shown.map_or_else(|| "\u{2014}".to_string(), num);
        let y = self.readout_y();
        let use_btn = self.use_btn();
        // SAFETY: the caller guarantees a live draw pass.
        unsafe {
            text_at(
                r,
                &measured,
                &r.fonts.numeral,
                rect(MARGIN, y, 120.0, y + 36.0),
                accent,
            );
            text_at(
                r,
                &format!("/ {}", num(threshold)),
                &r.fonts.numeral,
                rect(112.0, y, use_btn.0 - 4.0, y + 36.0),
                p.t3,
            );
            // Which rule the fraction is, like the rails' labels below it.
            text_at(
                r,
                size_caption(person),
                &r.fonts.micro,
                rect(212.0, y + 6.0, use_btn.0 - 4.0, y + 34.0),
                p.t2,
            );
            if !edge && let Some(v) = use_value(signal, low) {
                draw_kit::ghost(r, &format!("Use {}", num(v)), use_btn, p.t1);
            }
            let line = if !self.preview_on.get() {
                String::new()
            } else if person {
                let rule = self.desk_rule();
                let frame = self.frame.borrow();
                let best = frame.as_ref().and_then(|f| person_rules::best(f, &rule));
                person_rules::verdict(best.as_ref(), &rule)
            } else {
                verdict(signal, low, threshold, check)
            };
            text_at(
                r,
                &line,
                &r.fonts.caption,
                rect(MARGIN, y + 38.0, CONTENT_R, y + 56.0),
                p.t2,
            );
            // The confirmation underline grows under the verdict over 10 s.
            if let Check::Running(x) = check
                && let Ok(b) = r.target.CreateSolidColorBrush(&colour(p.marginal), None)
            {
                r.target.FillRectangle(
                    &rect(
                        MARGIN,
                        y + 57.0,
                        MARGIN + (CONTENT_R - MARGIN) * x,
                        y + 59.0,
                    ),
                    &b,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sense::preview::{FaceBox, PersonMark};

    fn frame(faces: Vec<FaceBox>, people: Vec<PersonMark>) -> PreviewFrame {
        PreviewFrame {
            width: 100,
            height: 100,
            luma: Vec::new(),
            faces,
            people,
        }
    }

    fn mark(w: u32, h: u32, bottom: bool) -> PersonMark {
        PersonMark {
            x: 10,
            y: 10,
            w,
            h,
            score: 80,
            touches_bottom: bottom,
            at_desk: false,
        }
    }

    fn rule() -> DeskRule {
        DeskRule {
            min_score: 0.7,
            min_area: 0.2,
            min_edge_width: 0.25,
        }
    }

    #[test]
    fn the_gauge_reads_the_face_or_the_nearest_person() {
        let face = FaceBox {
            x: 40,
            y: 20,
            w: 20,
            h: 25,
        };
        let f = frame(vec![face], vec![mark(60, 60, false), mark(50, 50, false)]);
        assert_eq!(reading(&f, false, &rule()), Some(0.25), "face height");
        assert_eq!(
            reading(&f, true, &rule()),
            Some(0.36),
            "the largest that counts"
        );
        assert_eq!(reading(&frame(Vec::new(), Vec::new()), true, &rule()), None);
    }

    #[test]
    fn the_ghost_box_is_the_size_the_threshold_needs() {
        let face = FaceBox {
            x: 40,
            y: 40,
            w: 10,
            h: 10,
        };
        // A 0.10 face against a 0.20 line: twice the size, same centre.
        let (x, y, w, h) = ghost_box(&frame(vec![face], Vec::new()), false, 0.2).unwrap();
        assert_eq!((x, y, w, h), (35.0, 35.0, 20.0, 20.0));
        // A person filling 0.09 against 0.36: twice as wide and tall.
        let (_, _, w, h) =
            ghost_box(&frame(Vec::new(), vec![mark(30, 30, false)]), true, 0.36).unwrap();
        assert!(
            (w - 60.0).abs() < 1e-3 && (h - 60.0).abs() < 1e-3,
            "{w} {h}"
        );
    }

    #[test]
    fn a_body_cut_off_below_counts_without_a_size_lesson() {
        let small_wide = frame(Vec::new(), vec![mark(30, 30, true)]);
        assert!(counts_by_edge(&small_wide, true, &rule()));
        assert!(
            !counts_by_edge(&small_wide, false, &rule()),
            "faces decide in face mode"
        );
        let small_narrow = frame(Vec::new(), vec![mark(20, 30, true)]);
        assert!(
            !counts_by_edge(&small_narrow, true, &rule()),
            "20% wide is not 25%"
        );
    }

    #[test]
    fn use_is_offered_only_when_the_line_is_wrong() {
        assert_eq!(use_value(SignalState::Good, Some(0.3)), None);
        assert_eq!(use_value(SignalState::Below, None), None);
        let v = use_value(SignalState::Below, Some(0.12)).unwrap();
        assert!(v < 0.12 && (v * 100.0).fract() == 0.0, "{v}");
    }

    #[test]
    fn the_face_verdict_says_the_consequence() {
        assert!(verdict(SignalState::Below, Some(0.1), 0.2, Check::None).starts_with("Too small"));
        assert!(verdict(SignalState::NoFace, None, 0.2, Check::None).contains("no face"));
        let checking = verdict(SignalState::Good, Some(0.3), 0.2, Check::Running(0.4));
        assert!(checking.starts_with("Checking"));
        let done = verdict(SignalState::Good, Some(0.3), 0.2, Check::Confirmed);
        assert!(done.contains("Confirmed"));
    }

    #[test]
    fn the_readout_says_which_rule_it_measures() {
        assert!(size_caption(true).contains("fill"), "person: the size rule");
        assert!(size_caption(false).starts_with("Face size"));
    }

    #[test]
    fn each_detector_gets_its_own_scale() {
        assert_eq!(gauge_axis(108.0, 348.0, false).value_at(108.0), GAUGE_TOP);
        assert_eq!(gauge_axis(108.0, 348.0, true).value_at(108.0), PERSON_MAX);
    }
}
