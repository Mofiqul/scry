//! Sizing and placing Nerd Font icons in terminal cells (spec 12.4), ported from Ghostty
//! (`src/font/Glyph.zig` and `src/font/Metrics.zig`, MIT, © Mitchell Hashimoto and Ghostty
//! contributors). Each icon has a rule (`nerd_font_table`, generated from Ghostty's table) that
//! scales its bounding box and aligns it within the font's face box, so icons look as they do in
//! Ghostty and Rex.
//!
//! Coordinates are Ghostty's: pixels, y up, relative to the cell's bottom-left corner.

use crate::nerd_font_table::{CONSTRAINTS, RANGES};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Size {
    /// Don't change the size.
    None,
    /// Scale down to fit, keeping the aspect ratio (Ghostty's rule for other symbols; no Nerd
    /// Font icon uses it).
    #[allow(dead_code)]
    Fit,
    /// Scale up or down to fill, keeping the aspect ratio.
    Cover,
    /// Scale down to fit, or up to cover at least one cell (Nerd Font rule).
    FitCover1,
    /// Stretch to fill both ways.
    Stretch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    None,
    Start,
    End,
    /// Centred (Ghostty's emoji rule; no Nerd Font icon uses it).
    #[allow(dead_code)]
    Center,
    /// Centred on the first cell even when two are available (Nerd Font rule).
    Center1,
}

/// The height an icon is fitted to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Height {
    /// The face's line height.
    Cell,
    /// The icon height (smaller for a single cell).
    Icon,
}

/// One icon's rule.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Constraint {
    pub size: Size,
    pub align_vertical: Align,
    pub align_horizontal: Align,
    pub pad_top: f64,
    pub pad_left: f64,
    pub pad_right: f64,
    pub pad_bottom: f64,
    /// The glyph's size and offset relative to its scale group's bounding box.
    pub relative_width: f64,
    pub relative_height: f64,
    pub relative_x: f64,
    pub relative_y: f64,
    /// The widest aspect ratio (width / height) allowed when stretching.
    pub max_xy_ratio: Option<f64>,
    /// The most cells the icon may span.
    pub max_constraint_width: u8,
    pub height: Height,
}

impl Constraint {
    pub const NONE: Constraint = Constraint {
        size: Size::None,
        align_vertical: Align::None,
        align_horizontal: Align::None,
        pad_top: 0.0,
        pad_left: 0.0,
        pad_right: 0.0,
        pad_bottom: 0.0,
        relative_width: 1.0,
        relative_height: 1.0,
        relative_x: 0.0,
        relative_y: 0.0,
        max_xy_ratio: None,
        max_constraint_width: 2,
        height: Height::Cell,
    };
}

/// A glyph's bounding box: size, and its bottom-left corner from the cell's bottom-left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlyphSize {
    pub width: f64,
    pub height: f64,
    pub x: f64,
    pub y: f64,
}

/// The cell and the font's face box within it, as Ghostty computes them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    pub cell_width: f64,
    pub cell_height: f64,
    /// The baseline, from the cell's bottom.
    pub cell_baseline: f64,
    pub face_width: f64,
    pub face_height: f64,
    /// The face box's bottom, from the cell's bottom.
    pub face_y: f64,
    pub icon_height: f64,
    pub icon_height_single: f64,
}

impl Metrics {
    /// Ghostty's `Metrics.calc` for a face (`ascent`, `descent` positive, no line gap), then its
    /// `adjust-cell-height` to `cell_height`: the extra height split above and below.
    pub fn new(face_width: f64, ascent: f64, descent: f64, cap_height: f64, cell_width: f64, cell_height: f64) -> Self {
        let face_height = ascent + descent;
        let natural_height = face_height.round();
        let face_baseline = descent;
        let natural_baseline = (face_baseline - (natural_height - face_height) / 2.0).round();
        let natural_face_y = natural_baseline - face_baseline;
        let half = (cell_height - natural_height) / 2.0;
        let off_centre = natural_face_y - (natural_height - face_height) / 2.0;
        let bottom = if off_centre > 0.0 { half.floor() } else { half.ceil() };
        Metrics {
            cell_width,
            cell_height,
            cell_baseline: natural_baseline + bottom,
            face_width,
            face_height,
            face_y: natural_face_y + bottom,
            icon_height: face_height,
            icon_height_single: (2.0 * cap_height + face_height) / 3.0,
        }
    }
}

/// The rule for a codepoint, if it has one.
pub fn constraint_for(codepoint: u32) -> Option<&'static Constraint> {
    let index = RANGES.partition_point(|&(_, last, _)| last < codepoint);
    let &(first, last, rule) = RANGES.get(index)?;
    (first <= codepoint && codepoint <= last).then(|| &CONSTRAINTS[rule as usize])
}

