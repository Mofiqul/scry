//! The active project's tabs in the title bar (spec 4.5, 9.8). Reads the tab list from the
//! workspace; each tab holds a split layout of panes.
//!
//! The tabs are pills in a rounded track (spec 4.6, `card_tabs`): the active one raised, the
//! others text on the track.

use std::collections::HashMap;

use gpui::{Context, FontWeight, IntoElement, Render, WeakEntity, Window, div, prelude::*, px};

use crate::motion::{Motion, TAB};

use crate::card_tabs;
use crate::icons::{self, icon};
use crate::process_icons::{self, ItemIcon};
use crate::project::{DragPill, DraggedPane, DraggedTab};
use crate::theme::Theme;
use crate::workspace::Workspace;


pub struct TabStrip {
    workspace: WeakEntity<Workspace>,
    /// The strip's width at the last frame, to size the pills.
    width: std::rc::Rc<std::cell::Cell<f32>>,
    /// The tab under the pointer: the separators beside it hide (spec 4.6).
    hovered: Option<usize>,
    /// The tabs' scrolling, and the active tab it last brought into view.
    scroll: gpui::ScrollHandle,
    shown: Option<usize>,
    /// Motion (spec 4.9): each tab's slot at the last frame, pills gliding from an old slot (the
    /// offset in slots), pills growing in, and the raised background sliding to the active slot.
    slots: HashMap<u64, usize>,
    glides: HashMap<u64, (f32, Motion)>,
    arrivals: HashMap<u64, Motion>,
    raised_at: Option<usize>,
    raised_glide: Option<(f32, Motion)>,
    /// Each tab's icon order at the last frame, and icons gliding to a new place in the stack
    /// (by tab and pane: the offset in places and its motion).
    icon_orders: HashMap<u64, Vec<u64>>,
    icon_glides: HashMap<(u64, u64), (f32, Motion)>,
}

/// What's left of a glide: its offset (in slots) scaled by the part still to go.
fn remaining(glide: Option<&(f32, Motion)>) -> f32 {
    glide.map_or(0.0, |(offset, motion)| offset * (1.0 - motion.progress()))
}

/// Each tab's glide when slots change: the offset (in slots) from where it's drawn now to its new
/// slot, `None` for a new tab; unmoved tabs are left out. `drawn` is where each tab is drawn now.
pub fn slot_changes(previous: &HashMap<u64, usize>, drawn: impl Fn(u64) -> f32, current: &[u64]) -> Vec<(u64, Option<f32>)> {
    current
        .iter()
        .enumerate()
        .filter_map(|(slot, &id)| match previous.get(&id) {
            Some(&old) if old != slot => Some((id, Some(drawn(id) - slot as f32))),
            Some(_) => None,
            None => Some((id, None)),
        })
        .collect()
}

/// What one tab shows: its focused pane's title and icon.
pub struct TabInfo {
    /// Stable for the tab's life (spec 4.9).
    pub id: u64,
    pub title: String,
    pub glyph: &'static str,
    /// The focused pane's folder: a terminal's working directory, a file's folder.
    pub subtitle: Option<String>,
    /// A file in it has unsaved changes.
    pub dirty: bool,
    /// Its focused pane shows a preview (replaced by the next file or diff opened from the
    /// sidebar): the title is italic.
    pub preview: bool,
    /// Its panes' icons (up to 4): the focused pane's first, then reading order.
    pub icons: Vec<ItemIcon>,
    /// The pane each icon stands for, so the stack can animate a reorder (spec 4.9).
    pub icon_ids: Vec<u64>,
}

impl TabStrip {
    pub fn new(workspace: WeakEntity<Workspace>) -> Self {
        Self {
            workspace,
            width: Default::default(),
            hovered: None,
            scroll: gpui::ScrollHandle::new(),
            shown: None,
            slots: HashMap::new(),
            glides: HashMap::new(),
            arrivals: HashMap::new(),
            raised_at: None,
            raised_glide: None,
            icon_orders: HashMap::new(),
            icon_glides: HashMap::new(),
        }
    }
}

