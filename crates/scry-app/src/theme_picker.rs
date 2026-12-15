//! The colour theme picker (spec 4.2): ⌘K ⌘T or Scry ▸ Settings ▸ Color Theme…, as in VS Code.
//! A filter over every theme found; the selected row is previewed live, Enter keeps it (the
//! workspace writes it to `config.toml`) and Esc puts the old theme back.
//!
//! Built like Quick Open, and answers the same keys (its key context is "QuickOpen").

use std::rc::Rc;

use gpui::{Context, Entity, EventEmitter, Hsla, IntoElement, Render, ScrollStrategy, UniformListScrollHandle, Window, div, prelude::*, px, uniform_list};

use crate::actions::{ConfirmResult, DismissQuickOpen, SelectNextResult, SelectPreviousResult};
use crate::card_tabs::{POPOVER_RADIUS, ROW_RADIUS};
use crate::quick_open::{fuzzy, highlighted};
use crate::text_input::{Changed, TextInput};
use crate::theme::Theme;

const VISIBLE_ROWS: usize = 12;
const ROW_HEIGHT: f32 = 24.0;

#[derive(Debug, Clone, PartialEq)]
pub enum ThemePickerEvent {
    /// The selection moved to this theme: show it.
    Preview(String),
    /// Enter (or a click): keep this theme; `dark` is its appearance.
    Confirm { name: String, dark: bool },
    /// Esc or a click outside: put the theme from before back.
    Dismiss,
}

/// A theme that matches the filter, with the matched characters.
#[derive(Debug, Clone, PartialEq)]
struct Row {
    name: String,
    dark: bool,
    positions: Vec<usize>,
}

pub struct ThemePicker {
    input: Entity<TextInput>,
    /// Every theme: name and whether it's dark.
    themes: Vec<(String, bool)>,
    rows: Vec<Row>,
    selected: usize,
    scroll: UniformListScrollHandle,
    /// The theme last sent as [`ThemePickerEvent::Preview`] (at first, the one in use).
    previewing: String,
}

impl EventEmitter<ThemePickerEvent> for ThemePicker {}

impl ThemePicker {
    /// `current` is the theme in use, selected at first.
    pub fn new(themes: Vec<(String, bool)>, current: String, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| TextInput::new("Select Color Theme", cx));
        cx.subscribe(&input, |this, _, _: &Changed, cx| this.rebuild(cx)).detach();
        let mut this = Self { input, themes, rows: Vec::new(), selected: 0, scroll: UniformListScrollHandle::new(), previewing: current };
        this.rebuild(cx);
        if let Some(at) = this.rows.iter().position(|r| r.name == this.previewing) {
            this.selected = at;
            this.scroll.scroll_to_item(at, ScrollStrategy::Center);
        }
        this
    }

    pub fn focus(&self, window: &mut Window, cx: &mut gpui::App) {
        self.input.update(cx, |input, cx| input.focus(window, cx));
    }

    #[cfg(test)]
    pub fn set_query(&mut self, text: &str, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.set_text(text.to_string(), cx));
        self.rebuild(cx);
    }

    #[cfg(test)]
    fn row_names(&self) -> Vec<&str> {
        self.rows.iter().map(|r| r.name.as_str()).collect()
    }

    /// Filters the themes: dark ones first, then light (as listed), or best match first.
    fn rebuild(&mut self, cx: &mut Context<Self>) {
        let query = self.input.read(cx).text().trim().to_string();
        let mut scored: Vec<(i32, Row)> = self
            .themes
            .iter()
            .filter_map(|(name, dark)| fuzzy(name, &query).map(|(score, positions)| (score, Row { name: name.clone(), dark: *dark, positions })))
            .collect();
        if query.is_empty() {
            scored.sort_by_key(|(_, row)| !row.dark);
        } else {
            scored.sort_by_key(|(score, _)| -score);
        }
        self.rows = scored.into_iter().map(|(_, row)| row).collect();
        self.selected = 0;
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        if !query.is_empty() {
            self.update_preview(cx);
        }
        cx.notify();
    }

    fn update_preview(&mut self, cx: &mut Context<Self>) {
        if let Some(row) = self.rows.get(self.selected)
            && row.name != self.previewing
        {
            self.previewing = row.name.clone();
            cx.emit(ThemePickerEvent::Preview(row.name.clone()));
        }
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.rows.is_empty() {
            return;
        }
        self.selected = (self.selected as isize + delta).rem_euclid(self.rows.len() as isize) as usize;
        self.scroll.scroll_to_item(self.selected, ScrollStrategy::Nearest);
        self.update_preview(cx);
        cx.notify();
    }

    fn confirm(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(row) = self.rows.get(index) {
            cx.emit(ThemePickerEvent::Confirm { name: row.name.clone(), dark: row.dark });
        }
    }

    fn on_next(&mut self, _: &SelectNextResult, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(1, cx);
    }

    fn on_previous(&mut self, _: &SelectPreviousResult, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(-1, cx);
    }

    fn on_confirm(&mut self, _: &ConfirmResult, _: &mut Window, cx: &mut Context<Self>) {
        self.confirm(self.selected, cx);
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        cx.emit(ThemePickerEvent::Dismiss);
    }

    fn on_dismiss(&mut self, _: &DismissQuickOpen, _: &mut Window, cx: &mut Context<Self>) {
        self.dismiss(cx);
    }
}

