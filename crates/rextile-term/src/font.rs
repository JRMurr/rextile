//! The font and the cells it makes, and where a word's glyphs go in them.

use std::ops::Range;

use anyhow::Result;
use gpui::{
    Font, FontId, FontStyle, FontWeight, Pixels, SharedString, Size, TextSystem, font, px, size,
};
use rextile_vt::grid::{Underline, Word};
use zed_font_kit::{family_name::FamilyName, properties::Properties, source::SystemSource};

const FALLBACK: &str = "DejaVu Sans Mono";
/// Its width is a cell's.
const TYPICAL: char = 'M';
/// Of a cell's width.
const DASH: f32 = 0.6;
/// From dot to dot, in strokes.
const DOT_STEP: f32 = 2.;

/// `wanted`, if it is installed; else the system's monospace font. gpui itself would fall back to a
/// proportional one.
pub fn family(wanted: Option<String>) -> SharedString {
    let Some(wanted) = wanted else {
        return default();
    };
    if SystemSource::new().select_family_by_name(&wanted).is_ok() {
        return wanted.into();
    }

    let instead = default();
    eprintln!("rextile-term: no font {wanted:?} here; using {instead:?}");
    instead
}

/// The font the system uses where a monospace one is asked for.
fn default() -> SharedString {
    SystemSource::new()
        .select_best_match(&[FamilyName::Monospace], &Properties::new())
        .ok()
        .and_then(|found| found.load().ok())
        .map_or(FALLBACK.into(), |font| font.family_name().into())
}

/// A font at a size, on a display.
pub struct Metrics {
    pub regular: Font,
    pub size: Pixels,
    pub cell: Size<Pixels>,
    /// From a cell's top.
    pub baseline: Pixels,
    /// Of underlines and the bar cursor.
    pub stroke: Pixels,
}

impl Metrics {
    pub fn new(family: SharedString, size_: Pixels, scale: f32, text: &TextSystem) -> Result<Self> {
        let regular = font(family);
        let id: FontId = text.resolve_font(&regular);
        // Whole device pixels, for cells to meet without seams.
        let whole = |length: Pixels| px((length.as_f32() * scale).round().max(1.) / scale);

        let ascent = text.ascent(id, size_);
        // Below the baseline: negative in some fonts' tables.
        let descent = text.descent(id, size_).abs();
        Ok(Self {
            cell: size(
                whole(text.advance(id, size_, TYPICAL)?.width),
                whole(ascent + descent),
            ),
            baseline: whole(ascent),
            stroke: whole(size_ / 14.),
            regular,
            size: size_,
        })
    }

    pub fn font(&self, word: &Word) -> Font {
        let mut font = self.regular.clone();
        if word.look.bold {
            font.weight = FontWeight::BOLD;
        }
        if word.look.italic {
            font.style = FontStyle::Italic;
        }
        font
    }

    /// The pieces of a dotted or dashed underline in each cell. They fall on whole device pixels.
    pub fn marks(&self, under: Underline) -> Vec<Range<Pixels>> {
        let strokes = (self.cell.width / self.stroke).floor();
        let (length, every) = match under {
            Underline::Dashed => ((strokes * DASH).round().max(1.), strokes),
            _ => (1., DOT_STEP),
        };
        let count = (strokes / every).floor().max(1.) as u16;
        let starts = (0..count).map(|mark| self.stroke * (f32::from(mark) * every));
        starts
            .map(|start| start..start + self.stroke * length)
            .collect()
    }
}

/// Where glyphs go, from the left edge of the terminal, given each one's column and where it was
/// shaped to be.
///
/// A cell's first glyph starts where the cell does, whatever the widths of the glyphs before it:
/// fonts used for missing characters have widths of their own, and a ligature may be one glyph
/// for several cells. Its other glyphs, such as accents, keep their distance to the first.
pub fn place(glyphs: impl Iterator<Item = (u16, Pixels)>, cell: Pixels) -> Vec<Pixels> {
    let mut first: Option<(u16, Pixels)> = None;
    glyphs
        .map(|(column, shaped)| {
            let start = match first {
                Some((of, start)) if of == column => start,
                _ => shaped,
            };
            first = Some((column, start));
            cell * f32::from(column) + (shaped - start)
        })
        .collect()
}

