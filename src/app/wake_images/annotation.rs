use super::WakeFrame;
use crate::sense::preview::PersonMark;
use std::ffi::c_void;
use std::ptr;
use std::slice;
use windows::Win32::Foundation::{COLORREF, E_INVALIDARG, RECT, SIZE};
use windows::Win32::Graphics::Gdi::{
    ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLACK_BRUSH, CreateCompatibleDC,
    CreateDIBSection, CreateFontW, DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, FW_SEMIBOLD, FillRect, FrameRect, GdiFlush, GetStockObject,
    GetTextExtentPoint32W, HBITMAP, HBRUSH, HDC, HFONT, SelectObject, SetBkMode, SetTextColor,
    TRANSPARENT, TextOutW, WHITE_BRUSH,
};
use windows::core::{Error, Result, w};

pub(super) fn draw(frame: &mut WakeFrame) -> Result<()> {
    if frame.faces.is_empty() && frame.people.is_empty() {
        return Ok(());
    }
    let canvas = Canvas::new(frame.width, frame.height, &frame.luma)?;
    for face in &frame.faces {
        if let Some(bounds) = canvas.bounds(face.x, face.y, face.w, face.h) {
            canvas.outline(bounds, false);
            let height_pct = f64::from(face.h) * 100.0 / f64::from(frame.height);
            canvas.label(bounds, false, &format!("Face · height {height_pct:.0}%"))?;
        }
    }
    // The detector returns its strongest boxes first. Draw those last so their
    // scores remain legible where boxes overlap.
    for person in frame.people.iter().rev() {
        if let Some(bounds) = canvas.bounds(person.x, person.y, person.w, person.h) {
            canvas.outline(bounds, person.at_desk);
            canvas.label(
                bounds,
                true,
                &person_label(person, frame.width, frame.height),
            )?;
        }
    }
    canvas.copy_luma(&mut frame.luma)
}

fn person_label(person: &PersonMark, width: u32, height: u32) -> String {
    let fill = |pixels, span| f64::from(pixels) / f64::from(span);
    let width_fraction = fill(person.w, width);
    let area = width_fraction * fill(person.h, height) * 100.0;
    let status = if person.at_desk {
        "counts"
    } else {
        "doesn’t count"
    };
    let mut label = format!(
        "Person {}% sure · {status} · fills {area:.0}%",
        person.score
    );
    if person.touches_bottom {
        label.push_str(&format!(" · {:.0}% wide at bottom", width_fraction * 100.0));
    }
    label
}

/// GDI draws into a private, top-down bitmap on the wake-image worker.
/// Values written to the encoder remain one grayscale byte per pixel.
struct Canvas {
    dc: HDC,
    bitmap: HBITMAP,
    font: HFONT,
    pixels: *mut c_void,
    bytes: usize,
    width: i32,
    height: i32,
}

