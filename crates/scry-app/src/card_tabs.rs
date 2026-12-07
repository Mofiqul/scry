//! Tab bars with VS Code's exact geometry (spec 4.6): the cards' bars (left, editor, right) and
//! the project tabs in the title bar (4.5). A 31 px bar over a 1 px border; the active tab runs the
//! full height (flush in the card's corner when first in a card), with 1 px edges, 6 px rounded top
//! corners and 6 px flares into the border; dividers between inactive tabs.

use gpui::{Div, ElementId, Rgba, Stateful, div, prelude::*, px};

use crate::theme::Theme;

/// The bar: 31 px plus its 1 px bottom border.
pub const BAR_HEIGHT: f32 = 32.0;
/// The active tab's inner top corners and bottom flares.
const RADIUS: f32 = 6.0;
/// The card's own corner radius, minus its border (the first tab sits in that corner).
const CARD_INNER_RADIUS: f32 = 7.0;
/// Between the icon, title and close button.
const GAP: f32 = 5.0;
/// Room after the last tab for an active tab's right flare.
pub const END_PADDING: f32 = RADIUS + 1.0;

/// The bar; put the tabs (and actions) in it. Its bottom border is drawn first so the active tab
/// can cover it.
pub fn bar(theme: &Theme) -> Div {
    div()
        .relative()
        .flex()
        .flex_none()
        .items_start()
        .h(px(BAR_HEIGHT))
        .bg(theme.tab_bar_bg)
        .child(bottom_border(theme))
}

/// A bar's 1 px bottom border (add it first, to a `relative` bar, so the active tab covers it).
pub fn bottom_border(theme: &Theme) -> Div {
    div().absolute().left_0().right_0().bottom_0().h(px(1.)).bg(theme.card_border)
}

/// Where a tab sits among its neighbours.
#[derive(Clone, Copy)]
pub struct Place {
    pub index: usize,
    pub active: bool,
    /// The tab before this one is the active one (no divider between them).
    pub after_active: bool,
}

/// One tab's frame in a card's bar: padding, height, background, edges, flares and divider. Add
/// the icon, title and close button as children (they're laid out in a row with 7 px gaps).
pub fn tab(id: impl Into<ElementId>, place: Place, tab_bg: Rgba, theme: &Theme) -> Stateful<Div> {
    frame(id, place, tab_bg, theme.tab_bar_bg, true, theme)
}

/// The same frame for a bar outside a card (the title bar): the first tab has edges and flares
/// on both sides, and the bar's colour is `bar_bg`.
pub fn free_tab(id: impl Into<ElementId>, place: Place, tab_bg: Rgba, bar_bg: Rgba, theme: &Theme) -> Stateful<Div> {
    frame(id, place, tab_bg, bar_bg, false, theme)
}

fn frame(id: impl Into<ElementId>, place: Place, tab_bg: Rgba, bar_bg: Rgba, in_card: bool, theme: &Theme) -> Stateful<Div> {
    // In a card, the first tab sits in the card's rounded corner, edged by the card itself.
    let flush = in_card && place.index == 0;
    div()
        .id(id)
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(GAP))
        .pl(px(5.))
        .pr(px(7.))
        .cursor_pointer()
        // The edges are drawn as children, not as the tab's border: GPUI paints a border over the
        // children, which would run the straight edge through the corner and flare curves.
        .when(place.active, |d| {
            d.h(px(BAR_HEIGHT))
                .bg(tab_bg)
                .pr(px(8.)) // the edge column, then the usual 7 px
                .rounded_tr(px(RADIUS))
                .child(corner(Side::Right, theme))
                .child(edge(Side::Right, theme))
                .child(flare(Side::Right, tab_bg, bar_bg, theme))
                .when(flush, |d| d.rounded_tl(px(CARD_INNER_RADIUS)))
                .when(!flush, |d| {
                    d.pl(px(6.))
                        .rounded_tl(px(RADIUS))
                        .child(corner(Side::Left, theme))
                        .child(edge(Side::Left, theme))
                        .child(flare(Side::Left, tab_bg, bar_bg, theme))
                })
        })
        .when(!place.active, |d| {
            // Above the border (a bar outside a card aligns its tabs to the bottom).
            d.h(px(BAR_HEIGHT - 1.)).when(!in_card, |d| d.mb(px(1.))).when(place.index > 0 && !place.after_active, |d| {
                d.child(div().absolute().left_0().top(px(7.5)).w(px(1.)).h(px(16.)).bg(theme.tab_separator))
            })
        })
}

#[derive(Clone, Copy)]
enum Side {
    Left,
    Right,
}

/// A rounded box big enough for its radius (GPUI caps a corner's radius at half the box's size),
/// for the curves below; they show only its corner through a small clipping square.
fn curve_box() -> Div {
    div().absolute().size(px(2. * RADIUS + 2.))
}

/// The edge line around the active tab's rounded top corner: a bordered rounded box seen through a
/// square in the corner. The tab's outermost column is its edge column.
fn corner(side: Side, theme: &Theme) -> Div {
    let curve = curve_box().top_0().border_color(theme.card_border).border_t_1();
    let curve = match side {
        Side::Left => curve.left_0().border_l_1().rounded_tl(px(RADIUS)),
        Side::Right => curve.right_0().border_r_1().rounded_tr(px(RADIUS)),
    };
    let square = div().absolute().top_0().size(px(RADIUS + 1.)).overflow_hidden().child(curve);
    match side {
        Side::Left => square.left_0(),
        Side::Right => square.right_0(),
    }
}

/// The straight part of an edge, between the top corner and the bottom flare.
fn edge(side: Side, theme: &Theme) -> Div {
    let line = div().absolute().top(px(RADIUS + 1.)).bottom(px(RADIUS + 1.)).w(px(1.)).bg(theme.card_border);
    match side {
        Side::Left => line.left_0(),
        Side::Right => line.right_0(),
    }
}

/// The concave curve where the active tab's edge meets the bar's bottom border: a square of the
/// tab's colour with the bar's colour cut out of it (a rounded box seen through the square), the
/// cut-out edged in the border colour.
fn flare(side: Side, tab_bg: Rgba, bar_bg: Rgba, theme: &Theme) -> Div {
    let cutout = curve_box().bottom_0().bg(bar_bg).border_color(theme.card_border).border_b_1();
    let cutout = match side {
        Side::Left => cutout.right_0().border_r_1().rounded_br(px(RADIUS)),
        Side::Right => cutout.left_0().border_l_1().rounded_bl(px(RADIUS)),
    };
    // One column wider than the radius: its first column is the tab's edge column, where the
    // straight edge turns into the curve.
    let square = div().absolute().bottom_0().size(px(RADIUS + 1.)).overflow_hidden().bg(tab_bg).child(cutout);
    match side {
        Side::Left => square.left(px(-RADIUS)),
        Side::Right => square.right(px(-RADIUS)),
    }
}

/// A tab's title: truncates, and sits 1 px below centre like VS Code's.
pub fn title(text: impl IntoElement) -> Div {
    div().flex_1().min_w_0().truncate().relative().top(px(1.)).child(text)
}
