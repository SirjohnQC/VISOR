//! The person detector's rules as live rails under the preview, and the
//! instrument layout they make room for.
//!
//! The owner overrode the "every setting is a C6 choice" rule for these:
//! `person_min_score` and `person_min_edge_width` decide whether a body at
//! the desk counts as surely as the size does, and like the size they fail
//! silently, so each gets a continuous rail beside a live reading in the
//! same unit, percent. Person mode shows "How sure" and "Width"; "both" adds
//! "Size", since its gauge shows faces. Face mode shows none, and its layout
//! is unchanged.

use super::person_rules::{Judged, best, pct};
use super::*;
use crate::sense::person::DeskRule;

/// One of the person rules, as a rail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Rail {
    Sure,
    Size,
    Width,
}

/// Each rail's row, bottom of the stack, and the track's run.
pub(super) const RAIL_ROW: f32 = 25.0;
const RAILS_BOTTOM: f32 = 418.0;
const TRACK: (f32, f32) = (208.0, 346.0);

impl Rail {
    /// Which rule it is, in the user's words.
    pub(super) fn label(self) -> &'static str {
        match self {
            Rail::Sure => "How sure it must be",
            Rail::Size => "How much it must fill",
            Rail::Width => "Width if cut off at the bottom",
        }
    }

    /// The values the rail can hold. `Config::validate` wants the open
    /// interval 0..1; below these a rule stops meaning anything.
    fn range(self) -> (f32, f32) {
        match self {
            Rail::Sure => (0.01, 0.99),
            Rail::Size => (0.05, PERSON_MAX),
            Rail::Width => (0.05, 0.95),
        }
    }

    pub(super) fn axis(self) -> Axis {
        Axis {
            lo: TRACK.0 + 6.0,
            hi: TRACK.1 - 6.0,
            scale: Scale::Linear {
                min: 0.0,
                max: if self == Rail::Size { PERSON_MAX } else { 1.0 },
            },
        }
    }

    /// The value under pixel `x`, snapped to whole percent and kept in range.
    pub(super) fn value_at(self, x: f32) -> f32 {
        let (lo, hi) = self.range();
        ((self.axis().value_at(x) * 100.0).round() / 100.0).clamp(lo, hi)
    }

    pub(super) fn get(self, e: &Editable) -> f32 {
        match self {
            Rail::Sure => e.person_min_score,
            Rail::Size => e.person_min_area,
            Rail::Width => e.person_min_edge_width,
        }
    }

    pub(super) fn set(self, e: &mut Editable, v: f32) {
        match self {
            Rail::Sure => e.person_min_score = v,
            Rail::Size => e.person_min_area = v,
            Rail::Width => e.person_min_edge_width = v,
        }
    }

    /// The nearest person's value for this rule and whether it passes. Width
    /// only exists for a body cut off by the bottom edge.
    pub(super) fn live(self, j: &Judged) -> Option<(f32, bool)> {
        match self {
            Rail::Sure => Some((j.sure, j.sure_ok)),
            Rail::Size => Some((j.fills, j.fills_ok)),
            Rail::Width => j.wide.map(|w| (w, j.wide_ok)),
        }
    }
}

/// The rails each detector mode shows.
pub(super) fn rails_for(detector: &str) -> &'static [Rail] {
    match detector {
        "person" => &[Rail::Sure, Rail::Width],
        "both" => &[Rail::Sure, Rail::Size, Rail::Width],
        _ => &[],
    }
}

/// The top of rail `i` of `n`: the stack ends just above the timeline.
pub(super) fn rail_top(i: usize, n: usize) -> f32 {
    RAILS_BOTTOM - (n - i) as f32 * RAIL_ROW
}

/// The plate's bottom edge: shorter by the rails it makes room for, so the
/// timeline below stays where it is.
pub(super) fn plate_bottom(n: usize) -> f32 {
    if n == 0 { 348.0 } else { rail_top(0, n) - 66.0 }
}