impl Constraint {
    fn does_anything(&self) -> bool {
        self.size != Size::None || self.align_horizontal != Align::None || self.align_vertical != Align::None
    }

    /// The glyph's box after this rule, with `constraint_width` cells available.
    pub fn constrain(&self, glyph: GlyphSize, metrics: Metrics, constraint_width: u8) -> GlyphSize {
        if !self.does_anything() {
            return glyph;
        }
        if self.size == Size::Stretch {
            // Stretched glyphs align to the grid rather than the face.
            let mut m = metrics;
            m.face_width = metrics.cell_width;
            m.face_height = metrics.cell_height;
            m.face_y = 0.0;
            let mut c = *self;
            c.pad_bottom = c.pad_bottom.max(0.0);
            c.pad_top = c.pad_top.max(0.0);
            c.pad_left = c.pad_left.max(0.0);
            c.pad_right = c.pad_right.max(0.0);
            return c.constrain_inner(glyph, m, constraint_width);
        }
        self.constrain_inner(glyph, metrics, constraint_width)
    }

    fn constrain_inner(&self, glyph: GlyphSize, metrics: Metrics, constraint_width: u8) -> GlyphSize {
        // Extra wide faces never stretch across two cells (as font_patcher).
        let width = if self.size == Size::Stretch && metrics.face_width > 0.9 * metrics.face_height {
            1
        } else {
            self.max_constraint_width.min(constraint_width)
        };
        // The scale group's box: rules are worked out for it, then applied to the glyph.
        let group_width = glyph.width / self.relative_width;
        let group_height = glyph.height / self.relative_height;
        let mut group = GlyphSize {
            width: group_width,
            height: group_height,
            x: glyph.x - group_width * self.relative_x,
            y: glyph.y - group_height * self.relative_y,
        };
        let (width_factor, height_factor) = self.scale_factors(group, metrics, width);
        let (center_x, center_y) = (group.x + group.width / 2.0, group.y + group.height / 2.0);
        group.width *= width_factor;
        group.height *= height_factor;
        group.x = center_x - group.width / 2.0;
        group.y = center_y - group.height / 2.0;
        group.y = self.aligned_y(group, metrics);
        group.x = self.aligned_x(group, metrics, width);
        GlyphSize {
            width: width_factor * glyph.width,
            height: height_factor * glyph.height,
            x: group.x + group.width * self.relative_x,
            y: group.y + group.height * self.relative_y,
        }
    }

    fn scale_factors(&self, group: GlyphSize, metrics: Metrics, width: u8) -> (f64, f64) {
        if self.size == Size::None {
            return (1.0, 1.0);
        }
        let multi_cell = width > 1;
        let target_width = (width as f64 - (self.pad_left + self.pad_right)) * metrics.face_width;
        let target_height = (1.0 - (self.pad_bottom + self.pad_top))
            * match self.height {
                Height::Cell => metrics.face_height,
                Height::Icon if multi_cell => metrics.icon_height,
                Height::Icon => metrics.icon_height_single,
            };
        let mut width_factor = target_width / group.width;
        let mut height_factor = target_height / group.height;
        match self.size {
            Size::None => unreachable!(),
            Size::Fit => {
                height_factor = 1.0f64.min(width_factor).min(height_factor);
                width_factor = height_factor;
            }
            Size::Cover => {
                height_factor = width_factor.min(height_factor);
                width_factor = height_factor;
            }
            Size::FitCover1 => {
                height_factor = width_factor.min(height_factor);
                if multi_cell && height_factor > 1.0 {
                    // As big as it would be in one cell, so icons don't shrink when there's room.
                    let (_, single) = self.scale_factors(group, metrics, 1);
                    height_factor = single.max(1.0);
                }
                width_factor = height_factor;
            }
            Size::Stretch => {}
        }
        if let Some(ratio) = self.max_xy_ratio
            && group.width * width_factor > group.height * height_factor * ratio
        {
            width_factor = group.height * height_factor * ratio / group.width;
        }
        (width_factor, height_factor)
    }

    fn aligned_y(&self, group: GlyphSize, metrics: Metrics) -> f64 {
        if self.size == Size::None && self.align_vertical == Align::None {
            return group.y;
        }
        let start = metrics.face_y + self.pad_bottom * metrics.face_height;
        let end = metrics.face_y + (metrics.face_height - group.height - self.pad_top * metrics.face_height);
        let center = (start + end) / 2.0;
        match self.align_vertical {
            Align::None if end < start => center,
            Align::None => start.max(group.y.min(end)),
            Align::Start => start,
            Align::End => end,
            Align::Center | Align::Center1 => center,
        }
    }

