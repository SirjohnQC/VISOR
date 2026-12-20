pub(super) const SIZE: u32 = 32;

type Color = [u8; 3];

const OUTLINE: Color = [22, 37, 54];
const SCREEN: Color = [19, 30, 47];
const TEAL: Color = [121, 219, 216];
const AMBER: Color = [255, 191, 84];
const STEEL: Color = [157, 181, 201];
const LENS: Color = [234, 253, 255];
const IRIS: Color = [38, 126, 139];

fn rounded_box(x: f32, y: f32, bounds: [f32; 4], radius: f32) -> bool {
    let [left, top, right, bottom] = bounds;
    let dx = x - x.clamp(left + radius, right - radius);
    let dy = y - y.clamp(top + radius, bottom - radius);
    dx * dx + dy * dy <= radius * radius
}

fn eye(x: f32, y: f32) -> Color {
    let dx = x - 16.0;
    let dy = y - 13.6;
    let arc = 1.0 - (dx / 9.0).powi(2);
    if dy.abs() > 4.65 * arc {
        return SCREEN;
    }
    let distance = dx * dx + dy * dy;
    if distance < 2.05_f32.powi(2) {
        SCREEN
    } else if distance < 3.65_f32.powi(2) {
        IRIS
    } else {
        LENS
    }
}

fn warning_mark(x: f32, y: f32) -> Color {
    let dx = (x - 16.0).abs();
    if !(6.8..=20.0).contains(&y) || dx > (y - 6.2) * 0.59 {
        return SCREEN;
    }
    if dx < 1.2 && ((11.2..15.9).contains(&y) || (17.1..18.9).contains(&y)) {
        SCREEN
    } else {
        AMBER
    }
}

fn sample(x: f32, y: f32, warning: bool) -> Option<Color> {
    if rounded_box(x, y, [4.9, 6.1, 27.1, 21.1], 1.9) {
        return Some(if warning {
            warning_mark(x, y)
        } else {
            eye(x, y)
        });
    }
    if rounded_box(x, y, [3.3, 4.5, 28.7, 22.7], 3.4) {
        return Some(if warning { AMBER } else { TEAL });
    }
    if rounded_box(x, y, [1.4, 2.6, 30.6, 24.6], 5.25) {
        return Some(OUTLINE);
    }
    if rounded_box(x, y, [14.15, 24.3, 17.85, 28.5], 0.8)
        || rounded_box(x, y, [10.0, 27.45, 22.0, 29.25], 0.9)
    {
        return Some(STEEL);
    }
    rounded_box(x, y, [8.5, 26.1, 23.5, 30.65], 2.2).then_some(OUTLINE)
}

pub(super) fn rgba(warning: bool) -> Vec<u8> {
    rgba_at(SIZE, warning)
}

/// The artwork at `size` pixels square. It is drawn on a 32-unit grid, so
/// other sizes scale the sample points, not a finished bitmap.
pub(super) fn rgba_at(size: u32, warning: bool) -> Vec<u8> {
    let scale = SIZE as f32 / size as f32;
    let mut pixels = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let mut rgb = [0u32; 3];
            let mut covered = 0;
            // Resolve subpixels to straight RGBA so translucent edges keep their color.
            for sy in 0..4 {
                for sx in 0..4 {
                    if let Some(color) = sample(
                        (x as f32 + (sx as f32 + 0.5) * 0.25) * scale,
                        (y as f32 + (sy as f32 + 0.5) * 0.25) * scale,
                        warning,
                    ) {
                        covered += 1;
                        for (sum, channel) in rgb.iter_mut().zip(color) {
                            *sum += u32::from(channel);
                        }
                    }
                }
            }
            pixels.extend(rgb.map(|channel| (channel / covered.max(1)) as u8));
            pixels.push(((covered * 255 + 8) / 16) as u8);
        }
    }
    pixels
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_artwork_has_transparent_corners_and_two_distinct_foregrounds() {
        let normal = rgba(false);
        let warning = rgba(true);
        let pixel = |x, y| (4 * (y * SIZE + x)) as usize;
        for (image, accent) in [(&normal, TEAL), (&warning, AMBER)] {
            assert_eq!(image.len(), (SIZE * SIZE * 4) as usize);
            assert_eq!(&image[..4], &[0, 0, 0, 0]);
            let border = pixel(16, 5);
            assert_eq!(&image[border..border + 3], &accent);
            let stand = pixel(16, 28);
            assert_eq!(image[stand + 3], 255);
        }
        let lens = pixel(10, 13);
        assert_eq!(&normal[lens..lens + 3], &LENS);
        assert_eq!(&warning[lens..lens + 3], &SCREEN);
    }
}
