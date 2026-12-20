//! Person detection: "is there a body at the desk?", even with no face in view.
//!
//! The face detector cannot see someone standing at the desk with their head
//! above the top of the frame. The luminance-grid arrival detector that used
//! to cover that was fooled by lighting changes and forgot a person who kept
//! still, and has been removed. A small object-detection model has neither
//! problem: it recognises a torso as a person from its shape, whatever the
//! light did a moment ago.
//!
//! The model is YOLOX-Nano (Apache-2.0, see `models/README.md`), 3.7 MB,
//! embedded in the executable. It runs on Windows' own inbox Windows ML
//! (`Windows.AI.MachineLearning`), so there is no new crate and no DLL to ship,
//! and it builds on the GNU toolchain. It runs on the CPU: for one small frame
//! every second or two, waking a discrete GPU costs more power than the CPU
//! spends on the work. Inbox Windows ML cannot target an NPU.
//!
//! The pre- and post-processing and the desk filter are pure functions, tested
//! here without a model or a camera.

use windows::AI::MachineLearning::{
    LearningModel, LearningModelBinding, LearningModelDevice, LearningModelDeviceKind,
    LearningModelSession, LearningModelSessionOptions, TensorFloat,
};
use windows::Storage::Streams::{
    DataWriter, InMemoryRandomAccessStream, RandomAccessStreamReference,
};
use windows::Win32::System::WinRT::ML::ILearningModelSessionOptionsNative;
use windows::core::{HSTRING, Interface};

static MODEL: &[u8] = include_bytes!("../../models/yolox_nano.onnx");

/// The model's square input side, in pixels.
const SIDE: usize = 416;

/// The grey YOLOX was trained to see in the padding around a letterboxed
/// picture. Any other value shows the model an edge that is not there.
const PAD: f32 = 114.0;

/// Output rows come from three grids, finest first; each cell is this many
/// input pixels wide.
const STRIDES: [usize; 3] = [8, 16, 32];

/// Per row: box (4), objectness (1), then the 80 COCO classes.
const ROW: usize = 85;

/// COCO class 0.
const PERSON: usize = 4 + 1;

/// Threads one inference may use. ONNX Runtime's default is one per core,
/// which turns a sample every second or two into a burst across the whole CPU.
/// Measured on a Ryzen 7 5700X3D over 84 inferences: one per core took 12 ms
/// each but about 9.4 s of CPU in all; one thread took 27 ms each and 2.6 s.
/// Latency does not matter at this cadence; CPU time does.
const THREADS: u32 = 1;

/// Overlap above which two boxes are taken to be the same person.
const NMS_IOU: f32 = 0.45;

/// A detected person, in fractions of the camera frame (0..1), so the desk
/// filter does not depend on the camera's resolution.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PersonBox {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub score: f32,
}

impl PersonBox {
    pub fn area(&self) -> f32 {
        self.w * self.h
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    /// Whether the bottom of the frame cuts the box off.
    pub fn touches_bottom(&self) -> bool {
        self.bottom() >= 1.0 - EDGE_MARGIN
    }

    fn iou(&self, other: &PersonBox) -> f32 {
        let ix = (self.x + self.w).min(other.x + other.w) - self.x.max(other.x);
        let iy = self.bottom().min(other.bottom()) - self.y.max(other.y);
        if ix <= 0.0 || iy <= 0.0 {
            return 0.0;
        }
        let inter = ix * iy;
        inter / (self.area() + other.area() - inter)
    }
}

/// When a detected person counts as "at the desk" rather than somewhere else
/// in the room.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeskRule {
    /// Lowest model score that counts.
    pub min_score: f32,
    /// A box covering at least this share of the frame counts on size alone:
    /// at arm's length a torso fills a large part of the picture.
    pub min_area: f32,
    /// A box reaching the bottom edge of the frame counts if it is at least
    /// this share of the frame wide. Someone standing at the desk is cut off
    /// by the bottom of the frame; someone on a sofa across the room is
    /// narrow and sits wholly inside it.
    pub min_edge_width: f32,
}

impl Default for DeskRule {
    fn default() -> Self {
        Self {
            min_score: 0.35,
            min_area: 0.2,
            min_edge_width: 0.25,
        }
    }
}

/// How close to the bottom edge, as a share of the frame, a box must end to
/// count as cut off by it. Detected boxes rarely end exactly on the edge.
const EDGE_MARGIN: f32 = 0.03;

