use crate::sense::motion::{GRID_HEIGHT, GRID_WIDTH, Grid, MotionReading, MotionRegion};
use std::ops::Deref;
use std::ptr;
use std::slice;
use windows::Foundation::IMemoryBufferReference;
use windows::Graphics::Imaging::{
    BitmapBuffer, BitmapBufferAccessMode, BitmapPixelFormat, BitmapPlaneDescription, SoftwareBitmap,
};
use windows::Media::Capture::Frames::MediaFrameReference;
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::System::WinRT::IMemoryBufferByteAccess;
use windows::core::Interface;

// Releasing the COM interface alone does not return a frame to the capture pool.
pub(super) struct CloseOnDrop<T>(pub(super) T, pub(super) fn(&T) -> windows::core::Result<()>);

impl<T> Deref for CloseOnDrop<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T> Drop for CloseOnDrop<T> {
    fn drop(&mut self) {
        let _ = (self.1)(&self.0);
    }
}

pub(super) fn capture_bitmap(
    frame: &MediaFrameReference,
) -> windows::core::Result<CloseOnDrop<SoftwareBitmap>> {
    let bitmap = frame.VideoMediaFrame()?.SoftwareBitmap()?;
    Ok(CloseOnDrop(bitmap, SoftwareBitmap::Close))
}

/// Pack the luminance plane for preview and the person detector.
/// The face detector's Gray8 and NV12 formats both store luma in plane zero.
pub(super) fn read_luma(bitmap: &SoftwareBitmap) -> windows::core::Result<(u32, u32, Vec<u8>)> {
    with_plane(bitmap, |plane, data, length| {
        let rows = PlaneRows::new(plane, 1, length)?;
        Some(pack_luma(rows, |offset, width| {
            // SAFETY: Every pixel byte in the row is inside the live read lock.
            unsafe { slice::from_raw_parts(data.add(offset), width) }
        }))
    })
}

fn pack_luma<'a>(
    rows: PlaneRows,
    read_row: impl Fn(usize, usize) -> &'a [u8],
) -> (u32, u32, Vec<u8>) {
    let width = rows.width as usize;
    let mut luma = Vec::with_capacity(width * rows.height as usize);
    for y in 0..rows.height {
        luma.extend_from_slice(read_row(rows.offset(y), width));
    }
    (width as u32, rows.height as u32, luma)
}

#[derive(Default)]
pub(super) struct MotionSampler {
    previous: Option<SampledFrame>,
}

struct SampledFrame {
    grid: Grid,
    format: BitmapPixelFormat,
    width: i32,
    height: i32,
}

impl MotionSampler {
    pub(super) fn observe(
        &mut self,
        bitmap: &SoftwareBitmap,
        region: Option<MotionRegion>,
    ) -> Option<MotionReading> {
        let previous = self.previous.take();
        let current = sample_bitmap(bitmap)?;
        let reading = previous
            .filter(|p| {
                p.format == current.format && p.width == current.width && p.height == current.height
            })
            .map_or_else(MotionReading::default, |p| {
                MotionReading::compare(&p.grid, &current.grid, region)
            });
        self.previous = Some(current);
        Some(reading)
    }
}

fn sample_bitmap(bitmap: &SoftwareBitmap) -> Option<SampledFrame> {
    let format = bitmap.BitmapPixelFormat().ok()?;
    let layout = match format {
        BitmapPixelFormat::Gray8 | BitmapPixelFormat::Nv12 => PixelLayout::Luma,
        BitmapPixelFormat::Yuy2 => PixelLayout::Yuy2,
        BitmapPixelFormat::Bgra8 => PixelLayout::Bgra,
        BitmapPixelFormat::Rgba8 => PixelLayout::Rgba,
        _ => return None,
    };
    with_plane(bitmap, |plane, data, length| {
        let grid = sample_grid(plane, layout, length, |offset| {
            // SAFETY: The read lock outlives the sample, and sample_grid
            // bounds every accessed pixel byte against the buffer capacity.
            unsafe { data.add(offset).read() }
        })?;
        Some(SampledFrame {
            grid,
            format,
            width: plane.Width,
            height: plane.Height,
        })
    })
    .ok()
}

