//! Block elements, such as █ and ▄, and octants, as shapes: a font's glyphs leave seams between
//! cells.

/// Cells are divided into this many parts each way.
pub const PARTS: u8 = 8;
const HALF: u8 = PARTS / 2;
const QUARTER: u8 = PARTS / 4;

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

const FIRST_OCTANT: char = '\u{1cd00}';
const LAST_OCTANT: char = '\u{1cde5}';
const OCTANTS: usize = LAST_OCTANT as usize - FIRST_OCTANT as usize + 1;

/// What each octant character fills: a bit for each eighth of the cell, two to a row, from the
/// top left. Unicode has them in this order.
const OCTANT_BITS: [u8; OCTANTS] = octant_bits();

const fn octant_bits() -> [u8; OCTANTS] {
    let mut all = [0; OCTANTS];
    let (mut bits, mut count) = (0, 0);
    while count < OCTANTS {
        if !has_older(bits) {
            all[count] = bits;
            count += 1;
        }
        bits += 1;
    }
    all
}

/// Whether a character from before the octants fills these eighths, so that no octant does.
const fn has_older(bits: u8) -> bool {
    matches!(
        bits,
        0x00 | 0x01
            | 0x02
            | 0x03
            | 0x05
            | 0x0a
            | 0x0f
            | 0x14
            | 0x28
            | 0x3f
            | 0x40
            | 0x50
            | 0x55
            | 0x5a
            | 0x5f
            | 0x80
            | 0xa0
            | 0xa5
            | 0xaa
            | 0xaf
            | 0xc0
            | 0xf0
            | 0xf5
            | 0xfa
            | 0xfc
            | 0xff
    )
}

fn eighths(bits: u8) -> Vec<Piece> {
    (0..8)
        .filter(|bit| bits >> bit & 1 == 1)
        .map(|bit| {
            let (left, top) = (bit % 2 * HALF, bit / 2 * QUARTER);
            piece(left, top, left + HALF, top + QUARTER)
        })
        .collect()
}

/// What a block element or octant fills of its cell, and how much of its color that gets. `None`
/// for other characters.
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
        FIRST_OCTANT..=LAST_OCTANT => eighths(OCTANT_BITS[c as usize - FIRST_OCTANT as usize]),
        // Quarters that programs use along with the octants.
        '\u{1cea0}' => vec![piece(HALF, PARTS - QUARTER, PARTS, PARTS)],
        '\u{1cea3}' => vec![piece(0, PARTS - QUARTER, HALF, PARTS)],
        '\u{1cea8}' => vec![piece(0, 0, HALF, QUARTER)],
        '\u{1ceab}' => vec![piece(HALF, 0, PARTS, QUARTER)],
        '\u{1fb82}' => vec![piece(0, 0, PARTS, QUARTER)],
        '\u{1fb85}' => vec![piece(0, 0, PARTS, PARTS - QUARTER)],
        '\u{1fbe6}' => vec![piece(0, QUARTER, HALF, PARTS - QUARTER)],
        '\u{1fbe7}' => vec![piece(HALF, QUARTER, PARTS, PARTS - QUARTER)],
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
    fn every_block_element_has_a_shape_and_its_neighbors_dont() {
        for c in ALL {
            let parts = filled(&c.to_string());
            assert!(parts.contains(&1), "{c} is empty");
            assert!(parts.iter().all(|&times| times <= 1), "{c} overlaps itself");
        }
        assert_eq!(shape('\u{257f}'), None);
        assert_eq!(shape('\u{25a0}'), None);
    }

    /// The parts of a cell that octants fill, numbered as in their Unicode names: from 1, left to
    /// right and down.
    fn octants(c: char) -> Vec<u8> {
        let parts = filled(&c.to_string());
        let corner = |n: u8| usize::from((n - 1) / 2 * 2 * PARTS + (n - 1) % 2 * HALF);
        (1..=8).filter(|&n| parts[corner(n)] == 1).collect()
    }

    #[test]
    fn octants_fill_what_their_names_say() {
        for (c, name) in [
            ('\u{1cd00}', vec![3]),
            ('\u{1cd01}', vec![2, 3]),
            ('\u{1cd09}', vec![5]),
            ('\u{1cd70}', vec![1, 2, 3, 4, 5, 6, 7]),
            ('\u{1cde5}', vec![2, 3, 4, 5, 6, 7, 8]),
            ('\u{1cea0}', vec![8]),
            ('\u{1cea3}', vec![7]),
            ('\u{1cea8}', vec![1]),
            ('\u{1ceab}', vec![2]),
            ('\u{1fb82}', vec![1, 2]),
            ('\u{1fb85}', vec![1, 2, 3, 4, 5, 6]),
            ('\u{1fbe6}', vec![3, 5]),
            ('\u{1fbe7}', vec![4, 6]),
        ] {
            assert_eq!(octants(c), name, "{:x}", c as u32);
        }
    }

    /// Each fills whole eighths of the cell, once, and no two are alike.
    #[test]
    fn every_octant_has_its_own_shape() {
        let mut seen = std::collections::BTreeSet::new();
        for c in '\u{1cd00}'..='\u{1cde5}' {
            let parts = filled(&c.to_string());
            assert!(parts.iter().all(|&times| times <= 1), "{:x}", c as u32);
            let octants = octants(c);
            assert_eq!(parts.iter().sum::<usize>(), octants.len() * 8);
            assert!(seen.insert(octants), "{:x}", c as u32);
        }
        assert_eq!(shape('\u{1ccff}'), None);
        assert_eq!(shape('\u{1cde6}'), None);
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
