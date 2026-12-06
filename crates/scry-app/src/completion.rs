//! The completion list (spec: section 2, LSP), drawn like VS Code's suggest widget: a kind icon in
//! its symbol color, the label in the code font with the typed letters in the accent color, the
//! signature dimmed after it, and the module / type right-aligned. Matching and ordering live
//! here too.

use gpui::{
    AnyElement, App, FontWeight, HighlightStyle, Hsla, IntoElement, ScrollStrategy, SharedString, StyledText,
    UniformListScrollHandle, div, prelude::*, px, uniform_list,
};
use scry_core::lsp::lsp_types::{CompletionItem, CompletionItemKind};

use crate::icons::{self, icon};
use crate::settings::Fonts;
use crate::theme::Theme;

/// Rows shown before the list scrolls.
const VISIBLE_ROWS: usize = 12;

/// How well `candidate` matches `query`, lower is better, and the byte positions of the matched
/// characters: exact-case prefix, any-case prefix, then fuzzy matches (letters in order),
/// favouring ones that hit word starts. `None`: no match.
pub fn matches(candidate: &str, query: &str) -> Option<(u32, Vec<usize>)> {
    if query.is_empty() {
        return Some((0, Vec::new()));
    }
    let prefix = |candidate: &str| candidate.char_indices().take(query.chars().count()).map(|(i, _)| i).collect::<Vec<_>>();
    if candidate.starts_with(query) {
        return Some((0, prefix(candidate)));
    }
    if candidate.to_lowercase().starts_with(&query.to_lowercase()) {
        return Some((1, prefix(candidate)));
    }
    let chars: Vec<(usize, char)> = candidate.char_indices().collect();
    let mut at = 0;
    let mut positions = Vec::new();
    let mut not_word_starts = 0u32;
    for q in query.to_lowercase().chars() {
        let found = (at..chars.len()).find(|&i| chars[i].1.to_lowercase().next() == Some(q))?;
        let (_, c) = chars[found];
        let word_start = found == 0 || chars[found - 1].1 == '_' || (c.is_uppercase() && !chars[found - 1].1.is_uppercase());
        if !word_start {
            not_word_starts += 1;
        }
        positions.push(chars[found].0);
        at = found + 1;
    }
    Some((10 + not_word_starts * 4 + positions.first().copied().unwrap_or(0) as u32, positions))
}

pub fn score(candidate: &str, query: &str) -> Option<u32> {
    matches(candidate, query).map(|(score, _)| score)
}

fn key(item: &CompletionItem) -> &str {
    item.filter_text.as_deref().unwrap_or(&item.label)
}

/// Filters and orders items for what's typed: match quality, then the server's own ranking
/// (`sortText`), then shorter labels.
pub fn rank(items: Vec<CompletionItem>, query: &str) -> Vec<CompletionItem> {
    let mut scored: Vec<(u32, String, usize, CompletionItem)> = items
        .into_iter()
        .filter_map(|item| {
            let score = score(key(&item), query)?;
            let sort = item.sort_text.clone().unwrap_or_else(|| item.label.clone());
            Some((score, sort, item.label.len(), item))
        })
        .collect();
    scored.sort_by(|a, b| (a.0, &a.1, a.2).cmp(&(b.0, &b.1, b.2)));
    scored.into_iter().take(200).map(|(_, _, _, item)| item).collect()
}

/// An open completion list.
pub struct CompletionMenu {
    /// Everything the server returned for this word (refiltered as typing goes on).
    pub items: Vec<CompletionItem>,
    /// What's shown, best first.
    pub shown: Vec<CompletionItem>,
    pub selected: usize,
    /// Byte offset where the word being completed starts.
    pub start: usize,
    pub query: String,
    pub scroll: UniformListScrollHandle,
}

impl CompletionMenu {
    pub fn new(start: usize, query: String) -> Self {
        Self { items: Vec::new(), shown: Vec::new(), selected: 0, start, query, scroll: UniformListScrollHandle::new() }
    }

    /// New items from the server, or a new query: refilter, keeping the selected item if it's
    /// still there.
    pub fn update(&mut self, items: Option<Vec<CompletionItem>>, query: &str) {
        let previous = self.shown.get(self.selected).map(|i| i.label.clone());
        if let Some(items) = items {
            self.items = items;
        }
        self.query = query.to_string();
        self.shown = rank(self.items.clone(), query);
        self.selected = previous.and_then(|label| self.shown.iter().position(|i| i.label == label)).unwrap_or(0);
        self.scroll.scroll_to_item(self.selected, ScrollStrategy::Top);
    }

    pub fn move_selection(&mut self, delta: isize) {
        if self.shown.is_empty() {
            return;
        }
        let len = self.shown.len() as isize;
        self.selected = (self.selected as isize + delta).rem_euclid(len) as usize;
        self.scroll.scroll_to_item(self.selected, ScrollStrategy::Nearest);
    }

    pub fn page(&mut self, down: bool) {
        let step = VISIBLE_ROWS.saturating_sub(1) as isize;
        let target = (self.selected as isize + if down { step } else { -step }).clamp(0, self.shown.len() as isize - 1);
        self.selected = target.max(0) as usize;
        self.scroll.scroll_to_item(self.selected, ScrollStrategy::Nearest);
    }