    fn aligned_x(&self, group: GlyphSize, metrics: Metrics, width: u8) -> f64 {
        if self.size == Size::None && self.align_horizontal == Align::None {
            return group.x;
        }
        let full_face_span = metrics.face_width + (width as f64 - 1.0) * metrics.cell_width;
        let pad_left = self.pad_left * metrics.face_width;
        let pad_right = self.pad_right * metrics.face_width;
        let start = pad_left;
        let end = full_face_span - group.width - pad_right;
        match self.align_horizontal {
            Align::None => start.max(group.x.min(end)),
            Align::Start => start,
            Align::End => start.max(end),
            Align::Center => start.max((start + end) / 2.0),
            Align::Center1 => {
                let end1 = metrics.face_width - group.width - pad_right;
                start.max((start + end1) / 2.0)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ghostty's test metrics: JetBrains Mono at 12 pt, 96 DPI.
    fn metrics() -> Metrics {
        Metrics {
            cell_width: 10.0,
            cell_height: 22.0,
            cell_baseline: 5.0,
            face_width: 9.6,
            face_height: 21.12,
            face_y: 0.2,
            icon_height: 21.12,
            icon_height_single: 44.48 / 3.0,
        }
    }

    fn close(a: GlyphSize, b: GlyphSize) {
        for (x, y) in [(a.width, b.width), (a.height, b.height), (a.x, b.x), (a.y, b.y)] {
            assert!((x - y).abs() < 1e-3, "{a:?} != {b:?}");
        }
    }

    /// Ghostty's own `Constraints` test cases.
    #[test]
    fn icons_are_sized_and_placed_as_in_ghostty() {
        let m = metrics();
        // Nerd Font default (0xEA61, nf-cod-lightbulb from Symbols Only).
        let rule = constraint_for(0xEA61).unwrap();
        assert_eq!((rule.size, rule.height, rule.align_horizontal), (Size::FitCover1, Height::Icon, Align::Center1));
        let bulb = GlyphSize { width: 9.015625, height: 13.015625, x: 3.015625, y: 3.76525 };
        close(rule.constrain(bulb, m, 1), GlyphSize { width: 7.2125, height: 10.4125, x: 0.8125, y: 5.950695224719102 });
        close(rule.constrain(bulb, m, 2), GlyphSize { width: bulb.width, height: bulb.height, x: 1.015625, y: 4.7483690308988775 });
        // Stretch (0xE0C0, nf-ple-flame_thick): exactly one or two cells.
        let rule = constraint_for(0xE0C0).unwrap();
        assert_eq!(rule.size, Size::Stretch);
        let flame = GlyphSize { width: 16.796875, height: 16.46875, x: -0.796875, y: 1.7109375 };
        close(rule.constrain(flame, m, 1), GlyphSize { width: 10.0, height: 22.0, x: 0.0, y: 0.0 });
        close(rule.constrain(flame, m, 2), GlyphSize { width: 20.0, height: 22.0, x: 0.0, y: 0.0 });
        // Plain `fit` (a symbol): scaled down to one cell, untouched with two.
        let fit = Constraint { size: Size::Fit, ..Constraint::NONE };
        let square = GlyphSize { width: 10.272, height: 10.272, x: 2.864, y: 5.304 };
        close(fit.constrain(square, m, 1), GlyphSize { width: 9.6, height: 9.6, x: 0.0, y: 5.64 });
        close(fit.constrain(square, m, 2), square);
    }

    #[test]
    fn lookup_matches_ghosttys_table() {
        assert!(constraint_for('A' as u32).is_none());
        assert!(constraint_for(0x30A2).is_none(), "katakana");
        assert!(constraint_for(0x2630).is_some());
        assert!(constraint_for(0x110000).is_none());
        assert!(RANGES.windows(2).all(|w| w[0].1 < w[1].0), "sorted, not overlapping");
    }

    #[test]
    fn metrics_split_extra_height_like_ghostty() {
        // SF Mono 15: 14.28 + 3.62 = 17.9 → an 18 px cell, then 23 px rows.
        // Natural: baseline 4 px up, face 0.38 px up; the 5 px extra splits 3 above, 2 below
        // (the face sits high, so the odd pixel goes on top).
        let m = Metrics::new(9.27, 14.2822, 3.6182, 10.5, 9.0, 23.0);
        assert_eq!(m.cell_baseline, 6.0);
        assert!((m.face_y - 2.3818).abs() < 1e-3, "{}", m.face_y);
        assert!((m.icon_height_single - (21.0 + 17.9004) / 3.0).abs() < 1e-3);
    }
}