/// Whether any of `boxes` is a person at the desk under `rule`.
pub fn at_desk(boxes: &[PersonBox], rule: &DeskRule) -> bool {
    boxes.iter().any(|b| {
        b.score >= rule.min_score
            && (b.area() >= rule.min_area || (b.touches_bottom() && b.w >= rule.min_edge_width))
    })
}

pub struct PersonDetector {
    session: LearningModelSession,
    input: HSTRING,
    output: HSTRING,
    tensor: Vec<f32>,
    raw: Vec<f32>,
}

impl PersonDetector {
    /// Load the embedded model onto the CPU, with `THREADS` threads.
    pub fn new() -> windows::core::Result<Self> {
        Self::with_threads(THREADS)
    }

    /// Load the embedded model onto the CPU, with `threads` threads (0 lets
    /// ONNX Runtime use one per core).
    pub fn with_threads(threads: u32) -> windows::core::Result<Self> {
        let stream = InMemoryRandomAccessStream::new()?;
        let writer = DataWriter::CreateDataWriter(&stream)?;
        writer.WriteBytes(MODEL)?;
        writer.StoreAsync()?.get()?;
        writer.DetachStream()?;
        stream.Seek(0)?;
        let model = LearningModel::LoadFromStream(&RandomAccessStreamReference::CreateFromStream(
            &stream,
        )?)?;
        let input = model.InputFeatures()?.GetAt(0)?.Name()?;
        let output = model.OutputFeatures()?.GetAt(0)?.Name()?;
        let device = LearningModelDevice::Create(LearningModelDeviceKind::Cpu)?;
        let options = LearningModelSessionOptions::new()?;
        if threads > 0 {
            // SAFETY: a plain setter on a live COM object, called before the
            // session that reads it is created.
            unsafe {
                options
                    .cast::<ILearningModelSessionOptionsNative>()?
                    .SetIntraOpNumThreadsOverride(threads)?;
            }
        }
        let session = LearningModelSession::CreateFromModelOnDeviceWithSessionOptions(
            &model, &device, &options,
        )?;
        Ok(Self {
            session,
            input,
            output,
            tensor: vec![0.0; 3 * SIDE * SIDE],
            raw: Vec::new(),
        })
    }

    /// Find people in one luminance frame (tightly packed, `width * height`
    /// bytes). Returns every box scoring at least `min_score`, strongest first.
    pub fn detect(
        &mut self,
        luma: &[u8],
        width: u32,
        height: u32,
        min_score: f32,
    ) -> windows::core::Result<Vec<PersonBox>> {
        let (w, h) = (width as usize, height as usize);
        if w == 0 || h == 0 || luma.len() < w * h {
            return Ok(Vec::new());
        }
        let scale = letterbox(luma, w, h, &mut self.tensor);
        let input = TensorFloat::CreateFromShapeArrayAndDataArray(
            &[1, 3, SIDE as i64, SIDE as i64],
            &self.tensor,
        )?;
        let binding = LearningModelBinding::CreateFromSession(&self.session)?;
        binding.Bind(&self.input, &input)?;
        let result = self.session.Evaluate(&binding, &HSTRING::new())?;
        let values = result
            .Outputs()?
            .Lookup(&self.output)?
            .cast::<TensorFloat>()?
            .GetAsVectorView()?;
        self.raw.resize(values.Size()? as usize, 0.0);
        values.GetMany(0, &mut self.raw)?;
        let found = decode(&self.raw, scale, w as f32, h as f32, min_score);
        Ok(suppress(found))
    }
}

/// Scale the frame to fit the model's square input, top-left, grey around it,
/// written as three identical planes. Returns the scale applied.
///
/// The camera delivers luminance only. The model was trained on colour, but
/// a grey picture in all three channels is still a picture of a person; the
/// shape is what it recognises.
fn letterbox(luma: &[u8], w: usize, h: usize, out: &mut [f32]) -> f32 {
    let scale = (SIDE as f32 / w as f32).min(SIDE as f32 / h as f32);
    let (sw, sh) = (
        ((w as f32 * scale) as usize).min(SIDE),
        ((h as f32 * scale) as usize).min(SIDE),
    );
    let plane = SIDE * SIDE;
    let (first, rest) = out.split_at_mut(plane);
    first.fill(PAD);
    for y in 0..sh {
        // Sample at pixel centres, as OpenCV's INTER_LINEAR does, so the
        // picture is not shifted by half a pixel against what the model saw
        // in training.
        let fy = ((y as f32 + 0.5) / scale - 0.5).clamp(0.0, (h - 1) as f32);
        let (y0, ty) = (fy as usize, fy.fract());
        let y1 = (y0 + 1).min(h - 1);
        for x in 0..sw {
            let fx = ((x as f32 + 0.5) / scale - 0.5).clamp(0.0, (w - 1) as f32);
            let (x0, tx) = (fx as usize, fx.fract());
            let x1 = (x0 + 1).min(w - 1);
            let px = |yy: usize, xx: usize| luma[yy * w + xx] as f32;
            let top = px(y0, x0) + (px(y0, x1) - px(y0, x0)) * tx;
            let bottom = px(y1, x0) + (px(y1, x1) - px(y1, x0)) * tx;
            first[y * SIDE + x] = top + (bottom - top) * ty;
        }
    }
    rest[..plane].copy_from_slice(first);
    rest[plane..].copy_from_slice(first);
    scale
}