    #[cfg(test)]
    pub fn selected_item(&self) -> Option<&CompletionItem> {
        self.shown.get(self.selected)
    }

    pub fn is_empty(&self) -> bool {
        self.shown.is_empty()
    }

    /// The list's height for `row_height` rows.
    pub fn height(&self, row_height: f32) -> f32 {
        self.shown.len().min(VISIBLE_ROWS) as f32 * row_height + 2.0 + 2.0 * INSET
    }
}

/// Padding between the list's rounded border and its rows, so square rows don't poke out of the
/// rounded corners (GPUI clips children to a rectangle).
const INSET: f32 = 3.0;
/// VS Code's default suggest widget width.
const WIDTH: f32 = 430.;

/// The dimmed text on the right: the module / description, else the detail (type).
fn right_text(item: &CompletionItem) -> Option<String> {
    item.label_details.as_ref().and_then(|d| d.description.clone()).or_else(|| item.detail.clone())
}

impl CompletionMenu {
}

/// The details panel's markdown for an item (VS Code's second popup): its signature / type as a
/// code block in the file's language, then its documentation. `None`: nothing to show.
pub fn details_markdown(item: &CompletionItem, language: &str) -> Option<String> {
    use scry_core::lsp::lsp_types::Documentation;
    let mut parts = Vec::new();
    if let Some(detail) = item.detail.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
        parts.push(format!("```{language}\n{detail}\n```"));
    }
    match &item.documentation {
        Some(Documentation::String(text)) if !text.trim().is_empty() => parts.push(text.clone()),
        Some(Documentation::MarkupContent(markup)) if !markup.value.trim().is_empty() => parts.push(markup.value.clone()),
        _ => {}
    }
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}

/// VS Code's icon and symbol color for an item kind.
fn kind_icon(kind: Option<CompletionItemKind>, theme: &Theme) -> (&'static str, Hsla) {
    let (purple, blue, orange) = if theme.is_dark {
        (gpui::rgb(0xb180d7), gpui::rgb(0x75beff), gpui::rgb(0xee9d28))
    } else {
        (gpui::rgb(0x652d90), gpui::rgb(0x007acc), gpui::rgb(0xd67e00))
    };
    let plain = theme.foreground;
    let (glyph, color) = match kind {
        Some(CompletionItemKind::METHOD) => (icons::SYMBOL_METHOD, purple),
        Some(CompletionItemKind::FUNCTION) | Some(CompletionItemKind::CONSTRUCTOR) => (icons::SYMBOL_METHOD, purple),
        Some(CompletionItemKind::FIELD) => (icons::SYMBOL_FIELD, blue),
        Some(CompletionItemKind::VARIABLE) => (icons::SYMBOL_VARIABLE, blue),
        Some(CompletionItemKind::CLASS) => (icons::SYMBOL_CLASS, orange),
        Some(CompletionItemKind::STRUCT) => (icons::SYMBOL_STRUCTURE, plain),
        Some(CompletionItemKind::INTERFACE) => (icons::SYMBOL_INTERFACE, blue),
        Some(CompletionItemKind::MODULE) => (icons::SYMBOL_NAMESPACE, plain),
        Some(CompletionItemKind::PROPERTY) => (icons::SYMBOL_PROPERTY, plain),
        Some(CompletionItemKind::ENUM) => (icons::SYMBOL_ENUM, orange),
        Some(CompletionItemKind::ENUM_MEMBER) => (icons::SYMBOL_ENUM_MEMBER, blue),
        Some(CompletionItemKind::KEYWORD) => (icons::SYMBOL_KEYWORD, plain),
        Some(CompletionItemKind::SNIPPET) => (icons::SYMBOL_SNIPPET, plain),
        Some(CompletionItemKind::CONSTANT) => (icons::SYMBOL_CONSTANT, plain),
        Some(CompletionItemKind::EVENT) => (icons::SYMBOL_EVENT, orange),
        Some(CompletionItemKind::OPERATOR) => (icons::SYMBOL_OPERATOR, plain),
        Some(CompletionItemKind::TYPE_PARAMETER) => (icons::SYMBOL_PARAMETER, plain),
        Some(CompletionItemKind::FILE) | Some(CompletionItemKind::FOLDER) => (icons::SYMBOL_FILE, plain),
        Some(CompletionItemKind::COLOR) => (icons::SYMBOL_COLOR, plain),
        Some(CompletionItemKind::TEXT) | Some(CompletionItemKind::VALUE) | Some(CompletionItemKind::UNIT) => (icons::SYMBOL_STRING, plain),
        _ => (icons::SYMBOL_MISC, plain),
    };
    (glyph, color.into())
}

