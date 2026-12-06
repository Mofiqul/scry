//! Drawing the Source Control Graph (spec: Graph): a commit row's lanes, dot and ref badges.

use gpui::{AnyElement, Bounds, Hsla, IntoElement, PathBuilder, Pixels, canvas, div, fill, point, prelude::*, px, size};
use scry_core::graph::{Commit, Half, RefKind, Row};

use crate::icons::{self, icon};
use crate::theme::Theme;

pub const ROW_HEIGHT: f32 = 22.;
/// Lanes are this far apart.
const LANE: f32 = 12.;
/// Lanes drawn at most (wider histories are clipped).
const MAX_LANES: usize = 10;

/// VS Code's `scmGraph.foreground1–5`.
fn lane_color(index: usize) -> Hsla {
    const COLORS: [u32; 5] = [0xffb000, 0xdc267f, 0x994f00, 0x40b0a6, 0xb66dff];
    gpui::rgb(COLORS[index % COLORS.len()]).into()
}

/// The graph column's width for histories `lanes` wide.
pub fn graph_width(lanes: usize) -> f32 {
    lanes.clamp(1, MAX_LANES) as f32 * LANE + 4.
}

/// One row's lanes: straight lines, curves into and out of merges, and the commit's dot (a ring
/// for HEAD, filled in the editor colour).
pub fn lanes(row: &Row, head: bool, width: f32, theme: &Theme) -> AnyElement {
    let row = row.clone();
    let hole: Hsla = theme.card_bg.into();
    canvas(|_, _, _| {}, move |bounds: Bounds<Pixels>, _, window, _| {
        let x = |lane: usize| bounds.origin.x + px(LANE / 2. + 2. + lane as f32 * LANE);
        let top = bounds.origin.y;
        let mid = bounds.origin.y + px(ROW_HEIGHT / 2.);
        let bottom = bounds.origin.y + px(ROW_HEIGHT);
        for line in &row.lines {
            if line.from >= MAX_LANES || line.to >= MAX_LANES {
                continue;
            }
            let (start, end) = match line.half {
                Half::Top => (point(x(line.from), top), point(x(line.to), mid)),
                Half::Bottom => (point(x(line.from), mid), point(x(line.to), bottom)),
            };
            let mut path = PathBuilder::stroke(px(1.5));
            path.move_to(start);
            if start.x == end.x {
                path.line_to(end);
            } else {
                // A smooth S between lanes, vertical at both ends.
                let middle = (start.y + end.y) / 2.;
                path.cubic_bezier_to(end, point(start.x, middle), point(end.x, middle));
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, lane_color(line.color));
            }
        }
        if row.node < MAX_LANES {
            let radius = px(4.);
            let dot = Bounds::new(point(x(row.node) - radius, mid - radius), size(radius * 2., radius * 2.));
            let color = lane_color(row.color);
            if head {
                window.paint_quad(fill(dot, hole).corner_radii(radius).border_widths(px(1.5)).border_color(color));
            } else {
                window.paint_quad(fill(dot, color).corner_radii(radius));
            }
        }
    })
    .w(px(width))
    .h(px(ROW_HEIGHT))
    .flex_none()
    .into_any_element()
}

/// The commit's ref badges: the current branch filled (branch icon), remote branches (cloud
/// icon) and tags (tag icon) outlined, like VS Code's graph.
pub fn badges(commit: &Commit, theme: &Theme) -> Vec<AnyElement> {
    commit
        .refs
        .iter()
        .map(|r| {
            let (glyph, filled) = match r.kind {
                RefKind::Head => (icons::GIT_BRANCH, true),
                RefKind::Branch => (icons::GIT_BRANCH, false),
                RefKind::Remote => (icons::CLOUD, false),
                RefKind::Tag => (icons::TAG, false),
            };
            let fg: Hsla = if filled { theme.badge_fg.into() } else { theme.description.into() };
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_0p5()
                .h(px(16.))
                .max_w(px(140.))
                .px_1()
                .rounded_full()
                .text_size(px(11.))
                .text_color(fg)
                .when(filled, |d| d.bg(theme.badge_bg))
                .when(!filled, |d| d.border_1().border_color(theme.border))
                .child(icon(glyph, 12.).text_color(fg))
                .child(div().min_w_0().truncate().child(r.name.clone()))
                .into_any_element()
        })
        .collect()
}