/// A pill's widest and narrowest (spec 4.6); below the narrowest the track scrolls.
const PILL_MAX: f32 = 240.0;
const PILL_MIN: f32 = 64.0;
/// Between two pills: a 1 px separator and the 2 px gaps around it.
const SEPARATOR_SPACE: f32 = 5.0;
/// The `+` button and the room before it.
/// A tab's × button (and the unsaved dot's place).
pub const CLOSE_SIZE: f32 = 20.0;
/// The round `+` button, as big as the agent panel's.
const NEW_TAB_SIZE: f32 = 28.0;
const NEW_TAB_SPACE: f32 = NEW_TAB_SIZE + card_tabs::END_PADDING;

/// Each pill's width: an equal share of `available`, between the narrowest and widest.
pub fn pill_width(available: f32, tabs: usize) -> f32 {
    if tabs == 0 || available <= 0.0 {
        return PILL_MAX;
    }
    // The track's padding on each side, and between two pills a 1 px separator with a 2 px gap on
    // each side.
    let room = available - 2.0 * card_tabs::TRACK_PAD - SEPARATOR_SPACE * (tabs as f32 - 1.0);
    (room / tabs as f32).clamp(PILL_MIN, PILL_MAX)
}

impl Render for TabStrip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::frame_counter::rendered("TabStrip");
        let theme = Theme::get(cx).clone();
        let Some(workspace) = self.workspace.upgrade() else { return div().id("tab-strip") };
        let Some((tabs, active)) = workspace.read(cx).space_infos(cx) else { return div().id("tab-strip") };

        // Pills share the room left for them (measured last frame), down to their narrowest;
        // past that they scroll inside the box (spec 4.6). Pill `i` is the scroll item `2i`.
        let available = self.width.get() - card_tabs::END_PADDING - NEW_TAB_SPACE;
        let width = pill_width(available, tabs.len());

        // Motion (spec 4.9): pills glide to new slots, new ones grow in, the raised background
        // slides to the active tab. Each starts from where things are drawn now.
        let step = width + SEPARATOR_SPACE;
        let animate = crate::motion::enabled(cx);
        self.glides.retain(|_, (_, motion)| !motion.done());
        self.arrivals.retain(|_, motion| !motion.done());
        if self.raised_glide.as_ref().is_some_and(|(_, motion)| motion.done()) {
            self.raised_glide = None;
        }
        let ids: Vec<u64> = tabs.iter().map(|t| t.id).collect();
        if animate && !self.slots.is_empty() {
            let changes = slot_changes(&self.slots, |id| self.slots[&id] as f32 + remaining(self.glides.get(&id)), &ids);
            for (id, change) in changes {
                match change {
                    Some(offset) => {
                        self.glides.insert(id, (offset, Motion::new(TAB)));
                    }
                    None => {
                        self.arrivals.insert(id, Motion::new(TAB));
                    }
                }
            }
        }
        self.slots = ids.iter().enumerate().map(|(slot, &id)| (id, slot)).collect();
        if animate
            && let Some(at) = self.raised_at
            && at != active
        {
            let drawn = at as f32 + remaining(self.raised_glide.as_ref());
            self.raised_glide = Some((drawn - active as f32, Motion::new(TAB)));
        }
        self.raised_at = Some(active);
        if !self.glides.is_empty() || !self.arrivals.is_empty() || self.raised_glide.is_some() {
            window.request_animation_frame();
        }
        let raised_x = (active as f32 + remaining(self.raised_glide.as_ref())) * step;

        let mut track = div()
            .id("tab-scroll")
            .relative()
            .flex()
            .items_center()
            .gap(px(2.))
            .h_full()
            .min_w_0()
            .flex_shrink_1()
            .overflow_x_scroll()
            .track_scroll(&self.scroll)
            // A mouse wheel (up and down) scrolls the tabs sideways too; sideways movement is
            // GPUI's own.
            .on_scroll({
                let scroll = self.scroll.clone();
                cx.listener(move |_, event: &gpui::ScrollEvent, _, cx| {
                    if wheel_scrolls_sideways(&scroll, event) {
                        cx.notify();
                    }
                })
            });
        // The active tab's raised background, drawn once behind the pills so it can slide (it's
        // scroll item 0; pill `i` is item `2i + 1`).
        track = track.child(div().absolute().top_0().left(px(raised_x)).w(px(width)).h_full().rounded_full().bg(theme.tab_pill_bg).shadow_sm());
        // Switching tabs brings the active one into view.
        if self.shown != Some(active) {
            self.shown = Some(active);
            self.scroll.scroll_to_item(active * 2 + 1);
        }
        for (index, tab) in tabs.into_iter().enumerate() {
            if index > 0 {
                // Between two inactive tabs; hidden beside the active or hovered one.
                let beside = |i: usize| i == active || self.hovered == Some(i);
                let hidden = beside(index - 1) || beside(index);
                track = track.child(div().flex_none().w(px(1.)).h(px(14.)).bg(theme.tab_separator).when(hidden, |d| d.invisible()));
            }
            let offset = remaining(self.glides.get(&tab.id)) * step;
            let grown = self.arrivals.get(&tab.id).map_or(1.0, Motion::progress);
            let icon_offsets = self.icon_offsets(tab.id, &tab.icon_ids, animate);
            track = track.child(self.render_tab(index, tab, active, width, offset, grown, icon_offsets, &theme, cx));
        }
        if !self.icon_glides.is_empty() {
            window.request_animation_frame();
        }
        let boxed = boxed_track(&theme, track);

        let measured = self.width.clone();
        let entity = cx.entity().downgrade();
        let sizer = gpui::canvas(
            move |bounds, _, cx| {
                let width = f32::from(bounds.size.width);
                if (measured.get() - width).abs() > 0.5 {
                    measured.set(width);
                    entity.update(cx, |_, cx| cx.notify()).ok();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();

        div()
            .id("tab-strip")
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .h_full()
            .flex_1()
            .min_w_0()
            .pl(px(card_tabs::END_PADDING))
            .child(sizer)
            .child(boxed)
            .child(
                div()
                    .id("new-tab")
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(NEW_TAB_SIZE))
                    .ml(px(card_tabs::END_PADDING))
                    .rounded_full()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.button_hover_bg))
                    .child(icon(icons::ADD, 16.).text_color(theme.description))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.workspace.update(cx, |ws, cx| ws.new_tab(window, cx)).ok();
                    })),
            )
            // The rest of the strip moves the window (spec 4.4).
            .child(crate::workspace::window_drag_area(div().flex_1().h_full()))
    }
}

