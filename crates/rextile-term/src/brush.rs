//! Paints what a terminal shows, in cells of a window.

use std::sync::Arc;

use anyhow::Result;
use gpui::{
    BorderStyle, Bounds, ContentMask, Corners, Hsla, Pixels, Point, RenderImage, Rgba, Size,
    TextRun, UnderlineStyle, Window, fill, outline, point, px, size,
};
use rextile_vt::{
    grid::{Cursor, Frame, Row, Rule, Ruled, Shape, Strength, Underline, Word},
    picture::{Layer, Picture},
    theme::RgbColor,
};

use crate::{
    block::{self, Piece},
    font::{Metrics, fit, place},
    picture::Gallery,
};

/// How much of a faint word's color is left.
const FAINT: f32 = 0.5;

/// Paints in cells.
pub struct Brush<'a> {
    metrics: &'a Metrics,
    /// The top left of the first cell.
    origin: Point<Pixels>,
    window: &'a mut Window,
}

impl<'a> Brush<'a> {
    pub fn new(metrics: &'a Metrics, origin: Point<Pixels>, window: &'a mut Window) -> Self {
        Self {
            metrics,
            origin,
            window,
        }
    }

    fn at(&self, column: u16, row: usize) -> Point<Pixels> {
        let cell = self.metrics.cell;
        self.origin + point(cell.width * f32::from(column), cell.height * row)
    }

    fn cells(&self, columns: &std::ops::Range<u16>, row: usize) -> Bounds<Pixels> {
        let cell = self.metrics.cell;
        let width = cell.width * f32::from(columns.end - columns.start);
        Bounds::new(self.at(columns.start, row), size(width, cell.height))
    }

    pub fn fills(&mut self, y: usize, row: &Row) {
        for filled in &row.fills {
            let bounds = self.cells(&filled.columns, y);
            self.window.paint_quad(fill(bounds, hsla(filled.color)));
        }
    }

    pub fn pictures(&mut self, frame: &Frame, layer: Layer, gallery: &Gallery) -> Result<()> {
        for picture in &frame.pictures {
            if picture.layer != layer {
                continue;
            }
            if let Some(image) = gallery.image(picture) {
                self.picture(picture, image)?;
            }
        }
        Ok(())
    }

    fn picture(&mut self, picture: &Picture, image: Arc<RenderImage>) -> Result<()> {
        let scale = self.window.scale_factor();
        let length = |pixels: u32| px(pixels as f32 / scale);
        let cell = self.metrics.cell;
        let (column, row) = picture.cell;
        let (left, top) = picture.offset;
        let place = Bounds::new(
            self.origin
                + point(
                    cell.width * column as f32 + length(left),
                    cell.height * row as f32 + length(top),
                ),
            size(length(picture.size.0), length(picture.size.1)),
        );

        // The whole image is drawn, cut to the piece: gpui would round a piece to whole pixels of
        // the image, and pieces next to each other wouldn't meet.
        let whole = image.size(0);
        let across = place.size.width / picture.piece.0.max(1) as f32;
        let down = place.size.height / picture.piece.1.max(1) as f32;
        let start = point(across * picture.from.0 as f32, down * picture.from.1 as f32);
        let bounds = Bounds::new(
            place.origin - start,
            size(across * whole.width.0 as f32, down * whole.height.0 as f32),
        );
        self.window
            .with_content_mask(Some(ContentMask { bounds: place }), |window| {
                window.paint_image(bounds, bounds, Corners::default(), image, 0, false)
            })
    }

    pub fn cursor(&mut self, cursor: &Cursor) {
        let mut bounds = self.cells(&cursor.columns, cursor.row.into());
        let color = hsla(cursor.color);
        let stroke = self.metrics.stroke;
        let quad = match cursor.shape {
            Shape::Hollow => outline(bounds, color, BorderStyle::Solid),
            Shape::Block => fill(bounds, color),
            Shape::Bar => {
                bounds.size.width = stroke;
                fill(bounds, color)
            }
            Shape::Underline => {
                bounds.origin.y += bounds.size.height - stroke;
                bounds.size.height = stroke;
                fill(bounds, color)
            }
        };
        self.window.paint_quad(quad);
    }