fn with_plane<T>(
    bitmap: &SoftwareBitmap,
    read: impl FnOnce(BitmapPlaneDescription, *const u8, usize) -> Option<T>,
) -> windows::core::Result<T> {
    let lock = CloseOnDrop(
        bitmap.LockBuffer(BitmapBufferAccessMode::Read)?,
        BitmapBuffer::Close,
    );
    let plane = lock.GetPlaneDescription(0)?;
    let reference = CloseOnDrop(lock.CreateReference()?, IMemoryBufferReference::Close);
    let access: IMemoryBufferByteAccess = reference.cast()?;
    let mut data = ptr::null_mut();
    let mut length = 0;
    // SAFETY: The interface writes the address and capacity of this live buffer.
    unsafe { access.GetBuffer(&mut data, &mut length) }?;
    if !data.is_null()
        && length as usize <= isize::MAX as usize
        && let Some(result) = read(plane, data, length as usize)
    {
        return Ok(result);
    }
    Err(windows::core::Error::new(
        E_FAIL,
        "bitmap did not describe a usable pixel plane",
    ))
}

struct PlaneRows {
    width: i64,
    height: i64,
    stride: i64,
    start: i64,
}

impl PlaneRows {
    fn new(plane: BitmapPlaneDescription, bytes_per_pixel: i64, length: usize) -> Option<Self> {
        let width = i64::from(plane.Width);
        let height = i64::from(plane.Height);
        let stride = i64::from(plane.Stride);
        let start = i64::from(plane.StartIndex);
        let row_bytes = width * bytes_per_pixel;
        if width <= 0 || height <= 0 || stride.abs() < row_bytes {
            return None;
        }
        let last_row = start + (height - 1) * stride;
        if start.min(last_row) < 0 || start.max(last_row) + row_bytes > length as i64 {
            return None;
        }
        Some(Self {
            width,
            height,
            stride,
            start,
        })
    }

    fn offset(&self, row: i64) -> usize {
        (self.start + row * self.stride) as usize
    }
}

#[derive(Clone, Copy)]
enum PixelLayout {
    Luma,
    Yuy2,
    Bgra,
    Rgba,
}

fn sample_grid(
    plane: BitmapPlaneDescription,
    layout: PixelLayout,
    length: usize,
    read: impl Fn(usize) -> u8,
) -> Option<Grid> {
    let bytes_per_pixel = match layout {
        PixelLayout::Luma => 1,
        PixelLayout::Yuy2 => 2,
        PixelLayout::Bgra | PixelLayout::Rgba => 4,
    };
    let rows = PlaneRows::new(plane, bytes_per_pixel, length)?;
    if rows.width < GRID_WIDTH as i64 || rows.height < GRID_HEIGHT as i64 {
        return None;
    }

    Some(std::array::from_fn(|i| {
        let x = (2 * (i % GRID_WIDTH) + 1) as i64 * rows.width / (2 * GRID_WIDTH) as i64;
        let y = (2 * (i / GRID_WIDTH) + 1) as i64 * rows.height / (2 * GRID_HEIGHT) as i64;
        let offset = rows.offset(y) + (x * bytes_per_pixel) as usize;
        match layout {
            PixelLayout::Luma | PixelLayout::Yuy2 => read(offset),
            PixelLayout::Bgra => luminance(read(offset + 2), read(offset + 1), read(offset)),
            PixelLayout::Rgba => luminance(read(offset), read(offset + 1), read(offset + 2)),
        }
    }))
}