impl TabStrip {
    /// Where each of a tab's icons is drawn now, in px from its place in the stack: an icon whose
    /// place changed (its pane was focused, or another was) glides there from where it was drawn
    /// (spec 4.9). Records this frame's order.
    fn icon_offsets(&mut self, tab: u64, ids: &[u64], animate: bool) -> Vec<f32> {
        self.icon_glides.retain(|_, (_, motion)| !motion.done());
        if animate
            && let Some(previous) = self.icon_orders.get(&tab)
            && previous.as_slice() != ids
        {
            let previous: HashMap<u64, usize> = previous.iter().enumerate().map(|(place, &id)| (id, place)).collect();
            let glides = &self.icon_glides;
            let changes = slot_changes(&previous, |id| previous[&id] as f32 + remaining(glides.get(&(tab, id))), ids);
            for (id, change) in changes {
                if let Some(places) = change {
                    self.icon_glides.insert((tab, id), (places, Motion::new(TAB)));
                }
            }
        }
        self.icon_orders.insert(tab, ids.to_vec());
        ids.iter().map(|&id| remaining(self.icon_glides.get(&(tab, id))) * ICON_STEP).collect()
    }

    /// One pill, `offset` px from its slot while it glides there and `grown` (0–1) of its width
    /// while it arrives (spec 4.9).
    #[allow(clippy::too_many_arguments)]
    fn render_tab(
        &self,
        index: usize,
        tab: TabInfo,
        active: usize,
        width: f32,
        offset: f32,
        grown: f32,
        icon_offsets: Vec<f32>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_active = index == active;
        let group = format!("tab-{index}");
        let fg = if is_active { theme.tab_active_fg } else { theme.tab_inactive_fg };

        let close = div()
            .id(("close-tab", index))
            .flex()
            .items_center()
            .justify_center()
            .size(px(CLOSE_SIZE))
            .rounded_full()
            .hover(|s| s.bg(theme.button_hover_bg))
            .child(icon(icons::CLOSE, 16.).text_color(fg))
            .invisible()
            .group_hover(group.clone(), |s| s.visible())
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.workspace.update(cx, |ws, cx| ws.close_space(index, window, cx)).ok();
            }));

        // Over the pill's right end, on the pill's colour so it covers the end of the title
        // (spec 4.5): unsaved changes show a dot until hovered, then the ×.
        // The × only on hover; an unsaved tab's dot stays.
        let shown = tab.dirty;
        let status_slot = div()
            .absolute()
            // Centred inside the pill's 1 px border.
            .top(px((card_tabs::PILL_HEIGHT - 2. - CLOSE_SIZE) / 2.))
            .right(px((card_tabs::PILL_HEIGHT - 2. - CLOSE_SIZE) / 2.))
            .size(px(CLOSE_SIZE))
            .rounded_full()
            .bg(if is_active { theme.tab_pill_bg } else { theme.tab_track_bg })
            .when(!shown, |d| d.invisible().group_hover(group.clone(), |s| s.visible()))
            .when(tab.dirty, |d| {
                d.child(
                    div()
                        .absolute()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .group_hover(group.clone(), |s| s.invisible())
                        .child(icon(icons::CIRCLE_FILLED, 8.).text_color(fg)),
                )
            })
            .child(div().absolute().size_full().child(close));

        let dragged = DraggedTab { index, title: tab.title.clone(), glyph: tab.glyph };
        let outline = theme.focus_border;
        card_tabs::pill(("tab", index), is_active, false, theme)
            .group(group.clone())
            .flex_none()
            .w(px(width * grown))
            .left(px(offset))
            .when(grown < 1.0, |d| d.opacity(grown))
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                let now = if *hovered { Some(index) } else { this.hovered.filter(|&i| i != index) };
                if this.hovered != now {
                    this.hovered = now;
                    cx.notify();
                }
            }))
            .relative()
            .overflow_hidden()
            .border_1()
            .border_color(gpui::transparent_black())
            // Drag a tab onto another to reorder; drop a pane on one to move it there (spec 4.5).
            .on_drag(dragged, |tab, _, _, cx| cx.new(|_| DragPill { title: tab.title.clone(), glyph: tab.glyph }))
            .drag_over::<DraggedTab>(move |style, _, _, _| style.border_color(outline))
            .drag_over::<DraggedPane>(move |style, _, _, _| style.border_color(outline))
            .on_drop(cx.listener(move |this, tab: &DraggedTab, _, cx| {
                this.workspace.update(cx, |ws, cx| ws.move_space(tab.index, index, cx)).ok();
            }))
            .on_drop(cx.listener(move |this, pane: &DraggedPane, window, cx| {
                this.workspace.update(cx, |ws, cx| ws.move_pane_to_space(pane.id, index, window, cx)).ok();
            }))
            .child(icon_stack(&tab.icons, &icon_offsets, fg, if is_active { theme.tab_pill_bg } else { theme.tab_track_bg }))
            .child(card_tabs::title(tab.title).max_w(px(140.)).when(tab.preview, |d| d.italic()))
            .when_some(tab.subtitle, |d, subtitle| {
                d.child(card_tabs::title(subtitle).flex_shrink(4.).text_size(px(12.)).text_color(theme.description))
            })
            .child(div().flex_1())
            .child(status_slot)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.workspace.update(cx, |ws, cx| ws.activate_space(index, window, cx)).ok();
            }))
    }
}