impl Render for ThemePicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx).clone();
        let width = (f32::from(window.viewport_size().width) * 0.62).min(600.);
        let rows: Rc<Vec<Row>> = Rc::new(self.rows.clone());
        let selected = self.selected;
        let count = rows.len();
        let entity = cx.entity().downgrade();
        let row_theme = theme.clone();
        let list = uniform_list("theme-picker-rows", count, move |range, _, _| {
            let theme = &row_theme;
            let accent: Hsla = theme.match_highlight.into();
            let dim: Hsla = theme.description.into();
            range
                .map(|i| {
                    let row = &rows[i];
                    let pick = entity.clone();
                    div()
                        .id(("theme-picker-row", i))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .w_full()
                        .h(px(ROW_HEIGHT))
                        .px_2()
                        .rounded(px(ROW_RADIUS))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .cursor_pointer()
                        .when(i == selected, |d| d.bg(theme.selection_bg))
                        .when(i != selected, |d| d.hover(|s| s.bg(theme.list_hover_bg)))
                        .on_mouse_down(gpui::MouseButton::Left, move |_, _, cx| {
                            cx.stop_propagation();
                            pick.update(cx, |this, cx| this.confirm(i, cx)).ok();
                        })
                        .child(div().flex_none().child(highlighted(&row.name, &row.positions, accent)))
                        .child(div().flex_1())
                        .child(div().flex_none().text_size(px(12.)).text_color(dim).child(if row.dark { "dark" } else { "light" }))
                        .into_any_element()
                })
                .collect()
        })
        .track_scroll(&self.scroll)
        .h(px(count.clamp(1, VISIBLE_ROWS) as f32 * ROW_HEIGHT));

        div()
            .id("theme-picker")
            .key_context("QuickOpen")
            .on_action(cx.listener(Self::on_next))
            .on_action(cx.listener(Self::on_previous))
            .on_action(cx.listener(Self::on_confirm))
            .on_action(cx.listener(Self::on_dismiss))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.dismiss(cx)))
            .occlude()
            .flex()
            .flex_col()
            .gap(px(6.))
            .w(px(width))
            .p(px(6.))
            .rounded(px(POPOVER_RADIUS))
            .border_1()
            .border_color(theme.card_border)
            .bg(theme.card_bg)
            .shadow_lg()
            .text_size(px(13.))
            .text_color(theme.foreground)
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(26.))
                    .px_2()
                    .rounded(px(ROW_RADIUS))
                    .bg(theme.input_bg)
                    .border_1()
                    .border_color(theme.focus_border)
                    .cursor_text()
                    .child(self.input.clone()),
            )
            .when(count == 0, |d| d.child(div().h(px(ROW_HEIGHT)).px_2().flex().items_center().text_color(theme.description).child("No matching themes")))
            .when(count > 0, |d| d.child(list))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn filters_previews_and_picks(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(crate::settings::Settings::defaults());
            Theme::dark_2026().install(cx);
        });
        let themes = vec![("Paper".to_string(), false), ("Night Owl".to_string(), true), ("Scry Dark".to_string(), true), ("Scry Light".to_string(), false)];
        let window = cx.add_window(|_, cx| ThemePicker::new(themes, "Scry Dark".into(), cx));
        let view = window.root(cx).unwrap();
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let events = Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = events.clone();
        vcx.update(|_, cx| cx.subscribe(&view, move |_, event: &ThemePickerEvent, _| seen.borrow_mut().push(event.clone())).detach());

        let names = |vcx: &mut gpui::VisualTestContext| vcx.update(|_, cx| view.read(cx).row_names().iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(names(&mut vcx), ["Night Owl", "Scry Dark", "Paper", "Scry Light"], "dark first, as listed");
        assert_eq!(vcx.update(|_, cx| view.read(cx).selected), 1, "the theme in use is selected");
        // Moving previews; landing on the theme in use again previews it again.
        vcx.update(|_, cx| view.update(cx, |v, cx| v.move_selection(1, cx)));
        vcx.update(|_, cx| view.update(cx, |v, cx| v.move_selection(-1, cx)));
        // Filtering previews the best match.
        vcx.update(|_, cx| view.update(cx, |v, cx| v.set_query("ppr", cx)));
        assert_eq!(names(&mut vcx), ["Paper"]);
        vcx.update(|_, cx| view.update(cx, |v, cx| v.confirm(v.selected, cx)));
        vcx.update(|_, cx| view.update(cx, |v, cx| v.set_query("zzz", cx)));
        assert!(names(&mut vcx).is_empty());
        vcx.update(|_, cx| view.update(cx, |v, cx| v.dismiss(cx)));
        assert_eq!(
            *events.borrow(),
            [
                ThemePickerEvent::Preview("Paper".into()),
                ThemePickerEvent::Preview("Scry Dark".into()),
                ThemePickerEvent::Preview("Paper".into()),
                ThemePickerEvent::Confirm { name: "Paper".into(), dark: false },
                ThemePickerEvent::Dismiss,
            ]
        );
    }
}
