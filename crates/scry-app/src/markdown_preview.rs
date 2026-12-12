//! The Markdown preview's content (spec 9.6): the document's top-level
//! blocks in a list, each rendered by GPUI Kit's Markdown view and knowing its source lines, so
//! the preview can follow the editor's scrolling like VS Code's.

use gpui::{AnyElement, ListAlignment, ListOffset, ListState, SharedString, div, list, prelude::*, px};
use gpui_kit::component::text::{TextView, TextViewStyle};
use scry_core::markdown::{self, Block};

use crate::theme::Theme;

pub struct MarkdownPreview {
    /// The text the blocks were made from.
    source: String,
    blocks: Vec<Block>,
    /// Each block's Markdown, with the document's link definitions appended.
    chunks: Vec<SharedString>,
    pub list: ListState,
    /// The editor line the list was last scrolled to.
    synced: Option<f32>,
}

impl MarkdownPreview {
    pub fn new() -> Self {
        Self { source: String::new(), blocks: Vec::new(), chunks: Vec::new(), list: ListState::new(0, ListAlignment::Top, px(1000.)).measure_all(), synced: None }
    }

    /// The buffer changed: split it again (only when it did change). Returns whether it did.
    pub fn update(&mut self, text: &str) -> bool {
        if text == self.source && !self.blocks.is_empty() {
            return false;
        }
        let (blocks, definitions) = markdown::blocks(text);
        self.chunks = blocks
            .iter()
            .map(|block| {
                let source = text[block.bytes.clone()].trim_end();
                SharedString::from(if definitions.is_empty() { source.to_string() } else { format!("{source}\n\n{definitions}") })
            })
            .collect();
        if self.list.item_count() != blocks.len() {
            self.list.reset(blocks.len());
        } else {
            self.list.remeasure();
        }
        self.blocks = blocks;
        self.source = text.to_string();
        self.synced = None;
        true
    }

    /// Scrolls so the block holding editor line `line` (fractional) is at the top, offset by how
    /// far into the block that line is. Returns whether it moved.
    pub fn sync(&mut self, line: f32) -> bool {
        if self.synced.is_some_and(|synced| (synced - line).abs() < 0.01) {
            return false;
        }
        let Some((ix, fraction)) = markdown::position(&self.blocks, line) else { return false };
        // Heights are known once measured (every item is: `measure_all`); before that, its top.
        let height = self.list.bounds_for_item(ix).map_or(px(0.), |b| b.size.height);
        self.list.scroll_to(ListOffset { item_ix: ix, offset_in_item: height * fraction });
        self.synced = (height > px(0.)).then_some(line);
        true
    }

    /// The editor line (fractional) at the preview's top, for scrolling the editor with it.
    pub fn top_line(&self) -> Option<f32> {
        let top = self.list.logical_scroll_top();
        let height = self.list.bounds_for_item(top.item_ix).map_or(px(0.), |b| b.size.height);
        let fraction = if height > px(0.) { top.offset_in_item / height } else { 0.0 };
        markdown::line_at(&self.blocks, top.item_ix, fraction)
    }

    /// The preview is at the editor's `line` already (it led there).
    pub fn set_synced(&mut self, line: f32) {
        self.synced = Some(line);
    }

    #[cfg(test)]
    pub fn block_count(&self) -> usize {
        self.blocks.len()
    }

    pub fn render(&self, style: TextViewStyle, theme: &Theme, cx: &gpui::App) -> AnyElement {
        let fonts = crate::settings::Fonts::get(cx).clone();
        let chunks = self.chunks.clone();
        let count = chunks.len();
        div()
            .id("markdown-preview")
            .relative()
            .size_full()
            .min_w_0()
            .bg(theme.editor)
            .font_family(fonts.ui.clone())
            .text_size(px(14.))
            .text_color(theme.foreground)
            .child(
                list(self.list.clone(), move |ix, _window, _cx| {
                    let chunk = chunks[ix].clone();
                    // Separate views don't space themselves: the paragraph gap below each block,
                    // more above headings (VS Code's preview), padding at the ends.
                    let heading = chunk.starts_with('#');
                    div()
                        .px(px(26.))
                        .pb(px(10.5))
                        .when(ix == 0, |d| d.pt(px(16.)))
                        .when(heading && ix > 0, |d| d.pt(px(12.)))
                        .when(ix + 1 == count, |d| d.pb(px(40.)))
                        .child(TextView::markdown(("md-block", ix), chunk).style(style.clone()))
                        .into_any_element()
                })
                .size_full(),
            )
            // GPUI Kit's scrollbar on the list (dragging it scrolls the editor too).
            .child(gpui_kit::base::Scrollbar::vertical(&self.list))
            .into_any_element()
    }
}

/// How markdown is drawn: the preview's look (spec 9.6), shared by the agent panel (14.2).
pub fn markdown_style(cx: &gpui::App) -> gpui_kit::component::text::TextViewStyle {
    let kit = gpui_kit::component::Theme::global(cx);
    gpui_kit::component::text::TextViewStyle {
        heading_base_font_size: px(14.),
        heading_font_size: Some(std::sync::Arc::new(|level, base| {
            base * match level {
                1 => 2.0,
                2 => 1.5,
                3 => 1.25,
                4 => 1.0,
                5 => 0.875,
                _ => 0.85,
            }
        })),
        highlight_theme: kit.highlight_theme.clone(),
        is_dark: cx.global::<crate::theme::Theme>().is_dark,
        ..Default::default()
    }
}