/// A tab's panes' icons side by side: app-style tiles for terminals (spec 4.5).
/// A scrolling row of pills in a rounded track (the project's tabs, the agent panel's): GPUI clips
/// to rectangles, so a pill scrolled past the box's end would show square in its rounded corners:
/// a half ring in the title bar's colour over each end, its inner edge the box's rounded end,
/// paints over anything outside that curve.
pub fn boxed_track(theme: &Theme, scrolling: impl IntoElement) -> gpui::Div {
    let corner = |left: bool| {
        const RADIUS: f32 = card_tabs::TRACK_HEIGHT / 2.0;
        const RING: f32 = 10.0;
        let ring = div()
            .absolute()
            .top(px(-RING))
            .size(px(2. * (RADIUS + RING)))
            .rounded_full()
            .border(px(RING))
            .border_color(theme.title_bar)
            .map(|d| if left { d.left(px(-RING)) } else { d.left(px(-RADIUS - RING)) });
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .w(px(RADIUS))
            .overflow_hidden()
            .map(|d| if left { d.left_0() } else { d.right_0() })
            .child(ring)
    };
    card_tabs::track(theme).relative().min_w_0().child(scrolling).child(corner(true)).child(corner(false))
}

/// A mouse wheel (up and down) scrolls a row of tabs sideways too; sideways movement is GPUI's own.
pub fn wheel_scrolls_sideways(scroll: &gpui::ScrollHandle, event: &gpui::ScrollEvent) -> bool {
    let delta = event.delta.pixel_delta(px(20.));
    if delta.y.abs() <= delta.x.abs() {
        return false;
    }
    let max = scroll.max_offset().x;
    let mut offset = scroll.offset();
    offset.x = (offset.x + delta.y).clamp(-max, px(0.));
    scroll.set_offset(offset);
    true
}