    pub fn rule(&mut self, y: usize, ruled: &Ruled) {
        let Metrics {
            baseline, stroke, ..
        } = *self.metrics;
        let color = hsla(ruled.color);
        let cells = self.cells(&ruled.columns, y);
        let mut line = |from_top: Pixels| {
            let mut line = cells;
            line.origin.y += from_top;
            line.size.height = stroke;
            self.window.paint_quad(fill(line, color));
        };

        let under = baseline + stroke;
        match ruled.rule {
            Rule::Over => line(px(0.)),
            Rule::Through => line(baseline * 0.7),
            Rule::Under(Underline::Double) => {
                line(under);
                line(under + stroke * 2.);
            }
            Rule::Under(Underline::Curly) => {
                let style = UnderlineStyle {
                    thickness: stroke,
                    color: Some(color),
                    wavy: true,
                };
                let from = cells.origin + point(px(0.), under);
                self.window.paint_underline(from, cells.size.width, &style);
            }
            Rule::Under(broken @ (Underline::Dotted | Underline::Dashed)) => {
                for column in ruled.columns.clone() {
                    for mark in self.metrics.marks(broken) {
                        let from = self.at(column, y) + point(mark.start, under);
                        let mark = Bounds::new(from, size(mark.end - mark.start, stroke));
                        self.window.paint_quad(fill(mark, color));
                    }
                }
            }
            Rule::Under(_) => line(under),
        }
    }

    /// Fill pieces of the cell at `cell`. They meet on whole device pixels, as cells do.
    fn block(&mut self, cell: Point<Pixels>, pieces: &[Piece], color: Hsla) {
        let scale = self.window.scale_factor();
        let part = |length: Pixels, parts: u8| {
            let share = f32::from(parts) / f32::from(block::PARTS);
            px((length.as_f32() * scale * share).round() / scale)
        };
        let Size { width, height } = self.metrics.cell;
        for piece in pieces {
            let from = point(part(width, piece.left), part(height, piece.top));
            let to = point(part(width, piece.right), part(height, piece.bottom));
            let bounds = Bounds::from_corners(cell + from, cell + to);
            self.window.paint_quad(fill(bounds, color));
        }
    }

    pub fn word(&mut self, y: usize, word: &Word) -> Result<()> {
        let metrics = self.metrics;
        let mut color = hsla(word.look.color);
        if word.look.strength == Strength::Faint {
            color = color.opacity(FAINT);
        }
        let run = TextRun {
            len: word.text.len(),
            font: metrics.font(word),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let text = self.window.text_system().clone();
        let layout = text.layout_line(word.text.as_str(), metrics.size, &[run], None);

        let start = self.at(0, y) + point(px(0.), metrics.baseline);
        let glyphs = || {
            let runs = layout.runs.iter();
            runs.flat_map(|run| run.glyphs.iter().map(|glyph| (run.font_id, glyph)))
        };
        for (index, c) in word.text.char_indices() {
            if let Some((pieces, strength)) = block::shape(c) {
                let cell = self.at(word.column(index), y);
                self.block(cell, &pieces, color.opacity(strength));
            }
        }

        let own = text.resolve_font(&metrics.font(word));
        let columns: Vec<_> = glyphs().map(|(_, g)| word.columns(g.index)).collect();
        let shaped = glyphs().map(|(_, glyph)| (word.column(glyph.index), glyph.position.x));
        let places = place(shaped, metrics.cell.width);
        for ((font, glyph), x) in glyphs().zip(places) {
            let c = word.text[glyph.index..].chars().next();
            if c.and_then(block::shape).is_some() {
                continue;
            }
            let mut at = start + point(x, glyph.position.y);
            if glyph.is_emoji {
                self.window.paint_emoji(at, font, glyph.id, metrics.size)?;
                continue;
            }

            let mut size = metrics.size;
            let cell = word.columns(glyph.index);
            // An accent and its letter stay as they were shaped.
            let alone = columns.iter().filter(|other| **other == cell).count() == 1;
            let c = c.filter(|_| alone && font != own);
            let sizes = c.and_then(|c| {
                let width = text.advance(font, size, c).ok()?.width;
                Some((width, text.typographic_bounds(font, size, c).ok()?))
            });
            if let Some((width, drawn)) = sizes {
                let fit = fit(width, metrics.cell.width * cell.len() as f32);
                // Its middle stays as high as it was.
                let middle = drawn.origin.y + drawn.size.height / 2.;
                at += point(fit.right, -middle * (1. - fit.scale));
                size *= fit.scale;
            }
            self.window.paint_glyph(at, font, glyph.id, size, color)?;
        }
        Ok(())
    }
}

pub fn hsla(RgbColor { r, g, b }: RgbColor) -> Hsla {
    let [r, g, b] = [r, g, b].map(|part| f32::from(part) / 255.);
    Rgba { r, g, b, a: 1. }.into()
}
