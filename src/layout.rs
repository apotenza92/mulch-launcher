//! Window layout. In the grid, tiles are one fixed size (never resized as the window changes,
//! so nothing jumps around); the window only decides how many fit across. Games are grouped
//! by when they were last played (last week, last month, everything else),
//! each group starting a new row under its own label. Groups with no games
//! don't appear, and with only one group there are no labels, so a new user
//! sees a plain grid until they've played something.

/// Cover art is portrait 2:3.
pub const COVER_ASPECT: f32 = 1.5;
pub const GRID_GAP: f32 = 16.;
/// A game's name under its poster (text_sm) and the space above it.
pub const LABEL_HEIGHT: f32 = 30.;
/// A group's heading (text_xl, one line). Above it: the line between groups and a gap;
/// under it: a gap to its first row.
pub const HEADING_HEIGHT: f32 = 28.;

/// Every tile's width.
pub const TILE_WIDTH: f32 = 180.;

#[derive(Debug, Clone, PartialEq)]
pub struct Section {
    /// Which of the groups passed in.
    pub group: usize,
    /// How many games in each row, top to bottom.
    pub rows: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GridLayout {
    pub tile_width: f32,
    /// Tiles across a full row.
    pub columns: usize,
    /// The groups that have games, top to bottom.
    pub sections: Vec<Section>,
    /// Whether each section has a label (only when there's more than one).
    pub labelled: bool,
}

/// How many tiles of `tile` width fit across `width` (at least one). Allows a
/// pixel of rounding, so a window sized to fit exactly N columns gets N.
pub fn columns(width: f32, tile: f32) -> usize {
    (((width + GRID_GAP + 1.) / (tile + GRID_GAP)).floor() as usize).max(1)
}

/// Width needed for `columns` tiles of `tile` width.
pub fn grid_width(columns: usize, tile: f32) -> f32 {
    columns as f32 * (tile + GRID_GAP) - GRID_GAP
}

/// `groups`: how many games in each group, top to bottom (in the same order
/// as the games themselves). Each group fills full rows of as many games as
/// fit across, and puts the rest in its last row (7 games at 6 across: 6 + 1).
pub fn layout(groups: &[usize], width: f32) -> GridLayout {
    let tile_width = TILE_WIDTH;
    let across = columns(width, tile_width);
    let sections: Vec<Section> = groups
        .iter()
        .enumerate()
        .filter(|(_, count)| **count > 0)
        .map(|(group, &count)| {
            let rows = (0..count.div_ceil(across)).map(|row| across.min(count - row * across)).collect();
            Section { group, rows }
        })
        .collect();
    GridLayout { tile_width, columns: across, labelled: sections.len() > 1, sections }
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

    fn rows(layout: &GridLayout) -> Vec<Vec<usize>> {
        layout.sections.iter().map(|s| s.rows.clone()).collect()
    }

    #[test]
    fn as_many_fit_across_as_the_width_allows() {
        let width = grid_width(8, 180.);
        assert_eq!(columns(width, 180.), 8);
        assert_eq!(columns(width - 0.5, 180.), 8);
        assert_eq!(columns(width - 2., 180.), 7);
        assert_eq!(columns(50., 180.), 1);
    }

    #[test]
    fn each_group_fills_its_own_rows() {
        let width = grid_width(7, TILE_WIDTH);
        assert_eq!(rows(&layout(&[3, 2, 12], width)), vec![vec![3], vec![2], vec![7, 5]]);
        assert_eq!(rows(&layout(&[0, 5, 15], width)), vec![vec![5], vec![7, 7, 1]]);
        assert_eq!(rows(&layout(&[5], grid_width(4, TILE_WIDTH))), vec![vec![4, 1]]);
        assert_eq!(rows(&layout(&[12], grid_width(10, TILE_WIDTH))), vec![vec![10, 2]]);
        assert_eq!(rows(&layout(&[3], grid_width(2, TILE_WIDTH))), vec![vec![2, 1]]);
        assert_eq!(layout(&[0, 5, 13], width).sections[0].group, 1);
    }

    #[test]
    fn seven_games_at_six_columns_use_six_then_one() {
        let layout = layout(&[7, 2, 0], grid_width(6, TILE_WIDTH));
        assert_eq!(layout.columns, 6);
        assert_eq!(rows(&layout), vec![vec![6, 1], vec![2]]);
        assert_eq!(layout.sections[0].group, 0);
        assert_eq!(layout.sections[1].group, 1);
    }

    #[test]
    fn full_rows_fit_and_preserve_each_group() {
        for across in 1..=12 {
            for count in 0..=100 {
                let groups = [count, 0, count + 3];
                let layout = layout(&groups, grid_width(across, TILE_WIDTH));
                for section in &layout.sections {
                    assert_eq!(section.rows.iter().sum::<usize>(), groups[section.group]);
                    assert_eq!(section.rows.len(), groups[section.group].div_ceil(across));
                    assert!(section.rows.iter().all(|&size| size > 0 && size <= across));
                    // Every row but the last is full.
                    let (_, full) = section.rows.split_last().unwrap();
                    assert!(full.iter().all(|&size| size == across));
                }
            }
        }
    }

    #[test]
    fn only_several_groups_get_labels() {
        assert!(!layout(&[0, 0, 17], 1200.).labelled);
        assert!(layout(&[3, 0, 14], 1200.).labelled);
    }

    #[test]
    fn every_game_is_placed() {
        for count in 1..60 {
            let groups = [count / 5, count / 3, count - count / 5 - count / 3];
            let placed: usize = layout(&groups, 1200.).sections.iter().flat_map(|s| s.rows.iter()).sum();
            assert_eq!(placed, count);
        }
    }
}