/// The list. `on_pick` is called with a row's index when it's clicked.
pub fn render(menu: &CompletionMenu, theme: &Theme, cx: &App, on_pick: impl Fn(usize, &mut gpui::Window, &mut App) + 'static) -> AnyElement {
    let fonts = Fonts::get(cx).clone();
    let row_height = (fonts.code_size * 1.65).round();
    let rows: Vec<(CompletionItem, bool)> = menu.shown.iter().enumerate().map(|(i, item)| (item.clone(), i == menu.selected)).collect();
    let query = menu.query.clone();
    let row_theme = theme.clone();
    let accent: Hsla = theme.focus_border.into();
    let dim: Hsla = theme.description.into();
    let on_pick = std::rc::Rc::new(on_pick);
    let list = uniform_list("completion-rows", rows.len(), move |range, _window, _cx| {
        let theme = &row_theme;
        range
            .map(|i| {
                let (item, selected) = &rows[i];
                let (glyph, color) = kind_icon(item.kind, theme);
                // Typed letters in the accent color, bold.
                let highlights: Vec<(std::ops::Range<usize>, HighlightStyle)> = matches(&item.label, &query)
                    .map(|(_, positions)| positions)
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|p| item.label[p..].chars().next().map(|c| p..p + c.len_utf8()))
                    .map(|r| (r, HighlightStyle { color: Some(accent), font_weight: Some(FontWeight::BOLD), ..Default::default() }))
                    .collect();
                let after_label = item.label_details.as_ref().and_then(|d| d.detail.clone());
                let right = right_text(item);
                let pick = on_pick.clone();
                div()
                    .id(("completion-row", i))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .w_full()
                    .h(px(row_height))
                    .px_1p5()
                    .rounded_sm()
                    .cursor_pointer()
                    .when(*selected, |d| d.bg(theme.list_active_bg).border_1().border_color(theme.list_focus_outline))
                    .when(!*selected, |d| d.border_1().border_color(gpui::transparent_black()).hover(|s| s.bg(theme.list_hover_bg)))
                    .child(icon(glyph, 16.).text_color(color).flex_none())
                    .child(
                        div()
                            .flex()
                            .flex_shrink_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_color(theme.foreground)
                            .when(item.deprecated == Some(true), |d| d.line_through())
                            .child(StyledText::new(SharedString::from(item.label.clone())).with_highlights(highlights))
                            .when_some(after_label, |d, detail| d.child(div().text_color(dim).child(detail))),
                    )
                    .child(div().flex_1().min_w(px(8.)))
                    // The description stays; a long label is cut off first (like VS Code).
                    .when_some(right, |d, right| {
                        d.child(div().flex_none().max_w(px(WIDTH * 0.45)).truncate().text_color(dim).text_size(px(fonts.code_size - 1.)).child(right))
                    })
                    .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        pick(i, window, cx);
                    })
                    .into_any_element()
            })
            .collect()
    })
    .track_scroll(&menu.scroll)
    .h(px(menu.height(row_height) - 2.0 - 2.0 * INSET));
    div()
        .id("completion-menu")
        .occlude()
        .w(px(WIDTH))
        .h(px(menu.height(row_height)))
        .p(px(INSET))
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.side_bar)
        .shadow_lg()
        .overflow_hidden()
        .font_family(fonts.code.clone())
        .text_size(px(fonts.code_size))
        .child(list)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn match_positions_for_highlighting() {
        assert_eq!(matches("Some", "So"), Some((0, vec![0, 1])));
        assert_eq!(matches("Some", "so"), Some((1, vec![0, 1])));
        let (score, positions) = matches("SelectNextSome", "sns").unwrap();
        assert_eq!(positions, vec![0, 6, 10], "word starts");
        assert!(score < matches("isnts", "sns").unwrap().0, "word starts beat letters mid-word");
        assert_eq!(matches("image_cache", "id"), None);
    }

    #[test]
    fn details_panel_contents() {
        let item: CompletionItem = serde_json::from_value(serde_json::json!({
            "label": "push", "detail": "pub fn push(&mut self, value: T)",
            "documentation": { "kind": "markdown", "value": "Appends an element." }
        }))
        .unwrap();
        assert_eq!(details_markdown(&item, "rust").as_deref(), Some("```rust\npub fn push(&mut self, value: T)\n```\n\nAppends an element."));
        let bare = CompletionItem { label: "x".into(), detail: Some(" ".into()), ..Default::default() };
        assert_eq!(details_markdown(&bare, "rust"), None);
    }

    #[test]
    fn the_menu_refilters_and_keeps_the_selection() {
        let item = |label: &str| CompletionItem { label: label.into(), ..Default::default() };
        let mut menu = CompletionMenu::new(0, String::new());
        menu.update(Some(vec![item("toast"), item("toASCII"), item("Toaster")]), "to");
        assert_eq!(menu.shown.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), ["toASCII", "toast", "Toaster"]);
        menu.move_selection(1);
        assert_eq!(menu.selected_item().unwrap().label, "toast");
        menu.update(None, "toa");
        assert_eq!(menu.selected_item().unwrap().label, "toast", "still selected after typing on");
        // Now: toast, Toaster, toASCII; up from the first wraps to the last.
        menu.move_selection(-1);
        assert_eq!(menu.selected_item().unwrap().label, "toASCII", "wraps around");
    }
}
