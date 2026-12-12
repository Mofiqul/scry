//! The title bar's tabs (spec 4.6): pills in a rounded track, like a segmented control, for the
//! project's tabs (4.5) and the left pane's (6.1).

use gpui::{Div, ElementId, Stateful, div, prelude::*, px};

use crate::theme::Theme;

/// Room after the track.
pub const END_PADDING: f32 = 7.0;

/// The track's height (it fits the title bar as it always has), the room between the pills and
/// its edge, and so the pills' height.
pub const TRACK_HEIGHT: f32 = 32.0;
pub const TRACK_PAD: f32 = 2.0;
pub const PILL_HEIGHT: f32 = TRACK_HEIGHT - 2.0 * TRACK_PAD;

/// The track holding a group of pills: it shrinks with them down to their least widths (put it
/// in a scrolling container for more).
pub fn track(theme: &Theme) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(2.))
        .p(px(TRACK_PAD))
        .h(px(TRACK_HEIGHT))
        .flex_shrink_1()
        .rounded_full()
        .bg(theme.tab_track_bg)
}

/// A popover's corners (the project list, Quick Open, the server picker) and its rows' and
/// input's: concentric, the rows sitting 6 px in (spec 4.5).
pub const POPOVER_RADIUS: f32 = 16.0;
pub const ROW_RADIUS: f32 = 10.0;

/// One pill in a track: the active one in the bright text colour, raised in the pill colour when
/// `raised` (else the track draws its raised background, to slide it, spec 4.9), the others plain
/// text (a soft fill on hover). Add the icon, title and the rest as children. GPUI takes one
/// hover style per element, so callers don't add one.
pub fn pill(id: impl Into<ElementId>, active: bool, raised: bool, theme: &Theme) -> Stateful<Div> {
    let hover_bg = gpui::Hsla::from(theme.tab_pill_bg).opacity(0.5);
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .h(px(PILL_HEIGHT))
        .px(px(10.))
        .rounded_full()
        .cursor_pointer()
        .map(|d| {
            if active {
                d.when(raised, |d| d.bg(theme.tab_pill_bg).shadow_sm()).text_color(theme.tab_active_fg)
            } else {
                d.text_color(theme.tab_inactive_fg).hover(move |s| s.bg(hover_bg))
            }
        })
}

/// The title bar's 1 px bottom line (add it to a `relative` bar).
pub fn bottom_border(theme: &Theme) -> Div {
    div().absolute().left_0().right_0().bottom_0().h(px(1.)).bg(theme.card_border)
}

/// A pill's title: truncates when narrow.
pub fn title(text: impl IntoElement) -> Div {
    div().min_w_0().flex_shrink_1().truncate().child(text)
}
