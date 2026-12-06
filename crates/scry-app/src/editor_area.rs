//! The editor area's tabs (spec: section 2, editor area): VS Code's preview tabs (a single click
//! opens a tab the next single click replaces; a double-click, Enter or an edit keeps it), opening
//! an already-open file focuses its tab, and closing picks the neighbour.
//!
//! [`Tabs`] is plain bookkeeping, generic over what a tab holds, so it's tested without a UI.

use gpui::{AnyElement, App, ClickEvent, ElementId, FontWeight, Hsla, IntoElement, SharedString, Window, div, prelude::*, px};

use crate::icons::{self, icon};
use crate::tab_strip;
use crate::theme::Theme;

pub struct Tab<T> {
    /// Identity: the same key opens the same tab (`file:<path>`, `diff:<group>:<path>`).
    pub key: String,
    pub item: T,
    /// Replaced by the next preview open.
    pub preview: bool,
}

pub struct Tabs<T> {
    pub tabs: Vec<Tab<T>>,
    pub active: Option<usize>,
}

impl<T> Default for Tabs<T> {
    fn default() -> Self {
        Self { tabs: Vec::new(), active: None }
    }
}

/// Which tab is active after removing tab `removed`: tabs after it shift left; removing the active
/// tab selects the one before it (or the new first tab).
pub fn active_after_removal(active: usize, removed: usize) -> usize {
    if active > removed { active - 1 } else if active == removed { removed.saturating_sub(1) } else { active }
}

impl<T> Tabs<T> {
    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    pub fn active_tab(&self) -> Option<&Tab<T>> {
        self.active.and_then(|i| self.tabs.get(i))
    }

    pub fn position(&self, key: &str) -> Option<usize> {
        self.tabs.iter().position(|t| t.key == key)
    }

    /// Opens a tab and makes it active, returning its index. An open tab with the same key is
    /// reused (and kept, if this open isn't a preview). A preview open replaces the existing
    /// preview tab in place; otherwise the new tab goes right of the active one. `make` builds the
    /// item only when a new tab is needed.
    pub fn open(&mut self, key: String, preview: bool, make: impl FnOnce() -> T) -> usize {
        if let Some(index) = self.position(&key) {
            if !preview {
                self.tabs[index].preview = false;
            }
            self.active = Some(index);
            return index;
        }
        let tab = Tab { key, item: make(), preview };
        let index = match self.tabs.iter().position(|t| t.preview).filter(|_| preview) {
            Some(index) => {
                self.tabs[index] = tab;
                index
            }
            None => {
                let index = self.active.map_or(self.tabs.len(), |a| a + 1).min(self.tabs.len());
                self.tabs.insert(index, tab);
                index
            }
        };
        self.active = Some(index);
        index
    }

    /// Makes a preview tab permanent.
    pub fn pin(&mut self, index: usize) {
        if let Some(tab) = self.tabs.get_mut(index) {
            tab.preview = false;
        }
    }

    /// Removes a tab; the active one moves to a neighbour.
    pub fn close(&mut self, index: usize) -> Option<Tab<T>> {
        if index >= self.tabs.len() {
            return None;
        }
        let tab = self.tabs.remove(index);
        self.active = if self.tabs.is_empty() { None } else { self.active.map(|a| active_after_removal(a, index)) };
        Some(tab)
    }

    /// ⌃Tab / ⌃⇧Tab: the next or previous tab, wrapping around.
    pub fn cycle(&mut self, forward: bool) -> Option<usize> {
        let len = self.tabs.len();
        let active = self.active?;
        let next = if forward { (active + 1) % len } else { (active + len - 1) % len };
        self.active = Some(next);
        Some(next)
    }
}

/// What a tab shows in the bar.
pub struct TabLook {
    pub title: String,
    pub glyph: &'static str,
    pub glyph_color: Option<Hsla>,
    pub title_color: Option<Hsla>,
    pub preview: bool,
    pub dirty: bool,
    pub deleted: bool,
}

