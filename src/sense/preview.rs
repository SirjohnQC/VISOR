//! Preview frames — what the tuning window draws.
//!
//! Pure data and pure logic. The camera adapter fills these in; nothing here
//! touches WinRT, so the awkward part (row stride) is testable without a
//! webcam.
//!
//! A preview frame is **luminance, one byte per pixel**. That is not a
//! compromise for bandwidth, it is what the design asks to be drawn: the
//! window renders the preview in grey to say *we are measuring shape, not
//! looking at you*. It also happens to be nearly free: the adapter already
//! converts every frame for the detector, and plane 0 of that conversion is
//! luminance whether the detector asked for `Gray8` or `NV12`, so the preview
//! is a copy of bytes that had to exist anyway.

use crate::sense::person::{DeskRule, PersonBox, at_desk};

/// A detected face, in source-frame pixels.
///
/// `probe` keeps only `height / frame_height` because that is all the state
/// machine needs. The window needs the whole rectangle to draw a box around
/// the person, so the preview path carries all four numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FaceBox {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// A person the person detector found, in source-frame pixels like
/// `FaceBox`, with its score in whole percent, whether the bottom of the frame
/// cuts it off, and whether it passed the desk rule when it was found. The
/// window re-judges it against the thresholds being dragged, so the preview
/// shows each rule working while it is tuned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PersonMark {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    /// Rounded down, so "70% sure" never shows for a score the 0.70 rule
    /// would refuse.
    pub score: u8,
    pub touches_bottom: bool,
    pub at_desk: bool,
}

/// One frame for the preview, as plain `Send` data.
///
/// This is what crosses the thread boundary. `WinRtCamera` is `!Send` and
/// lives on the engine thread; the window lives on the pump thread (the same
/// rule that put the overlay windows there). So the hardware stays put and
/// only bytes travel — the mirror image of how `DisplayLevel`s already flow
/// the other way through `ChannelDisplay`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewFrame {
    pub width: u32,
    pub height: u32,
    /// Luminance, `width * height` bytes, no row padding.
    pub luma: Vec<u8>,
    pub faces: Vec<FaceBox>,
    /// People found on this frame. Empty unless `presence.detector` is
    /// `"person"` or `"both"`.
    pub people: Vec<PersonMark>,
}

impl PreviewFrame {
    /// Mark the person detector's boxes (frame fractions) on this frame, each
    /// judged on its own by `rule`.
    pub fn mark_people(&mut self, boxes: &[PersonBox], rule: &DeskRule) {
        let (fw, fh) = (self.width as f32, self.height as f32);
        let px = |v: f32, size: f32| (v * size).round() as u32;
        self.people = boxes
            .iter()
            .map(|b| PersonMark {
                x: px(b.x, fw),
                y: px(b.y, fh),
                w: px(b.w, fw),
                h: px(b.h, fh),
                score: (b.score * 100.0).floor() as u8,
                touches_bottom: b.touches_bottom(),
                at_desk: at_desk(std::slice::from_ref(b), rule),
            })
            .collect();
    }

    /// The ratio the state machine would compute from this frame, so the
    /// window can show the same number the machine acts on rather than a
    /// separately-derived one that could drift from it.
    pub fn largest_ratio(&self) -> Option<f32> {
        if self.height == 0 {
            return None;
        }
        self.faces
            .iter()
            .map(|f| f.h as f32 / self.height as f32)
            .fold(None, |acc: Option<f32>, r| {
                Some(acc.map_or(r, |a| a.max(r)))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_preview_reports_the_same_ratio_the_machine_would() {
        // largest_ratio is FaceBox.Height / frame height (spec §4.2). If the
        // window derived this differently it could show a number that clears
        // the threshold while the machine dims anyway -- the exact confusion
        // the tuning window exists to end.
        let f = PreviewFrame {
            width: 320,
            height: 240,
            luma: vec![0; 320 * 240],
            faces: vec![
                FaceBox {
                    x: 10,
                    y: 10,
                    w: 20,
                    h: 24,
                },
                FaceBox {
                    x: 90,
                    y: 10,
                    w: 30,
                    h: 48,
                },
            ],
            people: Vec::new(),
        };
        assert_eq!(f.largest_ratio(), Some(0.2), "the largest face wins");
    }

    #[test]
    fn person_boxes_are_carried_in_pixels_with_the_desk_verdict() {
        let mut f = PreviewFrame {
            width: 640,
            height: 480,
            luma: Vec::new(),
            faces: Vec::new(),
            people: Vec::new(),
        };
        let torso = PersonBox {
            x: 0.25,
            y: 0.5,
            w: 0.5,
            h: 0.5,
            score: 0.854,
        };
        let far = PersonBox {
            x: 0.8,
            y: 0.2,
            w: 0.1,
            h: 0.3,
            score: 0.6,
        };
        f.mark_people(&[torso, far], &DeskRule::default());
        assert_eq!(
            f.people,
            vec![
                PersonMark {
                    x: 160,
                    y: 240,
                    w: 320,
                    h: 240,
                    score: 85,
                    touches_bottom: true,
                    at_desk: true,
                },
                PersonMark {
                    x: 512,
                    y: 96,
                    w: 64,
                    h: 144,
                    score: 60,
                    touches_bottom: false,
                    at_desk: false,
                },
            ]
        );
        f.mark_people(&[], &DeskRule::default());
        assert!(f.people.is_empty(), "a frame with nobody clears the marks");
    }

    #[test]
    fn a_frame_with_no_faces_has_no_ratio() {
        let f = PreviewFrame {
            width: 4,
            height: 4,
            luma: vec![0; 16],
            faces: Vec::new(),
            people: Vec::new(),
        };
        assert_eq!(f.largest_ratio(), None);
    }
}