impl TuningWindow {
    pub(super) fn rails(&self) -> &'static [Rail] {
        rails_for(&self.status.borrow().detector)
    }

    /// The preview plate for the current mode.
    pub(super) fn plate(&self) -> (f32, f32, f32, f32) {
        (MARGIN, 108.0, 342.0, plate_bottom(self.rails().len()))
    }

    /// The top of the readout under the plate.
    pub(super) fn readout_y(&self) -> f32 {
        self.plate().3 + 6.0
    }

    /// The "Use" ghost button, right of the numeral.
    pub(super) fn use_btn(&self) -> (f32, f32, f32, f32) {
        let y = self.readout_y();
        (CONTENT_R - 84.0, y + 8.0, CONTENT_R, y + 34.0)
    }

    /// The desk rule as the user is editing it.
    pub(super) fn desk_rule(&self) -> DeskRule {
        let e = self.edits.get();
        DeskRule {
            min_score: e.person_min_score,
            min_area: e.person_min_area,
            min_edge_width: e.person_min_edge_width,
        }
    }

    /// Which rail, if any, is under this point.
    pub(super) fn rail_at(&self, x: f32, y: f32) -> Option<Rail> {
        let rails = self.rails();
        rails.iter().enumerate().find_map(|(i, r)| {
            let top = rail_top(i, rails.len());
            let a = r.axis();
            ((top..top + RAIL_ROW).contains(&y) && (a.lo - 10.0..=a.hi + 10.0).contains(&x))
                .then_some(*r)
        })
    }

    /// The rails: label, track, the nearest person's value as a tick coloured
    /// by whether it passes, the threshold handle, and the threshold in
    /// percent.
    ///
    /// # Safety
    /// Must be called inside a draw pass on `r.target`.
    pub(super) unsafe fn draw_rails(&self, r: &Renderer, p: &Palette) {
        let rails = self.rails();
        if rails.is_empty() {
            return;
        }
        let t = &r.target;
        let e = self.edits.get();
        let live = if self.preview_on.get() {
            let rule = self.desk_rule();
            self.frame.borrow().as_ref().and_then(|f| best(f, &rule))
        } else {
            None
        };
        // SAFETY: the caller guarantees a live draw pass.
        unsafe {
            let brush = |c: Rgb| t.CreateSolidColorBrush(&colour(c), None).ok();
            for (i, rail) in rails.iter().enumerate() {
                let y = rail_top(i, rails.len());
                text_at(
                    r,
                    rail.label(),
                    &r.fonts.caption,
                    rect(MARGIN, y + 4.0, TRACK.0 - 6.0, y + 20.0),
                    p.t2,
                );
                let track = D2D1_ROUNDED_RECT {
                    rect: rect(TRACK.0, y + 9.0, TRACK.1, y + 17.0),
                    radiusX: 4.0,
                    radiusY: 4.0,
                };
                if let Some(b) = brush(p.well) {
                    t.FillRoundedRectangle(&track, &b);
                }
                if let Some(b) = brush(p.hair) {
                    t.DrawRoundedRectangle(&track, &b, 1.0, None);
                }
                let axis = rail.axis();
                if let Some((v, ok)) = live.as_ref().and_then(|j| rail.live(j))
                    && let Some(b) = brush(if ok { p.good } else { p.below })
                {
                    let x = axis.pixel_of(v);
                    t.FillRectangle(&rect(x - 1.0, y + 4.0, x + 1.0, y + 22.0), &b);
                }
                let v = rail.get(&e);
                let hx = axis.pixel_of(v);
                let handle = D2D1_ROUNDED_RECT {
                    rect: rect(hx - 6.0, y + 6.0, hx + 6.0, y + 20.0),
                    radiusX: 6.0,
                    radiusY: 6.0,
                };
                if let Some(b) = brush(p.t1) {
                    t.FillRoundedRectangle(&handle, &b);
                }
                draw_kit::text_aligned(
                    r,
                    &format!("{}%", pct(v)),
                    &r.fonts.body_strong,
                    rect(TRACK.1 + 4.0, y + 3.0, CONTENT_R, y + 21.0),
                    p.t1,
                    DWRITE_TEXT_ALIGNMENT_TRAILING,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rail_snaps_to_whole_percent_and_stays_in_range() {
        let a = Rail::Sure.axis();
        let x = a.pixel_of(0.704);
        assert_eq!(Rail::Sure.value_at(x), 0.7);
        assert_eq!(
            Rail::Sure.value_at(a.lo - 50.0),
            0.01,
            "never 0, which validate refuses"
        );
        assert_eq!(Rail::Sure.value_at(a.hi + 50.0), 0.99);
        assert_eq!(Rail::Width.value_at(a.lo), 0.05);
        let s = Rail::Size.axis();
        assert_eq!(Rail::Size.value_at(s.hi + 50.0), PERSON_MAX);
        // Every whole percent in range lands back on itself.
        for v in 5..=95 {
            let v = v as f32 / 100.0;
            assert!((Rail::Width.value_at(Rail::Width.axis().pixel_of(v)) - v).abs() < 1e-6);
        }
    }

    #[test]
    fn each_mode_gets_its_rails_and_the_plate_makes_room() {
        assert!(rails_for("face").is_empty());
        assert_eq!(rails_for("person"), &[Rail::Sure, Rail::Width]);
        assert_eq!(
            rails_for("both").len(),
            3,
            "both adds size: its gauge shows faces"
        );
        assert_eq!(plate_bottom(0), 348.0, "face mode as before");
        for n in [2, 3] {
            assert!(plate_bottom(n) + 66.0 <= rail_top(0, n));
            assert_eq!(rail_top(n - 1, n) + RAIL_ROW, RAILS_BOTTOM);
            assert!(plate_bottom(n) - 108.0 >= 160.0, "still a usable picture");
        }
    }
}