impl Canvas {
    fn new(width: u32, height: u32, luma: &[u8]) -> Result<Self> {
        if width == 0
            || height == 0
            || width > i32::MAX as u32
            || height > i32::MAX as u32
            || (width as usize).checked_mul(height as usize) != Some(luma.len())
        {
            return Err(Error::new(E_INVALIDARG, "invalid wake image dimensions"));
        }
        let bytes = luma
            .len()
            .checked_mul(4)
            .filter(|&n| n <= isize::MAX as usize)
            .ok_or_else(|| Error::new(E_INVALIDARG, "wake image is too large"))?;
        // SAFETY: the context, bitmap and font belong to this thread and are
        // released together. The checked dimensions describe exactly `bytes`.
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return Err(Error::from_win32());
            }
            let mut canvas = Self {
                dc,
                bitmap: HBITMAP::default(),
                font: HFONT::default(),
                pixels: ptr::null_mut(),
                bytes,
                width: width as i32,
                height: height as i32,
            };
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: canvas.width,
                    biHeight: -canvas.height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            canvas.bitmap =
                CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut canvas.pixels, None, 0)?;
            if canvas.pixels.is_null() || SelectObject(dc, canvas.bitmap).is_invalid() {
                return Err(Error::from_win32());
            }
            canvas.font = CreateFontW(
                -(canvas.height / 32).clamp(12, 26),
                0,
                0,
                0,
                FW_SEMIBOLD.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET.0.into(),
                0,
                0,
                ANTIALIASED_QUALITY.0.into(),
                DEFAULT_PITCH.0.into(),
                w!("Segoe UI"),
            );
            if canvas.font.is_invalid() || SelectObject(dc, canvas.font).is_invalid() {
                return Err(Error::from_win32());
            }
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, COLORREF(0xffffff));
            let pixels = slice::from_raw_parts_mut(canvas.pixels.cast::<u8>(), bytes);
            for (pixel, &gray) in pixels.as_chunks_mut::<4>().0.iter_mut().zip(luma) {
                *pixel = [gray, gray, gray, 0];
            }
            Ok(canvas)
        }
    }

    fn bounds(&self, x: u32, y: u32, width: u32, height: u32) -> Option<RECT> {
        let right = x.saturating_add(width).min(self.width as u32);
        let bottom = y.saturating_add(height).min(self.height as u32);
        (x < right && y < bottom).then_some(RECT {
            left: x as i32,
            top: y as i32,
            right: right as i32,
            bottom: bottom as i32,
        })
    }

    fn outline(&self, mut bounds: RECT, at_desk: bool) {
        // SAFETY: paint using the worker's private context and valid stock brushes.
        unsafe {
            FrameRect(self.dc, &bounds, HBRUSH(GetStockObject(BLACK_BRUSH).0));
            let white = HBRUSH(GetStockObject(WHITE_BRUSH).0);
            for _ in 0..if at_desk { 2 } else { 1 } {
                if bounds.right - bounds.left <= 2 || bounds.bottom - bounds.top <= 2 {
                    break;
                }
                bounds.left += 1;
                bounds.top += 1;
                bounds.right -= 1;
                bounds.bottom -= 1;
                FrameRect(self.dc, &bounds, white);
            }
        }
    }

    fn label(&self, bounds: RECT, above: bool, label: &str) -> Result<()> {
        let text: Vec<u16> = label.encode_utf16().collect();
        let mut size = SIZE::default();
        let pad = 3;
        // SAFETY: the context holds the selected font and the text slice is
        // live for both the measurement and the subsequent drawing call.
        unsafe {
            GetTextExtentPoint32W(self.dc, &text, &mut size).ok()?;
            let width = size.cx + 2 * pad;
            let height = size.cy + 2 * pad;
            let left = bounds.left.min((self.width - width).max(0));
            let top = if above {
                bounds.top - height
            } else {
                bounds.bottom
            };
            let top = top.clamp(0, (self.height - height).max(0));
            let badge = RECT {
                left,
                top,
                right: left + width,
                bottom: top + height,
            };
            FillRect(self.dc, &badge, HBRUSH(GetStockObject(BLACK_BRUSH).0));
            TextOutW(self.dc, left + pad, top + pad, &text).ok()
        }
    }

    fn copy_luma(&self, luma: &mut [u8]) -> Result<()> {
        // SAFETY: flush the GDI commands before reading the bitmap memory.
        // Every color used for drawing has equal red, green and blue values.
        unsafe {
            GdiFlush().ok()?;
            let pixels = slice::from_raw_parts(self.pixels.cast::<u8>(), self.bytes);
            for (gray, pixel) in luma.iter_mut().zip(pixels.as_chunks::<4>().0) {
                *gray = pixel[0];
            }
        }
        Ok(())
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        // SAFETY: deleting the context first deselects the font and bitmap,
        // which can then be freed. Neither handle is shared with another thread.
        unsafe {
            let _ = DeleteDC(self.dc);
            if !self.font.is_invalid() {
                let _ = DeleteObject(self.font);
            }
            if !self.bitmap.is_invalid() {
                let _ = DeleteObject(self.bitmap);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sense::preview::FaceBox;

    #[test]
    fn annotated_frame_keeps_the_source_luma_outside_the_boxes_and_labels() -> Result<()> {
        let person = PersonMark {
            x: 60,
            y: 110,
            w: 320,
            h: 370,
            score: 84,
            touches_bottom: true,
            at_desk: true,
        };
        assert_eq!(
            person_label(&person, 640, 480),
            "Person 84% sure · counts · fills 39% · 50% wide at bottom"
        );
        let mut frame = WakeFrame {
            width: 640,
            height: 480,
            luma: (0..640 * 480).map(|i| (i % 256) as u8).collect(),
            faces: vec![FaceBox {
                x: 610,
                y: 360,
                w: 34,
                h: 40,
            }],
            people: vec![person],
        };
        let original = frame.luma.clone();
        draw(&mut frame)?;
        let pixel = |x, y| frame.luma[y * 640 + x];
        assert_eq!(pixel(60, 160), 0);
        assert_eq!(pixel(61, 160), 255);
        assert_eq!(pixel(62, 160), 255);
        assert_eq!(pixel(639, 372), 0);
        assert_eq!(pixel(638, 372), 255);
        assert_eq!(&frame.luma[..640 * 70], &original[..640 * 70]);
        assert!(
            (90..107)
                .any(|y| (63..215).any(|x| pixel(x, y) == 255 && original[y * 640 + x] != 255)),
            "the person label should be painted above the box"
        );
        Ok(())
    }
}
