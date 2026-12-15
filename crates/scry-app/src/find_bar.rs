//! The find / replace widget over a file tab (spec 9.9), VS Code's: the query with match case,
//! whole word and regex toggles, the count, previous / next / close, and a replace row. It holds
//! the fields; the file editor finds the matches and moves through them.

use gpui::{
    AnyElement, Context, Entity, EventEmitter, FocusHandle, IntoElement, Render, SharedString, Window,
    div, prelude::*, px,
};
use scry_core::search::Query;

use crate::actions::*;
use crate::icons::{self, icon};
use crate::text_input::{self, TextInput};
use crate::theme::Theme;

/// What the editor acts on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FindBarEvent {
    /// The query or an option changed: find again.
    Changed,
    Next,
    Previous,
    SelectAll,
    ReplaceOne,
    ReplaceAll,
    Close,
}

/// The count shown beside the fields.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum FindStatus {
    #[default]
    Empty,
    /// `current` (0-based) of `total`; `capped` when there were more.
    Matches { current: Option<usize>, total: usize, capped: bool },
    Error(String),
}

impl FindStatus {
    pub fn label(&self) -> String {
        match self {
            FindStatus::Empty => String::new(),
            FindStatus::Matches { total: 0, .. } => "No results".into(),
            FindStatus::Matches { current, total, capped } => {
                let more = if *capped { "+" } else { "" };
                match current {
                    Some(i) => format!("{} of {total}{more}", i + 1),
                    None => format!("? of {total}{more}"),
                }
            }
            FindStatus::Error(e) => e.clone(),
        }
    }
}

pub struct FindBar {
    query_input: Entity<TextInput>,
    replace_input: Entity<TextInput>,
    case: bool,
    word: bool,
    regex: bool,
    replace_shown: bool,
    status: FindStatus,
    focus: FocusHandle,
}

impl EventEmitter<FindBarEvent> for FindBar {}