fn luminance(red: u8, green: u8, blue: u8) -> u8 {
    ((77 * u16::from(red) + 150 * u16::from(green) + 29 * u16::from(blue) + 128) >> 8) as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sense::motion::GRID_CELLS;
    use windows::Storage::Streams::DataWriter;

    fn plane(width: i32, height: i32, start: i32, stride: i32) -> BitmapPlaneDescription {
        BitmapPlaneDescription {
            Width: width,
            Height: height,
            StartIndex: start,
            Stride: stride,
        }
    }

    fn bitmap(format: BitmapPixelFormat, bytes: &[u8]) -> SoftwareBitmap {
        let writer = DataWriter::new().unwrap();
        writer.WriteBytes(bytes).unwrap();
        SoftwareBitmap::CreateCopyFromBuffer(
            &writer.DetachBuffer().unwrap(),
            format,
            GRID_WIDTH as i32,
            GRID_HEIGHT as i32,
        )
        .unwrap()
    }

    #[test]
    fn the_gray_grid_uses_the_plane_offset_and_row_stride() {
        let mut bytes = [255u8; 8 + 36 * GRID_HEIGHT];
        let p = plane(32, 24, 8, 36);
        for y in 0..GRID_HEIGHT {
            for x in 0..GRID_WIDTH {
                bytes[8 + y * 36 + x] = (x + y) as u8;
            }
        }
        let grid = sample_grid(p, PixelLayout::Luma, bytes.len(), |i| bytes[i]).unwrap();
        for (i, value) in grid.into_iter().enumerate() {
            assert_eq!(value, ((i % GRID_WIDTH) + (i / GRID_WIDTH)) as u8);
        }
    }

    #[test]
    fn the_bgra_grid_reads_padded_bottom_up_rows_as_luminance() {
        let mut bytes = [0u8; 136 * GRID_HEIGHT];
        let start = 136 * (GRID_HEIGHT - 1);
        for y in 0..GRID_HEIGHT {
            for x in 0..GRID_WIDTH {
                let pixel = start - y * 136 + x * 4;
                bytes[pixel..pixel + 4].copy_from_slice(&[0, 0, (x + y) as u8 * 4, 255]);
            }
        }
        let p = plane(32, 24, start as i32, -136);
        let grid = sample_grid(p, PixelLayout::Bgra, bytes.len(), |i| bytes[i]).unwrap();
        assert_eq!(grid[0], 0);
        assert_eq!(grid[GRID_CELLS - 1], 65);
    }

    #[test]
    fn undersized_planes_and_invalid_buffer_bounds_are_ignored() {
        for p in [
            plane(31, 24, 0, 32),
            plane(32, 23, 0, 32),
            plane(32, 24, 0, 31),
            plane(32, 24, 1, 32),
            plane(32, 24, 0, -32),
        ] {
            assert!(sample_grid(p, PixelLayout::Luma, GRID_CELLS, |_| 0).is_none());
        }
    }

    #[test]
    fn the_luminance_copy_unpads_bottom_up_rows() {
        let bytes = [255, 4, 5, 6, 255, 1, 2, 3, 255];
        let rows = PlaneRows::new(plane(3, 2, 5, -4), 1, bytes.len()).unwrap();
        let (width, height, luma) = pack_luma(rows, |start, width| &bytes[start..start + width]);
        assert_eq!((width, height), (3, 2));
        assert_eq!(luma, [1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn the_capture_guard_closes_the_bitmap_on_early_exit() {
        let observed = bitmap(BitmapPixelFormat::Gray8, &[96; GRID_CELLS]);
        let stop_early = || -> Option<()> {
            let _owned = CloseOnDrop(observed.clone(), SoftwareBitmap::Close);
            None
        };
        assert_eq!(stop_early(), None);
        assert!(observed.LockBuffer(BitmapBufferAccessMode::Read).is_err());
    }

    #[test]
    fn winrt_bitmap_buffers_expose_nv12_yuy2_and_bgra_luminance() {
        let mut nv12 = vec![128; GRID_CELLS + GRID_CELLS / 2];
        nv12[..GRID_CELLS].fill(96);
        let yuy2 = [96, 128, 96, 160].repeat(GRID_CELLS / 2);
        let bgra = [96, 96, 96, 255].repeat(GRID_CELLS);
        for (format, bytes) in [
            (BitmapPixelFormat::Nv12, nv12),
            (BitmapPixelFormat::Yuy2, yuy2),
            (BitmapPixelFormat::Bgra8, bgra),
        ] {
            let bitmap = bitmap(format, &bytes);
            assert_eq!(sample_bitmap(&bitmap).unwrap().grid, [96; GRID_CELLS]);
            assert!(bitmap.LockBuffer(BitmapBufferAccessMode::Read).is_ok());
            if format == BitmapPixelFormat::Nv12 {
                let (width, height, luma) = read_luma(&bitmap).unwrap();
                assert_eq!((width, height), (32, 24));
                assert_eq!(luma, [96; GRID_CELLS]);
            }
        }
    }

    #[test]
    fn an_unsupported_format_breaks_the_motion_comparison() {
        let mut pixels = [96; GRID_CELLS];
        let still = bitmap(BitmapPixelFormat::Gray8, &pixels);
        pixels[..32].fill(160);
        let moved = bitmap(BitmapPixelFormat::Gray8, &pixels);
        let unknown = bitmap(BitmapPixelFormat::Gray16, &[0; GRID_CELLS * 2]);
        let mut sampler = MotionSampler::default();
        assert_eq!(
            sampler.observe(&still, None),
            Some(MotionReading::default())
        );
        assert!(sampler.observe(&moved, None).unwrap().any);
        assert_eq!(sampler.observe(&unknown, None), None);
        assert_eq!(
            sampler.observe(&still, None),
            Some(MotionReading::default())
        );
    }
}
