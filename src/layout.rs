//! Window layout. In the grid, tiles are one fixed size (never resized as the window changes,
//! so nothing jumps around); the window only decides how many fit across.

/// Cover art is portrait 2:3.
pub const COVER_ASPECT: f32 = 1.5;
pub const GRID_GAP: f32 = 16.;
/// A game's name under its poster (text_sm) and the space above it.
pub const LABEL_HEIGHT: f32 = 30.;
/// Height of the Pinned heading.
pub const HEADING_HEIGHT: f32 = 28.;

/// Every tile's width.
pub const TILE_WIDTH: f32 = 180.;

/// How many tiles of `tile` width fit across `width` (at least one). Allows a
/// pixel of rounding, so a window sized to fit exactly N columns gets N.
pub fn columns(width: f32, tile: f32) -> usize {
    (((width + GRID_GAP + 1.) / (tile + GRID_GAP)).floor() as usize).max(1)
}

/// Width needed for `columns` tiles of `tile` width.
pub fn grid_width(columns: usize, tile: f32) -> f32 {
    columns as f32 * (tile + GRID_GAP) - GRID_GAP
}

/// A prompt grows from the click towards the roomier side of the window.
/// Keep the actions visible and let long descriptions scroll within the remaining space.
pub struct PromptPlacement {
    pub left: f32,
    pub edge: f32,
    pub above: bool,
    pub available_height: f32,
}

pub fn prompt_placement(x: f32, y: f32, width: f32, height: f32, prompt_width: f32) -> PromptPlacement {
    const MARGIN: f32 = 8.;
    const GAP: f32 = 24.;
    let left = (x - 16.).clamp(MARGIN, (width - prompt_width - MARGIN).max(MARGIN));
    // The window may have shrunk since an asynchronous request started.
    let y = y.clamp(MARGIN, height - MARGIN);
    let above = y > height / 2.;
    let edge = if above { y - GAP } else { y + GAP };
    let available_height = if above { edge } else { height - edge } - MARGIN;
    PromptPlacement { left, edge, above, available_height }
}

/// Only attract a dragged edge near an exact fit. Between fits, follow the pointer.
pub fn snap_width(width: f32, margins: f32) -> f32 {
    let count = ((width - margins + GRID_GAP) / (TILE_WIDTH + GRID_GAP)).round().max(1.) as usize;
    let fit = margins + grid_width(count, TILE_WIDTH);
    if (width - fit).abs() <= 8. { fit } else { width }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompts_stay_by_the_click_and_fit_even_after_a_resize() {
        for (width, height) in [(480., 360.), (818., 1045.)] {
            for (x, y) in [(0., 0.), (width, height), (width / 2., height / 2.), (2100., 1400.)] {
                let p = prompt_placement(x, y, width, height, 328.);
                assert!(p.left >= 8. && p.left + 328. <= width - 8.);
                assert!(p.available_height >= 148.);
                if p.above {
                    assert!(p.edge < y && p.edge - p.available_height >= 8.);
                } else {
                    assert!(p.edge > y && p.edge + p.available_height <= height - 8.);
                }
            }
        }
        let witcher = prompt_placement(242., 685., 818., 1045., 328.);
        assert!(witcher.above);
        assert_eq!((witcher.left, witcher.edge), (226., 661.));
    }

    #[test]
    fn resize_only_snaps_near_a_whole_column() {
        for n in 3..12 {
            let fit = 48. + grid_width(n, TILE_WIDTH);
            for offset in [-8., 0., 8.] {
                assert_eq!(snap_width(fit + offset, 48.), fit);
            }
            for offset in [-9., 9., 97.] {
                assert_eq!(snap_width(fit + offset, 48.), fit + offset);
            }
        }
    }

    #[test]
    fn as_many_fit_across_as_the_width_allows() {
        let width = grid_width(8, 180.);
        assert_eq!(columns(width, 180.), 8);
        assert_eq!(columns(width - 0.5, 180.), 8);
        assert_eq!(columns(width - 2., 180.), 7);
        assert_eq!(columns(50., 180.), 1);
    }
}
