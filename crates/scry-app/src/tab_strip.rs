//! Project tabs in the title bar (spec: Project tabs). Reads the tab list from the workspace;
//! each tab holds a whole project.
//!
//! The active tab has the body's (darker) color and flows into it: rounded top corners on the
//! inside, and concave "flares" at the bottom corners curving out into the title bar.

use gpui::{Context, FontWeight, IntoElement, Render, Rgba, WeakEntity, Window, div, prelude::*, px};

use crate::icons::{self, icon};
use crate::theme::Theme;
use crate::workspace::Workspace;

/// Tab height; tabs sit on the bottom edge of the title bar.
const TAB_HEIGHT: f32 = 30.0;
/// Corner radius of the active tab's top corners and bottom flares.
pub const RADIUS: f32 = 8.0;

pub struct TabStrip {
    workspace: WeakEntity<Workspace>,
}

/// What one tab shows.
pub struct TabInfo {
    pub name: String,
    pub branch: String,
    pub changes: usize,
    pub activity: bool,
}

impl TabStrip {
    pub fn new(workspace: WeakEntity<Workspace>) -> Self {
        Self { workspace }
    }
}

impl Render for TabStrip {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx).clone();
        let (tabs, active) = self
            .workspace
            .upgrade()
            .map(|ws| ws.read(cx).tab_infos(cx))
            .unwrap_or_default();

        let mut row = div()
            .id("tab-strip")
            .flex()
            .flex_row()
            .items_end()
            .h_full()
            .min_w_0()
            // Room for the first tab's left flare.
            .pl(px(RADIUS))
            .overflow_x_scroll();

        for (index, tab) in tabs.into_iter().enumerate() {
            row = row.child(self.render_tab(index, tab, index == active, &theme, cx));
        }

        row.child(
            div()
                .id("new-tab")
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(24.))
                .ml(px(RADIUS + 2.))
                .mb(px(3.))
                .rounded_md()
                .cursor_pointer()
                .hover(|s| s.bg(theme.button_hover_bg))
                .child(icon(icons::ADD, 16.).text_color(theme.description))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.workspace.update(cx, |ws, cx| ws.prompt_open(window, cx)).ok();
                })),
        )
    }
}

impl TabStrip {
    fn render_tab(&self, index: usize, tab: TabInfo, is_active: bool, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let group = format!("tab-{index}");
        let tab_bg = theme.window_bg; // the body color, so the active tab flows into it

        let close = div()
            .id(("close-tab", index))
            .flex()
            .items_center()
            .justify_center()
            .size(px(18.))
            .rounded_sm()
            .hover(|s| s.bg(theme.button_hover_bg))
            .child(icon(icons::CLOSE, 14.).text_color(if is_active { theme.tab_active_fg } else { theme.tab_inactive_fg }))
            .when(!is_active, |d| d.invisible().group_hover(group.clone(), |s| s.visible()))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.workspace.update(cx, |ws, cx| ws.close(index, cx)).ok();
            }));

        // A background tab with unseen changes shows a dot until hovered.
        let status_slot = div()
            .relative()
            .flex_none()
            .size(px(18.))
            .when(tab.activity && !is_active, |d| {
                d.child(
                    div()
                        .absolute()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .group_hover(group.clone(), |s| s.invisible())
                        .child(icon(icons::CIRCLE_FILLED, 8.).text_color(theme.tab_inactive_fg)),
                )
            })
            .child(div().absolute().size_full().child(close));

        div()
            .id(("tab", index))
            .group(group.clone())
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap_1p5()
            .h(px(TAB_HEIGHT))
            .pl_3()
            .pr_1()
            .max_w(px(260.))
            .rounded_t(px(RADIUS))
            .text_color(if is_active { theme.tab_active_fg } else { theme.tab_inactive_fg })
            .cursor_pointer()
            .when(is_active, |d| {
                d.bg(tab_bg)
                    .child(flare(Side::Left, tab_bg, theme.title_bar))
                    .child(flare(Side::Right, tab_bg, theme.title_bar))
            })
            .when(!is_active, |d| d.hover(|s| s.bg(theme.button_hover_bg).text_color(theme.tab_active_fg)))
            .child(repo_icon(&tab.name))
            .child(div().truncate().child(tab.name))
            .when(!tab.branch.is_empty(), |d| {
                d.child(div().truncate().text_size(px(12.)).text_color(theme.description).child(tab.branch))
            })
            .when(tab.changes > 0, |d| {
                d.child(
                    div()
                        .px_1()
                        .rounded_md()
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .bg(theme.badge_bg)
                        .text_color(theme.badge_fg)
                        .child(tab.changes.to_string()),
                )
            })
            .child(status_slot)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.workspace.update(cx, |ws, cx| ws.activate(index, cx)).ok();
            }))
    }
}

#[derive(Clone, Copy)]
pub enum Side {
    Left,
    Right,
}

/// A concave corner just outside the active tab's bottom edge: a square of the tab color with a
/// quarter circle of the bar's color cut out of it, so the tab curves out into the bar. Also used
/// by the terminal tabs (`project.rs`).
pub fn flare(side: Side, tab_bg: Rgba, bar_bg: Rgba) -> impl IntoElement {
    let cutout = div().size_full().bg(bar_bg);
    let cutout = match side {
        Side::Left => cutout.rounded_br(px(RADIUS)),
        Side::Right => cutout.rounded_bl(px(RADIUS)),
    };
    let square = div().absolute().bottom_0().size(px(RADIUS)).bg(tab_bg).child(cutout);
    match side {
        Side::Left => square.left(px(-RADIUS)),
        Side::Right => square.right(px(-RADIUS)),
    }
}

/// Small colored square with the repo's first letter, standing in for VS Code's file-type icon.
fn repo_icon(name: &str) -> impl IntoElement {
    const PALETTE: [u32; 8] = [0x3794ff, 0xb180d7, 0xe06c75, 0xd19a66, 0xe5c07b, 0x89d185, 0x4ec9b0, 0x6796e6];
    // Stable across launches (not std's randomized hasher).
    let sum = name.chars().fold(0usize, |acc, c| acc.wrapping_add(c as usize));
    let color = gpui::rgb(PALETTE[sum % PALETTE.len()]);
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(14.))
        .rounded(px(3.))
        .bg(color)
        .text_size(px(9.))
        .font_weight(FontWeight::BOLD)
        .text_color(gpui::black())
        .child(name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default())
}