/// How far apart icons sit in the stack: an 18 px tile in its 1.5 px ring, less the overlap.
const OVERLAP: f32 = 7.0;
const ICON_STEP: f32 = 18.0 + 3.0 - OVERLAP - 1.5;

/// A tab's pane icons, stacked like avatars: the first (the focused pane's) on top at the left,
/// each next one tucked under the one before, ringed in the pill's colour `ring` so the edges
/// read (spec 4.5). Later children paint on top, so they're laid out right to left in reverse.
fn icon_stack(icons: &[ItemIcon], offsets: &[f32], color: gpui::Rgba, ring: gpui::Rgba) -> impl IntoElement {
    const SIZE: f32 = 16.0; // an 18 px tile
    let last = icons.len().saturating_sub(1);
    div().flex().flex_row_reverse().flex_none().items_center().children(icons.iter().enumerate().rev().map(|(i, item_icon)| {
        div()
            .flex_none()
            .p(px(1.5))
            .rounded(px(5.5))
            .when(icons.len() > 1, |d| d.bg(ring))
            .when(i < last, |d| d.mr(px(-OVERLAP - 1.5)))
            .when(i == 0, |d| d.ml(px(-1.5)))
            .when_some(offsets.get(i).filter(|o| o.abs() > 0.01), |d, offset| d.relative().left(px(*offset)))
            .child(process_icons::render(*item_icon, SIZE, color))
    }))
}

/// Small colored square with the repo's first letter, standing in for VS Code's file-type icon.
pub fn repo_icon(name: &str, size: f32) -> impl IntoElement {
    const PALETTE: [u32; 8] = [0x3794ff, 0xb180d7, 0xe06c75, 0xd19a66, 0xe5c07b, 0x89d185, 0x4ec9b0, 0x6796e6];
    // Stable across launches (not std's randomized hasher).
    let sum = name.chars().fold(0usize, |acc, c| acc.wrapping_add(c as usize));
    let color = gpui::rgb(PALETTE[sum % PALETTE.len()]);
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(size))
        .rounded(px(size * 3. / 14.))
        .bg(color)
        .text_size(px(size * 9. / 14.))
        .font_weight(FontWeight::BOLD)
        .text_color(gpui::black())
        .child(name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pills_share_the_room_between_their_narrowest_and_widest() {
        assert_eq!(pill_width(2000.0, 3), PILL_MAX, "few tabs: full width");
        assert_eq!(pill_width(1000.0, 10), (1000.0 - 2.0 * card_tabs::TRACK_PAD - 45.0) / 10.0, "an equal share");
        assert_eq!(pill_width(500.0, 20), PILL_MIN, "then the narrowest, and the track scrolls");
        assert_eq!(pill_width(0.0, 4), PILL_MAX, "not measured yet");

        // Slots: a moved tab glides from where it's drawn; a new one arrives; unmoved ones stay.
        let previous: HashMap<u64, usize> = [(10, 0), (11, 1), (12, 2)].into();
        let changes = slot_changes(&previous, |id| previous[&id] as f32, &[10, 12, 13]);
        assert_eq!(changes, [(12, Some(1.0)), (13, None)], "tab 11 closed: 12 glides one slot left, 13 is new");
    }
}