/// Turn the model's raw rows into person boxes in frame fractions.
fn decode(raw: &[f32], scale: f32, w: f32, h: f32, min_score: f32) -> Vec<PersonBox> {
    let mut found = Vec::new();
    let mut rows = raw.as_chunks::<ROW>().0.iter();
    for stride in STRIDES {
        let cells = SIDE / stride;
        for cell in 0..cells * cells {
            let Some(row) = rows.next() else {
                return found;
            };
            let score = row[4] * row[PERSON];
            if score < min_score {
                continue;
            }
            let s = stride as f32;
            let cx = (row[0] + (cell % cells) as f32) * s;
            let cy = (row[1] + (cell / cells) as f32) * s;
            let (bw, bh) = (row[2].exp() * s, row[3].exp() * s);
            // Back from model pixels to frame fractions, clipped to the frame:
            // the model may place a cut-off body's box past the edge.
            let x0 = ((cx - bw / 2.0) / scale / w).clamp(0.0, 1.0);
            let y0 = ((cy - bh / 2.0) / scale / h).clamp(0.0, 1.0);
            let x1 = ((cx + bw / 2.0) / scale / w).clamp(0.0, 1.0);
            let y1 = ((cy + bh / 2.0) / scale / h).clamp(0.0, 1.0);
            found.push(PersonBox {
                x: x0,
                y: y0,
                w: x1 - x0,
                h: y1 - y0,
                score,
            });
        }
    }
    found
}

