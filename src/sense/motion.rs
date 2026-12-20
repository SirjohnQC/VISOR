use std::ops::Range;
use std::time::Instant;

pub(super) const GRID_WIDTH: usize = 32;
pub(super) const GRID_HEIGHT: usize = 24;
pub(super) const GRID_CELLS: usize = GRID_WIDTH * GRID_HEIGHT;
pub(super) type Grid = [u8; GRID_CELLS];

const CELL_CHANGE: f32 = 18.0;
const FRAME_CHANGE: usize = 8;

/// Rectangle in normalized frame coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MotionRegion {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MotionReading {
    pub any: bool,
    pub in_region: bool,
    pub large_change_in_region: bool,
}

/// Motion observed through the newest capture, including frames the detector skipped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MotionSample {
    pub last_motion: Option<Instant>,
    pub last_motion_in_region: Option<Instant>,
    pub last_large_change_in_region: Option<Instant>,
}

impl MotionReading {
    pub fn at(self, now: Instant) -> MotionSample {
        MotionSample {
            last_motion: self.any.then_some(now),
            last_motion_in_region: self.in_region.then_some(now),
            last_large_change_in_region: self.large_change_in_region.then_some(now),
        }
    }

    pub(super) fn compare(previous: &Grid, current: &Grid, region: Option<MotionRegion>) -> Self {
        let area = region.map(|r| {
            (
                grid_span(r.x, r.width, GRID_WIDTH),
                grid_span(r.y, r.height, GRID_HEIGHT),
            )
        });
        let mut offsets = std::array::from_fn::<_, GRID_CELLS, _>(|i| {
            i16::from(current[i]) - i16::from(previous[i])
        });
        let offset = f32::from(median(&mut offsets));

        // A lamp or auto exposure can change most of the frame equally or
        // scale it with brightness. Use the model that explains more cells.
        let mut changes = changed_cells(previous, current, &area, 1.0, offset);
        if changes.0 >= FRAME_CHANGE {
            let mut before_levels = *previous;
            let mut after_levels = *current;
            let before = f32::from(median(&mut before_levels)).max(8.0);
            let after = f32::from(median(&mut after_levels)).max(8.0);
            let scaled = changed_cells(previous, current, &area, after / before, 0.0);
            if scaled.0 < changes.0 {
                changes = scaled;
            }
        }

        let cells = area.map_or(0, |(xs, ys)| xs.len() * ys.len());
        let local_threshold = cells.div_ceil(10).max(2).min(cells);
        let large_threshold = cells.div_ceil(3).max(3).min(cells);
        let in_region = cells > 0 && changes.1 >= local_threshold;
        Self {
            any: changes.0 >= FRAME_CHANGE || in_region,
            in_region,
            large_change_in_region: cells > 0 && changes.1 >= large_threshold,
        }
    }
}

fn median<T: Copy + Ord>(values: &mut [T; GRID_CELLS]) -> T {
    *values.select_nth_unstable(GRID_CELLS / 2).1
}

fn grid_span(start: f32, extent: f32, cells: usize) -> Range<usize> {
    let start_cell = (start.clamp(0.0, 1.0) * cells as f32).floor() as usize;
    let end_cell = ((start + extent).clamp(0.0, 1.0) * cells as f32).ceil() as usize;
    start_cell..end_cell
}

fn changed_cells(
    previous: &Grid,
    current: &Grid,
    area: &Option<(Range<usize>, Range<usize>)>,
    gain: f32,
    offset: f32,
) -> (usize, usize) {
    let mut total = 0;
    let mut local = 0;
    for (i, (&before, &after)) in previous.iter().zip(current).enumerate() {
        let expected = (f32::from(before) * gain + offset).clamp(0.0, 255.0);
        if (f32::from(after) - expected).abs() >= CELL_CHANGE {
            total += 1;
            if area.as_ref().is_some_and(|(xs, ys)| {
                xs.contains(&(i % GRID_WIDTH)) && ys.contains(&(i / GRID_WIDTH))
            }) {
                local += 1;
            }
        }
    }
    (total, local)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEFT: MotionRegion = MotionRegion {
        x: 0.0,
        y: 0.0,
        width: 0.25,
        height: 0.5,
    };
    const RIGHT: MotionRegion = MotionRegion { x: 0.75, ..LEFT };

    fn compare(previous: Grid, current: Grid, region: MotionRegion) -> MotionReading {
        MotionReading::compare(&previous, &current, Some(region))
    }

    fn change_left(grid: Grid, cells: usize) -> Grid {
        let mut changed = grid;
        for n in 0..cells {
            changed[(n / 8) * GRID_WIDTH + n % 8] = 205;
        }
        changed
    }

    #[test]
    fn stillness_and_isolated_sensor_noise_do_not_trigger_motion() {
        let still = [80; GRID_CELLS];
        let mut noisy = still;
        noisy[0] = 125;
        assert_eq!(compare(still, still, LEFT), MotionReading::default());
        assert_eq!(compare(still, noisy, LEFT), MotionReading::default());
    }

    #[test]
    fn an_additive_or_proportional_lighting_shift_does_not_trigger_motion() {
        let room = std::array::from_fn(|cell| 30 + (cell % GRID_WIDTH * 3) as u8);
        let brighter = room.map(|luma| luma + 30);
        let exposed = room.map(|luma| luma * 2);
        for shifted in [brighter, exposed] {
            assert_eq!(compare(room, shifted, LEFT), MotionReading::default());
            assert_eq!(compare(shifted, room, LEFT), MotionReading::default());
        }
    }

    #[test]
    fn arrival_and_departure_both_report_motion_only_where_it_happened() {
        let empty = [80; GRID_CELLS];
        let left_occupied = change_left(empty, 72);
        let right_occupied = std::array::from_fn(|i| {
            let row_start = i / GRID_WIDTH * GRID_WIDTH;
            left_occupied[row_start + GRID_WIDTH - 1 - i % GRID_WIDTH]
        });
        for (occupied, active, other) in
            [(left_occupied, LEFT, RIGHT), (right_occupied, RIGHT, LEFT)]
        {
            for (from, to) in [(empty, occupied), (occupied, empty)] {
                assert_eq!(
                    compare(from, to, active),
                    MotionReading {
                        any: true,
                        in_region: true,
                        large_change_in_region: true,
                    }
                );
                assert_eq!(
                    compare(from, to, other),
                    MotionReading {
                        any: true,
                        ..MotionReading::default()
                    }
                );
            }
        }
    }

    #[test]
    fn moderate_local_motion_is_distinct_from_a_large_region_change() {
        let still = [80; GRID_CELLS];
        assert_eq!(
            compare(still, change_left(still, 16), LEFT),
            MotionReading {
                any: true,
                in_region: true,
                large_change_in_region: false,
            }
        );
    }
}
