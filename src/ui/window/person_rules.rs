//! The person detector's three desk rules, judged live against the thresholds
//! being dragged, and said in words: what each box on the preview reads, why
//! a box does not count, and the one verdict sentence under the plate.
//!
//! A box counts as at the desk when it is sure enough, and either fills enough
//! of the picture or is cut off by the bottom edge and wide enough. Pure: no
//! window, so every sentence is tested.

use crate::sense::person::DeskRule;
use crate::sense::preview::{PersonMark, PreviewFrame};

/// One box measured against the three rules.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Judged {
    /// How sure the detector is, 0..1.
    pub sure: f32,
    /// The share of the picture the box fills.
    pub fills: f32,
    /// The share of the picture's width, when the bottom edge cuts the box
    /// off and the width rule is in play.
    pub wide: Option<f32>,
    pub sure_ok: bool,
    pub fills_ok: bool,
    pub wide_ok: bool,
    pub counts: bool,
}

pub(super) fn judge(m: &PersonMark, width: u32, height: u32, rule: &DeskRule) -> Judged {
    let (fw, fh) = (width.max(1) as f32, height.max(1) as f32);
    let sure = m.score as f32 / 100.0;
    let fills = (m.w * m.h) as f32 / (fw * fh);
    let wide = m.touches_bottom.then_some(m.w as f32 / fw);
    let sure_ok = sure >= rule.min_score;
    let fills_ok = fills >= rule.min_area;
    let wide_ok = wide.is_some_and(|w| w >= rule.min_edge_width);
    Judged {
        sure,
        fills,
        wide,
        sure_ok,
        fills_ok,
        wide_ok,
        counts: sure_ok && (fills_ok || wide_ok),
    }
}

/// Every box on the frame, judged.
pub(super) fn judge_all(f: &PreviewFrame, rule: &DeskRule) -> Vec<Judged> {
    f.people
        .iter()
        .map(|m| judge(m, f.width, f.height, rule))
        .collect()
}

/// The box nearest to counting: the largest one that counts, or failing that
/// the largest one seen.
pub(super) fn best(f: &PreviewFrame, rule: &DeskRule) -> Option<Judged> {
    judge_all(f, rule)
        .into_iter()
        .max_by(|a, b| a.counts.cmp(&b.counts).then(a.fills.total_cmp(&b.fills)))
}

/// A share as whole percent. Rounded, so a hand-edited 0.699999988 reads 70%.
pub(super) fn pct(v: f32) -> i32 {
    (v * 100.0).round() as i32
}

/// Why a box does not count, in a word or two. `None` when it counts.
pub(super) fn reason(j: &Judged) -> Option<&'static str> {
    match () {
        _ if j.counts => None,
        _ if !j.sure_ok => Some("not sure enough"),
        _ if j.wide.is_some() => Some("too small and too narrow"),
        _ => Some("too far away"),
    }
}

/// A box's label as pieces, each with whether it passes its rule (`None` for
/// the separators and the reason, which are not measurements).
pub(super) fn label(j: &Judged) -> Vec<(String, Option<bool>)> {
    let mut out = vec![
        (format!("{}% sure", pct(j.sure)), Some(j.sure_ok)),
        (" \u{00B7} ".into(), None),
        (format!("fills {}%", pct(j.fills)), Some(j.fills_ok)),
    ];
    if let Some(w) = j.wide {
        out.push((" \u{00B7} ".into(), None));
        out.push((format!("{}% wide", pct(w)), Some(j.wide_ok)));
    }
    out
}