/// How a glyph of another font goes in its cells, which that font wasn't made for.
#[derive(Debug, PartialEq)]
pub struct Fit {
    /// Of its size.
    pub scale: f32,
    /// How far right of the first cell's left edge.
    pub right: Pixels,
}

/// No wider than its `room`, and in the middle.
pub fn fit(width: Pixels, room: Pixels) -> Fit {
    let scale = if width > room { room / width } else { 1. };
    Fit {
        scale,
        right: (room - width * scale) / 2.,
    }
}

#[cfg(test)]
mod tests {
    use hegel::generators::{booleans, integers, vecs};

    use super::*;

    const CELL: Pixels = px(8.);

    fn placed(glyphs: &[(u16, f32)]) -> Vec<f32> {
        let glyphs = glyphs.iter().map(|&(column, x)| (column, px(x)));
        let places = place(glyphs, CELL);
        places.into_iter().map(Pixels::as_f32).collect()
    }

    #[test]
    fn a_font_that_isnt_installed_gives_way_to_the_systems() {
        assert_eq!(family(Some("No Such Font".into())), default());
    }

    #[test]
    fn an_installed_font_is_kept() {
        let installed = default();
        assert_eq!(family(Some(installed.to_string())), installed);
    }

    #[test]
    fn a_glyph_for_several_cells_doesnt_pull_the_next_ones_left() {
        assert_eq!(placed(&[(3, 0.), (6, 8.)]), [24., 48.]);
    }

    #[test]
    fn an_accent_stays_on_its_letter() {
        assert_eq!(placed(&[(0, 0.), (1, 9.), (1, 11.)]), [0., 8., 10.]);
    }

    /// Such as a circle between brackets.
    #[hegel::test]
    fn a_glyph_of_another_font_stays_in_the_middle_of_its_cells(tc: hegel::TestCase) {
        const CLOSE: f32 = 0.01;
        let width = tc.draw(integers::<u8>().min_value(1)).into();
        let room = tc.draw(integers::<u8>().min_value(1)).into();
        let Fit { scale, right } = fit(px(width), px(room));

        let (left, drawn) = (right.as_f32(), width * scale);
        assert!(left >= -CLOSE && left + drawn <= room + CLOSE);
        assert!((left - (room - left - drawn)).abs() < CLOSE);
        assert!(scale == 1. || width > room);
    }

    /// So that no two touch, next to another cell's neither.
    #[hegel::test]
    fn an_underline_s_marks_stay_apart(tc: hegel::TestCase) {
        let stroke = tc.draw(integers::<u8>().min_value(1).max_value(5));
        let width = tc.draw(integers::<u8>().min_value(stroke * 3).max_value(60));
        let metrics = Metrics {
            regular: font("any"),
            size: px(14.),
            cell: size(px(width.into()), px(20.)),
            baseline: px(15.),
            stroke: px(stroke.into()),
        };
        for under in [Underline::Dotted, Underline::Dashed] {
            let marks = metrics.marks(under);
            let next = marks[0].start + metrics.cell.width;
            let starts = marks.iter().skip(1).map(|mark| mark.start).chain([next]);
            for (mark, start) in marks.iter().zip(starts) {
                assert!(mark.end - mark.start >= metrics.stroke, "{marks:?}");
                assert!(start > mark.end, "{under:?} {marks:?}");
            }
        }
    }

    /// However wide the font's glyphs are, cells don't drift.
    #[hegel::test]
    fn each_cell_starts_at_its_column(tc: hegel::TestCase) {
        let advances = tc.draw(vecs(integers::<u8>().max_value(30)).max_size(20));
        let (mut glyphs, mut column, mut x) = (Vec::new(), 0, 0.);
        for advance in advances {
            glyphs.push((column, x));
            column += if tc.draw(booleans()) { 1 } else { 2 };
            x += f32::from(advance);
        }
        for ((column, _), at) in glyphs.iter().zip(placed(&glyphs)) {
            assert_eq!(at, f32::from(*column) * 8.);
        }
    }
}
