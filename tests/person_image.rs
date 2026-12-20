//! Person detector on a real photo, and how long it takes. Needs no camera.
//! Run explicitly, in release for honest timings:
//!   set VISOR_PERSON_IMAGE=C:\path\to\photo.jpg
//!   cargo test --release --test person_image -- --ignored --nocapture
//!
//! Optionally VISOR_PERSON_CROP=x,y,w,h (pixels) also runs a crop of the
//! photo, for example the torso only with the head cut off, and
//! VISOR_PERSON_THREADS=n sets the thread count (0 = one per core).

use std::time::Instant;
use visor::sense::person::{DeskRule, PersonDetector, at_desk};
use windows::Graphics::Imaging::{BitmapDecoder, BitmapPixelFormat, SoftwareBitmap};
use windows::Storage::Streams::{Buffer, DataReader, DataWriter, InMemoryRandomAccessStream};

fn load_gray(path: &str) -> (u32, u32, Vec<u8>) {
    let bytes = std::fs::read(path).expect("read image");
    let stream = InMemoryRandomAccessStream::new().unwrap();
    let writer = DataWriter::CreateDataWriter(&stream).unwrap();
    writer.WriteBytes(&bytes).unwrap();
    writer.StoreAsync().unwrap().get().unwrap();
    writer.DetachStream().unwrap();
    stream.Seek(0).unwrap();
    let decoder = BitmapDecoder::CreateAsync(&stream).unwrap().get().unwrap();
    let bitmap = decoder.GetSoftwareBitmapAsync().unwrap().get().unwrap();
    let gray = SoftwareBitmap::Convert(&bitmap, BitmapPixelFormat::Gray8).unwrap();
    let (w, h) = (
        gray.PixelWidth().unwrap() as u32,
        gray.PixelHeight().unwrap() as u32,
    );
    let buffer = Buffer::Create(w * h).unwrap();
    gray.CopyToBuffer(&buffer).unwrap();
    let reader = DataReader::FromBuffer(&buffer).unwrap();
    let mut luma = vec![0u8; buffer.Length().unwrap() as usize];
    reader.ReadBytes(&mut luma).unwrap();
    assert_eq!(luma.len(), (w * h) as usize, "Gray8 rows are padded");
    (w, h, luma)
}

fn crop(luma: &[u8], width: u32, spec: &str) -> (u32, u32, Vec<u8>) {
    let v: Vec<u32> = spec.split(',').map(|s| s.trim().parse().unwrap()).collect();
    let (x, y, w, h) = (v[0], v[1], v[2], v[3]);
    let out = (y..y + h)
        .flat_map(|row| {
            let start = (row * width + x) as usize;
            luma[start..start + w as usize].iter().copied()
        })
        .collect();
    (w, h, out)
}

fn run(detector: &mut PersonDetector, name: &str, w: u32, h: u32, luma: &[u8]) {
    // The first evaluation pays for setting up the session; time the rest.
    let boxes = detector.detect(luma, w, h, 0.25).unwrap();
    let mut times: Vec<f64> = (0..20)
        .map(|_| {
            let start = Instant::now();
            detector.detect(luma, w, h, 0.25).unwrap();
            start.elapsed().as_secs_f64() * 1000.0
        })
        .collect();
    times.sort_by(f64::total_cmp);
    println!(
        "{name}: {w}x{h}, median {:.1} ms, min {:.1} ms",
        times[10], times[0]
    );
    for b in &boxes {
        println!(
            "  person {:.2}: x {:.2} y {:.2} w {:.2} h {:.2} (area {:.2})",
            b.score,
            b.x,
            b.y,
            b.w,
            b.h,
            b.area()
        );
    }
    println!(
        "  at desk (default rule): {}",
        at_desk(&boxes, &DeskRule::default())
    );
}

#[test]
#[ignore]
fn detect_people_in_a_photo() {
    let Ok(path) = std::env::var("VISOR_PERSON_IMAGE") else {
        println!("SKIP: set VISOR_PERSON_IMAGE to a photo");
        return;
    };
    let start = Instant::now();
    // VISOR_PERSON_THREADS compares thread counts; 0 is ONNX Runtime's own
    // default of one per core.
    let mut detector = match std::env::var("VISOR_PERSON_THREADS") {
        Ok(n) => PersonDetector::with_threads(n.parse().unwrap()).unwrap(),
        Err(_) => PersonDetector::new().unwrap(),
    };
    println!(
        "model loaded in {:.0} ms",
        start.elapsed().as_secs_f64() * 1000.0
    );
    let (w, h, luma) = load_gray(&path);
    run(&mut detector, "whole photo", w, h, &luma);
    if let Ok(spec) = std::env::var("VISOR_PERSON_CROP") {
        for part in spec.split(';') {
            let (cw, ch, cropped) = crop(&luma, w, part);
            run(&mut detector, &format!("crop {part}"), cw, ch, &cropped);
        }
    }
}