/// The sentence under the plate: whether the nearest person counts, and by
/// which numbers, each with what its rule needs.
pub(super) fn verdict(best: Option<&Judged>, rule: &DeskRule) -> String {
    let Some(j) = best else {
        return "Camera is running but sees nobody. Check the angle.".into();
    };
    let sure = format!("{}% sure (needs {}%)", pct(j.sure), pct(rule.min_score));
    let fills = format!("fills {}% (needs {}%)", pct(j.fills), pct(rule.min_area));
    let wide = |w: f32| {
        format!(
            "{}% wide at the bottom (needs {}%)",
            pct(w),
            pct(rule.min_edge_width)
        )
    };
    match (j.counts, j.sure_ok, j.fills_ok, j.wide) {
        (true, _, true, _) => format!("Counts: {sure}, {fills}."),
        (true, _, false, Some(w)) => format!("Counts: {sure}, {}.", wide(w)),
        (false, false, _, _) => format!(
            "Not counted: only {}% sure (needs {}%).",
            pct(j.sure),
            pct(rule.min_score)
        ),
        // Shorter than the counting form: with "Not counted" in front, the
        // full wording runs to a second line.
        (false, true, _, Some(w)) => format!(
            "Not counted: {fills}, {}% wide (needs {}%).",
            pct(w),
            pct(rule.min_edge_width)
        ),
        _ => format!("Not counted: {fills}."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The owner's rule.
    fn rule() -> DeskRule {
        DeskRule {
            min_score: 0.7,
            min_area: 0.2,
            min_edge_width: 0.25,
        }
    }

    fn mark(score: u8, w: u32, h: u32, touches_bottom: bool) -> PersonMark {
        PersonMark {
            x: 0,
            y: 0,
            w,
            h,
            score,
            touches_bottom,
            at_desk: false,
        }
    }

    fn judged(score: u8, w: u32, h: u32, bottom: bool) -> Judged {
        judge(&mark(score, w, h, bottom), 100, 100, &rule())
    }

    #[test]
    fn a_box_that_counts_by_size_says_so_and_passes_both_numbers() {
        let j = judged(86, 60, 50, false);
        assert!(j.counts);
        assert_eq!(reason(&j), None);
        let l = label(&j);
        assert_eq!(l[0], ("86% sure".to_string(), Some(true)));
        assert_eq!(l[2], ("fills 30%".to_string(), Some(true)));
        assert_eq!(l.len(), 3, "no width when the bottom edge is not in play");
        assert_eq!(
            verdict(Some(&j), &rule()),
            "Counts: 86% sure (needs 70%), fills 30% (needs 20%)."
        );
    }

    #[test]
    fn a_box_not_sure_enough_fails_on_score_whatever_its_size() {
        let j = judged(62, 60, 50, false);
        assert!(!j.counts);
        assert_eq!(reason(&j), Some("not sure enough"));
        assert_eq!(label(&j)[0], ("62% sure".to_string(), Some(false)));
        assert_eq!(
            verdict(Some(&j), &rule()),
            "Not counted: only 62% sure (needs 70%)."
        );
    }

    #[test]
    fn a_box_cut_off_below_counts_by_width_when_it_is_small() {
        let j = judged(81, 41, 30, true);
        assert!(j.counts && !j.fills_ok && j.wide_ok);
        let l = label(&j);
        assert_eq!(l[2], ("fills 12%".to_string(), Some(false)));
        assert_eq!(l[4], ("41% wide".to_string(), Some(true)));
        assert_eq!(
            verdict(Some(&j), &rule()),
            "Counts: 81% sure (needs 70%), 41% wide at the bottom (needs 25%)."
        );
    }

    #[test]
    fn a_small_box_fails_as_too_far_away_or_too_narrow() {
        let far = judged(90, 20, 30, false);
        assert_eq!(reason(&far), Some("too far away"));
        assert_eq!(
            verdict(Some(&far), &rule()),
            "Not counted: fills 6% (needs 20%)."
        );
        let narrow = judged(90, 18, 30, true);
        assert_eq!(reason(&narrow), Some("too small and too narrow"));
        assert_eq!(
            verdict(Some(&narrow), &rule()),
            "Not counted: fills 5% (needs 20%), 18% wide (needs 25%)."
        );
        assert!(verdict(None, &rule()).contains("sees nobody"));
    }

    #[test]
    fn a_hand_edited_threshold_reads_as_its_whole_percent() {
        // 0.699999988 is the owner's file; a 70% box passes it, as the
        // engine's own comparison (0.70 >= 0.6999...) does.
        assert_eq!(pct(0.7), 70);
        assert!(judged(70, 60, 50, false).sure_ok);
        assert!(!judged(69, 60, 50, false).sure_ok);
    }

    #[test]
    fn the_nearest_person_is_the_largest_that_counts_first() {
        let f = PreviewFrame {
            width: 100,
            height: 100,
            luma: Vec::new(),
            faces: Vec::new(),
            people: vec![mark(60, 70, 70, false), mark(80, 50, 50, false)],
        };
        let b = best(&f, &rule()).unwrap();
        assert!(b.counts && (b.fills - 0.25).abs() < 1e-6);
    }
}