/// One editor tab, styled like the project and terminal tabs (rounded active tab with flares).
/// A dot stands in for the close button while there are unsaved changes; hovering shows `×`.
pub fn render_tab(
    index: usize,
    active: bool,
    look: TabLook,
    theme: &Theme,
    on_select: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let group: SharedString = format!("editor-tab-{index}").into();
    let fg: Hsla = if active { theme.tab_active_fg.into() } else { theme.tab_inactive_fg.into() };

    let close = div()
        .id(ElementId::NamedInteger("close-editor-tab".into(), index as u64))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(18.))
        .rounded_sm()
        .hover(|s| s.bg(theme.button_hover_bg))
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            on_close(window, cx);
        });
    let close = if look.dirty {
        // Dot, swapped for × on hover.
        close
            .child(div().group_hover(group.clone(), |s| s.invisible()).child(icon(icons::CIRCLE_FILLED, 10.).text_color(fg)))
            .child(div().absolute().invisible().group_hover(group.clone(), |s| s.visible()).child(icon(icons::CLOSE, 14.).text_color(fg)))
            .relative()
    } else {
        close
            .child(icon(icons::CLOSE, 14.).text_color(fg))
            .when(!active, |d| d.invisible().group_hover(group.clone(), |s| s.visible()))
    };

    div()
        .id(ElementId::NamedInteger("editor-tab".into(), index as u64))
        .group(group)
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .h(px(26.))
        .rounded_t(px(tab_strip::RADIUS))
        .min_w(px(80.))
        .max_w(px(220.))
        .pl(px(10.))
        .pr(px(4.))
        .cursor_pointer()
        .text_size(px(13.))
        .text_color(fg)
        .when(active, |d| {
            d.bg(theme.tab_active_bg)
                .child(tab_strip::flare(tab_strip::Side::Left, theme.tab_active_bg, theme.tab_bar_bg))
                .child(tab_strip::flare(tab_strip::Side::Right, theme.tab_active_bg, theme.tab_bar_bg))
        })
        .when(!active, |d| d.hover(|s| s.bg(theme.button_hover_bg).text_color(theme.tab_active_fg)))
        .child(icon(look.glyph, 14.).text_color(look.glyph_color.unwrap_or(fg)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .when_some(look.title_color, |d, c| d.text_color(c))
                .when(look.preview, |d| d.italic())
                .when(look.deleted, |d| d.line_through())
                .when(active, |d| d.font_weight(FontWeight::MEDIUM))
                .child(look.title),
        )
        .child(close)
        .on_click(on_select)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(tabs: &Tabs<()>) -> Vec<String> {
        tabs.tabs.iter().map(|t| format!("{}{}", t.key, if t.preview { "*" } else { "" })).collect()
    }

    #[test]
    fn preview_tabs_are_replaced_until_kept() {
        let mut tabs = Tabs::default();
        tabs.open("a".into(), true, || ());
        tabs.open("b".into(), true, || ());
        assert_eq!(keys(&tabs), ["b*"], "the second preview replaced the first");
        tabs.open("b".into(), false, || ()); // double-click keeps it
        tabs.open("c".into(), true, || ());
        assert_eq!(keys(&tabs), ["b", "c*"]);
        tabs.pin(1); // an edit keeps it
        tabs.open("d".into(), true, || ());
        assert_eq!((keys(&tabs), tabs.active), (vec!["b".into(), "c".into(), "d*".into()], Some(2)));
    }

    #[test]
    fn opening_an_open_file_focuses_its_tab() {
        let mut tabs = Tabs::default();
        tabs.open("a".into(), false, || ());
        tabs.open("b".into(), false, || ());
        let mut made = false;
        assert_eq!(tabs.open("a".into(), true, || made = true), 0);
        assert!(!made, "no new item built");
        assert_eq!((tabs.active, keys(&tabs)), (Some(0), vec!["a".into(), "b".into()]));
        // New tabs go right of the active one.
        tabs.open("c".into(), false, || ());
        assert_eq!(keys(&tabs), ["a", "c", "b"]);
    }

    #[test]
    fn closing_and_cycling() {
        let mut tabs = Tabs::default();
        for key in ["a", "b", "c"] {
            tabs.open(key.into(), false, || ());
        }
        assert_eq!(tabs.cycle(true), Some(0), "wraps to the first");
        assert_eq!(tabs.cycle(false), Some(2), "and back to the last");
        tabs.close(2);
        assert_eq!(tabs.active, Some(1), "the active last tab: the one before");
        tabs.close(0);
        assert_eq!((tabs.active, keys(&tabs)), (Some(0), vec!["b".into()]));
        tabs.close(0);
        assert_eq!(tabs.active, None);
        assert_eq!(active_after_removal(3, 1), 2);
        assert_eq!(active_after_removal(1, 3), 1);
    }
}
