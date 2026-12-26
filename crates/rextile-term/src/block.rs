//! Block elements, such as █ and ▄, as shapes: a font's glyphs leave seams between cells.

/// Cells are divided into this many parts each way.
pub const PARTS: u8 = 8;
const HALF: u8 = PARTS / 2;

/// Part of a cell, in [`PARTS`] from its top left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Piece {
    pub left: u8,
    pub top: u8,
    pub right: u8,
    pub bottom: u8,
}

const fn piece(left: u8, top: u8, right: u8, bottom: u8) -> Piece {
    Piece {
        left,
        top,
        right,
        bottom,
    }
}

const WHOLE: Piece = piece(0, 0, PARTS, PARTS);
const UPPER_LEFT: Piece = piece(0, 0, HALF, HALF);
const UPPER_RIGHT: Piece = piece(HALF, 0, PARTS, HALF);
const LOWER_LEFT: Piece = piece(0, HALF, HALF, PARTS);
const LOWER_RIGHT: Piece = piece(HALF, HALF, PARTS, PARTS);

/// What a block element fills of its cell, and how much of its color that gets. `None` for other
/// characters.
pub fn shape(c: char) -> Option<(Vec<Piece>, f32)> {
    let pieces = match c {
        '▀' => vec![piece(0, 0, PARTS, HALF)],
        // From an eighth to all of it.
        '▁'..='█' => {
            let height = (c as u32 - '▁' as u32) as u8 + 1;
            vec![piece(0, PARTS - height, PARTS, PARTS)]
        }
        // From seven eighths to one.
        '▉'..='▏' => {
            let less = (c as u32 - '▉' as u32) as u8 + 1;
            vec![piece(0, 0, PARTS - less, PARTS)]
        }
        '▐' => vec![piece(HALF, 0, PARTS, PARTS)],
        '░' => return Some((vec![WHOLE], 0.25)),
        '▒' => return Some((vec![WHOLE], 0.5)),
        '▓' => return Some((vec![WHOLE], 0.75)),
        '▔' => vec![piece(0, 0, PARTS, 1)],
        '▕' => vec![piece(PARTS - 1, 0, PARTS, PARTS)],
        '▖' => vec![LOWER_LEFT],
        '▗' => vec![LOWER_RIGHT],
        '▘' => vec![UPPER_LEFT],
        '▙' => vec![UPPER_LEFT, LOWER_LEFT, LOWER_RIGHT],
        '▚' => vec![UPPER_LEFT, LOWER_RIGHT],
        '▛' => vec![UPPER_LEFT, UPPER_RIGHT, LOWER_LEFT],
        '▜' => vec![UPPER_LEFT, UPPER_RIGHT, LOWER_RIGHT],
        '▝' => vec![UPPER_RIGHT],
        '▞' => vec![UPPER_RIGHT, LOWER_LEFT],
        '▟' => vec![UPPER_RIGHT, LOWER_LEFT, LOWER_RIGHT],
        _ => return None,
    };
    Some((pieces, 1.))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: std::ops::RangeInclusive<char> = '▀'..='▟';

    /// How often each part of the cell is filled.
    fn filled(blocks: &str) -> Vec<usize> {
        let pieces = blocks.chars().flat_map(|c| shape(c).unwrap().0);
        let mut parts = vec![0; usize::from(PARTS) * usize::from(PARTS)];
        for piece in pieces {
            for y in piece.top..piece.bottom {
                for x in piece.left..piece.right {
                    parts[usize::from(y) * usize::from(PARTS) + usize::from(x)] += 1;
                }
            }
        }
        parts
    }

    #[test]
    fn every_block_element_has_a_shape_and_nothing_else_does() {
        for c in ALL {
            let parts = filled(&c.to_string());
            assert!(parts.contains(&1), "{c} is empty");
            assert!(parts.iter().all(|&times| times <= 1), "{c} overlaps itself");
        }
        assert_eq!(shape('\u{257f}'), None);
        assert_eq!(shape('\u{25a0}'), None);
    }

    #[test]
    fn opposites_fill_a_cell_between_them() {
        for pair in ["█", "▀▄", "▌▐", "▔▇", "▉▕", "▚▞", "▘▟", "▝▙", "▖▜", "▗▛"]
        {
            assert!(filled(pair).iter().all(|&times| times == 1), "{pair}");
        }
    }

    /// Each has an eighth more than the one before.
    #[test]
    fn eighths_grow_in_order() {
        for row in ["▁▂▃▄▅▆▇█", "▏▎▍▌▋▊▉█"] {
            for (eighths, c) in (1..).zip(row.chars()) {
                let size: usize = filled(&c.to_string()).iter().sum();
                assert_eq!(size, eighths * usize::from(PARTS), "{c}");
            }
        }
    }
}