/// Keep the strongest of each group of overlapping boxes: every grid cell near
/// a person proposes its own box for them.
fn suppress(mut boxes: Vec<PersonBox>) -> Vec<PersonBox> {
    boxes.sort_unstable_by(|a, b| b.score.total_cmp(&a.score));
    let mut kept: Vec<PersonBox> = Vec::new();
    for b in boxes {
        if kept.iter().all(|k| k.iou(&b) <= NMS_IOU) {
            kept.push(b);
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(x: f32, y: f32, w: f32, h: f32, score: f32) -> PersonBox {
        PersonBox { x, y, w, h, score }
    }

    #[test]
    fn a_large_box_is_at_the_desk() {
        let rule = DeskRule::default();
        assert!(at_desk(&[person(0.2, 0.1, 0.5, 0.5, 0.8)], &rule));
    }

    #[test]
    fn a_small_box_across_the_room_is_not() {
        // Someone on a sofa: a tenth of the width, mid-frame.
        let rule = DeskRule::default();
        assert!(!at_desk(&[person(0.6, 0.4, 0.1, 0.25, 0.9)], &rule));
    }

    #[test]
    fn a_wide_box_cut_off_by_the_bottom_edge_is_at_the_desk() {
        // A torso whose box is only 0.3 x 0.3 but runs off the bottom.
        let rule = DeskRule::default();
        assert!(at_desk(&[person(0.3, 0.71, 0.3, 0.28, 0.6)], &rule));
    }

    #[test]
    fn a_narrow_box_at_the_bottom_edge_is_not() {
        // An arm or a passer-by at the very edge.
        let rule = DeskRule::default();
        assert!(!at_desk(&[person(0.9, 0.8, 0.08, 0.2, 0.9)], &rule));
    }

    #[test]
    fn a_weak_box_does_not_count() {
        let rule = DeskRule::default();
        assert!(!at_desk(&[person(0.0, 0.0, 1.0, 1.0, 0.2)], &rule));
        assert!(!at_desk(&[], &rule));
    }

    #[test]
    fn letterbox_fits_a_wide_frame_and_pads_below() {
        // 8x4, left half black, right half white.
        let luma: Vec<u8> = (0..4)
            .flat_map(|_| (0..8).map(|x| if x < 4 { 0 } else { 255 }))
            .collect();
        let mut out = vec![0.0; 3 * SIDE * SIDE];
        let scale = letterbox(&luma, 8, 4, &mut out);
        assert_eq!(scale, SIDE as f32 / 8.0);
        assert_eq!(out[0], 0.0);
        assert_eq!(out[SIDE - 1], 255.0);
        // The frame fills the top 208 rows; below is padding.
        assert_eq!(out[207 * SIDE], 0.0);
        assert_eq!(out[208 * SIDE], PAD);
        assert_eq!(out[SIDE * SIDE - 1], PAD);
        // All three planes carry the same picture.
        let plane = SIDE * SIDE;
        assert_eq!(out[..plane], out[plane..2 * plane]);
        assert_eq!(out[..plane], out[2 * plane..]);
    }

    #[test]
    fn letterbox_blends_across_an_edge() {
        let luma: Vec<u8> = (0..4)
            .flat_map(|_| (0..8).map(|x| if x < 4 { 0 } else { 255 }))
            .collect();
        let mut out = vec![0.0; 3 * SIDE * SIDE];
        letterbox(&luma, 8, 4, &mut out);
        let mid = out[SIDE / 2];
        assert!(mid > 0.0 && mid < 255.0, "{mid}");
    }

    /// Raw output with every row empty except `row`.
    fn raw_with(index: usize, row: [f32; 6]) -> Vec<f32> {
        let rows: usize = STRIDES.iter().map(|s| (SIDE / s).pow(2)).sum();
        let mut raw = vec![0.0; rows * ROW];
        raw[index * ROW..index * ROW + 6].copy_from_slice(&row);
        raw
    }

    #[test]
    fn decode_places_a_box_from_its_grid_cell() {
        // Stride 32 grid starts after 52*52 + 26*26 rows. Cell (x=6, y=4),
        // centre offset 0.5, size e^0 * 32 = 32 pixels.
        let index = 52 * 52 + 26 * 26 + 4 * 13 + 6;
        let raw = raw_with(index, [0.5, 0.5, 0.0, 0.0, 0.9, 0.8]);
        // A 416x416 frame, so model pixels map 1:1.
        let found = decode(&raw, 1.0, 416.0, 416.0, 0.5);
        assert_eq!(found.len(), 1);
        let b = found[0];
        assert!((b.score - 0.72).abs() < 1e-6);
        let px = |f: f32| f * 416.0;
        assert!((px(b.x) - (6.5 * 32.0 - 16.0)).abs() < 1e-3);
        assert!((px(b.y) - (4.5 * 32.0 - 16.0)).abs() < 1e-3);
        assert!((px(b.w) - 32.0).abs() < 1e-3);
        assert!((px(b.h) - 32.0).abs() < 1e-3);
    }

    #[test]
    fn decode_undoes_the_letterbox_scale_and_clips_to_the_frame() {
        // A 640x480 frame is scaled by 0.65 to fit. A box centred on the last
        // stride-8 cell of the first row, 24 model pixels wide, runs off the
        // right of the picture.
        let index = 51;
        let raw = raw_with(index, [0.5, 0.5, 3f32.ln(), 3f32.ln(), 1.0, 1.0]);
        let found = decode(&raw, 0.65, 640.0, 480.0, 0.5);
        let b = found[0];
        let x0 = (51.5 * 8.0 - 12.0) / 0.65 / 640.0;
        assert!((b.x - x0).abs() < 1e-5, "{}", b.x);
        assert!((b.x + b.w - 1.0).abs() < 1e-6);
        assert_eq!(b.y, 0.0);
    }

    #[test]
    fn decode_ignores_weak_rows_and_other_classes() {
        let mut raw = raw_with(10, [0.0, 0.0, 0.0, 0.0, 0.9, 0.2]);
        // Strong objectness but class 1 (bicycle), not person.
        raw[20 * ROW + 4] = 0.9;
        raw[20 * ROW + PERSON + 1] = 0.9;
        assert!(decode(&raw, 1.0, 416.0, 416.0, 0.35).is_empty());
    }

    #[test]
    fn suppress_keeps_the_strongest_of_overlapping_boxes() {
        let kept = suppress(vec![
            person(0.1, 0.1, 0.4, 0.6, 0.5),
            person(0.12, 0.1, 0.4, 0.6, 0.9),
            person(0.7, 0.2, 0.2, 0.3, 0.4),
        ]);
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0].score, 0.9);
        assert_eq!(kept[1].score, 0.4);
    }
}