impl FindBar {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let query_input = cx.new(|cx| TextInput::new("Find", cx));
        cx.subscribe(&query_input, |_, _, _: &text_input::Changed, cx| cx.emit(FindBarEvent::Changed)).detach();
        let replace_input = cx.new(|cx| TextInput::new("Replace", cx));
        cx.subscribe(&replace_input, |_, _, _: &text_input::Changed, cx| cx.notify()).detach();
        Self { query_input, replace_input, case: false, word: false, regex: false, replace_shown: false, status: FindStatus::Empty, focus: cx.focus_handle() }
    }

    /// The query with the toggles.
    pub fn query(&self, cx: &gpui::App) -> Query {
        Query { text: self.query_input.read(cx).text().to_string(), case: self.case, word: self.word, regex: self.regex }
    }

    pub fn replacement(&self, cx: &gpui::App) -> String {
        self.replace_input.read(cx).text().to_string()
    }

    pub fn set_status(&mut self, status: FindStatus, cx: &mut Context<Self>) {
        if status != self.status {
            self.status = status;
            cx.notify();
        }
    }

    pub fn status(&self) -> &FindStatus {
        &self.status
    }

    /// Opens (or refocuses) the widget: `seed` replaces the query when given, the query's text is
    /// selected, and ⌥⌘F shows the replace row.
    pub fn open(&mut self, seed: Option<String>, replace: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(seed) = seed {
            self.query_input.update(cx, |input, cx| input.set_text(seed, cx));
        }
        if replace {
            self.replace_shown = true;
        }
        let input = if replace { &self.replace_input } else { &self.query_input };
        input.update(cx, |input, cx| {
            input.select_all_text(cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    fn toggle(&mut self, which: fn(&mut Self) -> &mut bool, cx: &mut Context<Self>) {
        let flag = which(self);
        *flag = !*flag;
        cx.emit(FindBarEvent::Changed);
        cx.notify();
    }

    fn on_next(&mut self, _: &FindNext, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(FindBarEvent::Next);
    }
    fn on_previous(&mut self, _: &FindPrevious, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(FindBarEvent::Previous);
    }
    fn on_select_all(&mut self, _: &SelectAllMatches, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(FindBarEvent::SelectAll);
    }
    fn on_replace(&mut self, _: &ReplaceMatch, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(FindBarEvent::ReplaceOne);
    }
    fn on_replace_all(&mut self, _: &ReplaceAllMatches, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(FindBarEvent::ReplaceAll);
    }
    fn on_close(&mut self, _: &CloseFind, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(FindBarEvent::Close);
    }
    fn on_toggle_case(&mut self, _: &ToggleMatchCase, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle(|s| &mut s.case, cx);
    }
    fn on_toggle_word(&mut self, _: &ToggleWholeWord, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle(|s| &mut s.word, cx);
    }
    fn on_toggle_regex(&mut self, _: &ToggleRegex, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle(|s| &mut s.regex, cx);
    }
    /// Tab / ⇧Tab: between the two fields.
    fn on_switch_field(&mut self, _: &SwitchFindField, window: &mut Window, cx: &mut Context<Self>) {
        if self.replace_shown && self.query_input.read(cx).is_focused(window) {
            self.replace_input.update(cx, |input, cx| input.focus(window, cx));
        } else {
            self.query_input.update(cx, |input, cx| input.focus(window, cx));
        }
    }
}

/// A small square icon button: the toggles (active with a background and the focus colour's
/// frame, like VS Code's) and the arrows.
pub fn toggle_button(id: impl Into<gpui::ElementId>, name: &'static str, active: bool, tooltip: &'static str, theme: &Theme) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(20.))
        .rounded_sm()
        .cursor_pointer()
        .border_1()
        .border_color(if active { theme.focus_border } else { gpui::transparent_black().into() })
        .when(active, |d| d.bg(theme.list_active_bg))
        .hover(|s| s.bg(theme.button_hover_bg))
        .child(icon(name, 14.).text_color(if active { theme.foreground } else { theme.description }))
        .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(tooltip).build(window, cx))
}

/// A text field in a box, as the Source Control filter draws one.
pub fn field_box(id: &'static str, context: &'static str, input: Entity<TextInput>, focused: bool, theme: &Theme) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .key_context(context)
        .flex()
        .items_center()
        .gap_1()
        .flex_1()
        .min_w_0()
        .h(px(24.))
        .pl_1p5()
        .pr_0p5()
        .rounded_sm()
        .bg(theme.input_bg)
        .border_1()
        .border_color(if focused { theme.focus_border } else { theme.input_border })
        .cursor_text()
        .child(div().flex_1().min_w_0().child(input))
}

