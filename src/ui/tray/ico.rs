//! The tray artwork as a Windows `.ico`, for the exe's own icon.
//!
//! `build.rs` embeds `assets/visor.ico`, and cannot call this crate's code,
//! so the file is committed. The test below fails if it no longer matches
//! the tray artwork; run it with `VISOR_WRITE_ICON=1` to rewrite it.

use super::icon::rgba_at;

/// The sizes Explorer, the taskbar and Settings ask for.
pub(super) const SIZES: [u32; 5] = [16, 24, 32, 48, 256];

/// An `.ico` holding the normal artwork at each of `sizes`, as 32-bit
/// bitmaps with alpha.
pub(super) fn ico(sizes: &[u32]) -> Vec<u8> {
    let images: Vec<Vec<u8>> = sizes.iter().map(|&s| bitmap(s)).collect();
    let mut out = Vec::new();
    out.extend(0u16.to_le_bytes()); // reserved
    out.extend(1u16.to_le_bytes()); // icon
    out.extend((sizes.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (&size, image) in sizes.iter().zip(&images) {
        // 0 means 256 in the one-byte width and height.
        let side = if size >= 256 { 0 } else { size as u8 };
        out.extend([side, side, 0, 0]);
        out.extend(1u16.to_le_bytes()); // planes
        out.extend(32u16.to_le_bytes()); // bits per pixel
        out.extend((image.len() as u32).to_le_bytes());
        out.extend(offset.to_le_bytes());
        offset += image.len() as u32;
    }
    for image in images {
        out.extend(image);
    }
    out
}

/// One icon image: a BITMAPINFOHEADER, BGRA rows bottom-up, then an all-clear
/// AND mask (the alpha channel does the masking).
fn bitmap(size: u32) -> Vec<u8> {
    let rgba = rgba_at(size, false);
    let mask_row = size.div_ceil(32) * 4;
    let mut out = Vec::new();
    out.extend(40u32.to_le_bytes());
    out.extend((size as i32).to_le_bytes());
    // Twice the height: the colour rows and the mask rows.
    out.extend((2 * size as i32).to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(32u16.to_le_bytes());
    out.extend(0u32.to_le_bytes()); // BI_RGB
    out.extend((size * size * 4 + mask_row * size).to_le_bytes());
    out.extend([0u8; 16]); // resolution and palette: unused
    for y in (0..size).rev() {
        for x in 0..size {
            let i = (4 * (y * size + x)) as usize;
            out.extend([rgba[i + 2], rgba[i + 1], rgba[i], rgba[i + 3]]);
        }
    }
    out.extend(vec![0u8; (mask_row * size) as usize]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMMITTED: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/assets/visor.ico");

    #[test]
    fn the_exe_icon_matches_the_tray_artwork() {
        let fresh = ico(&SIZES);
        if std::env::var_os("VISOR_WRITE_ICON").is_some() {
            std::fs::write(COMMITTED, &fresh).unwrap();
        }
        let committed = std::fs::read(COMMITTED).unwrap_or_default();
        assert!(
            committed == fresh,
            "assets/visor.ico is stale; rerun this test with VISOR_WRITE_ICON=1"
        );
    }

    #[test]
    fn the_directory_points_at_each_image() {
        let file = ico(&[16, 256]);
        assert_eq!(&file[..6], &[0, 0, 1, 0, 2, 0]);
        let entry = |n: usize| &file[6 + 16 * n..6 + 16 * (n + 1)];
        assert_eq!(entry(0)[0], 16);
        assert_eq!(entry(1)[0], 0, "256 is written as 0");
        let offset = u32::from_le_bytes(entry(1)[12..16].try_into().unwrap()) as usize;
        let len = u32::from_le_bytes(entry(1)[8..12].try_into().unwrap()) as usize;
        assert_eq!(offset + len, file.len());
        assert_eq!(&file[offset..offset + 4], &40u32.to_le_bytes());
    }
}