impl Render for FindBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx).clone();
        let query_focused = self.query_input.read(cx).is_focused(window);
        let replace_focused = self.replace_input.read(cx).is_focused(window);
        let label: SharedString = self.status.label().into();
        let error = matches!(self.status, FindStatus::Error(_));
        let no_results = matches!(self.status, FindStatus::Matches { total: 0, .. });
        let (case, word, regex, replace_shown) = (self.case, self.word, self.regex, self.replace_shown);
        let query_box = field_box("find-query", "FindQuery", self.query_input.clone(), query_focused, &theme)
            .when(no_results || error, |d| d.border_color(theme.diagnostic_error))
            .on_click(cx.listener(|this, _, window, cx| this.query_input.update(cx, |i, cx| i.focus(window, cx))))
            .child(toggle_button("find-case", icons::CASE_SENSITIVE, case, "Match Case (⌥⌘C)", &theme).on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.toggle(|s| &mut s.case, cx);
            })))
            .child(toggle_button("find-word", icons::WHOLE_WORD, word, "Match Whole Word (⌥⌘W)", &theme).on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.toggle(|s| &mut s.word, cx);
            })))
            .child(toggle_button("find-regex", icons::REGEX, regex, "Use Regular Expression (⌥⌘R)", &theme).on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.toggle(|s| &mut s.regex, cx);
            })));
        let arrow = |id: &'static str, name: &'static str, tooltip: &'static str, event: FindBarEvent, cx: &mut Context<Self>| -> AnyElement {
            toggle_button(id, name, false, tooltip, &theme).on_click(cx.listener(move |_, _, _, cx| cx.emit(event))).into_any_element()
        };
        let first_row = div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                toggle_button("find-toggle-replace", if replace_shown { icons::CHEVRON_DOWN } else { icons::CHEVRON_RIGHT }, false, "Toggle Replace (⌥⌘F)", &theme)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.replace_shown = !this.replace_shown;
                        cx.notify();
                    })),
            )
            .child(query_box)
            .child(
                div()
                    .flex_none()
                    .min_w(px(68.))
                    .max_w(px(160.))
                    .truncate()
                    .text_size(px(11.))
                    .text_color(if error || no_results { theme.diagnostic_error } else { theme.description })
                    .child(label),
            )
            .child(arrow("find-previous", icons::ARROW_UP, "Previous Match (⇧Enter)", FindBarEvent::Previous, cx))
            .child(arrow("find-next", icons::ARROW_DOWN, "Next Match (Enter)", FindBarEvent::Next, cx))
            .child(arrow("find-close", icons::CLOSE, "Close (Escape)", FindBarEvent::Close, cx));
        let replace_row = replace_shown.then(|| {
            div()
                .flex()
                .items_center()
                .gap_1()
                // Under the query field, past the chevron.
                .pl(px(24.))
                .child(
                    field_box("find-replace", "FindReplaceField", self.replace_input.clone(), replace_focused, &theme)
                        .on_click(cx.listener(|this, _, window, cx| this.replace_input.update(cx, |i, cx| i.focus(window, cx)))),
                )
                .child(arrow("find-replace-one", icons::REPLACE, "Replace (Enter)", FindBarEvent::ReplaceOne, cx))
                .child(arrow("find-replace-all", icons::REPLACE_ALL, "Replace All (⌘Enter)", FindBarEvent::ReplaceAll, cx))
                // Lines up with the first row's count and arrows.
                .child(div().flex_none().w(px(68. + 4. * 3. + 20.)))
        });
        div()
            .id("find-bar")
            .key_context("FindBar")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::on_next))
            .on_action(cx.listener(Self::on_previous))
            .on_action(cx.listener(Self::on_select_all))
            .on_action(cx.listener(Self::on_replace))
            .on_action(cx.listener(Self::on_replace_all))
            .on_action(cx.listener(Self::on_close))
            .on_action(cx.listener(Self::on_toggle_case))
            .on_action(cx.listener(Self::on_toggle_word))
            .on_action(cx.listener(Self::on_toggle_regex))
            .on_action(cx.listener(Self::on_switch_field))
            // Clicks stay in the widget (not the editor under it).
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex()
            .flex_col()
            .gap_1()
            .w(px(440.))
            .p_1()
            .rounded_md()
            .bg(theme.side_bar)
            .border_1()
            .border_color(theme.card_border)
            .shadow_md()
            .text_size(px(12.))
            .text_color(theme.foreground)
            .child(first_row)
            .children(replace_row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_count_reads_like_vs_code() {
        assert_eq!(FindStatus::Empty.label(), "");
        assert_eq!(FindStatus::Matches { current: Some(2), total: 12, capped: false }.label(), "3 of 12");
        assert_eq!(FindStatus::Matches { current: None, total: 5, capped: false }.label(), "? of 5");
        assert_eq!(FindStatus::Matches { current: Some(0), total: 10_000, capped: true }.label(), "1 of 10000+");
        assert_eq!(FindStatus::Matches { current: None, total: 0, capped: false }.label(), "No results");
    }
}
