//! The hover card (spec: section 2, LSP), drawn like VS Code's: the server's markdown as code
//! blocks with syntax colors (the signature), dividers, and documentation with inline code and
//! links.

use std::ops::Range;

use gpui::{
    AnyElement, App, FontWeight, HighlightStyle, Hsla, InteractiveText, IntoElement, SharedString, StyledText, div,
    prelude::*, px,
};
use scry_core::lsp::lsp_types::{Hover, HoverContents, MarkedString};

use crate::settings::Fonts;
use crate::theme::Theme;

/// A piece of the hover's markdown.
#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Code { language: String, text: String },
    /// `---`: a divider line.
    Rule,
    Paragraph(Vec<Inline>),
    /// A list item (`- `, `* `, `1. `), with its marker.
    Item(String, Vec<Inline>),
    Heading(Vec<Inline>),
    /// "Go to A | B | C": links Scry follows itself (rust-analyzer's hover actions).
    Actions(Vec<String>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Inline {
    Text(String),
    Code(String),
    Bold(String),
    Italic(String),
    Link { text: String, url: String },
}

/// The hover's contents as markdown text.
pub fn markdown_of(hover: &Hover) -> String {
    fn marked(m: &MarkedString) -> String {
        match m {
            MarkedString::String(s) => s.clone(),
            MarkedString::LanguageString(l) => format!("```{}\n{}\n```", l.language, l.value),
        }
    }
    match &hover.contents {
        HoverContents::Markup(markup) => markup.value.clone(),
        HoverContents::Scalar(m) => marked(m),
        HoverContents::Array(items) => items.iter().map(marked).collect::<Vec<_>>().join("\n\n---\n\n"),
    }
}

/// Markdown, as language servers write it, into blocks.
pub fn parse(markdown: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut paragraph: Vec<String> = Vec::new();
    let mut lines = markdown.lines().peekable();
    let flush = |paragraph: &mut Vec<String>, blocks: &mut Vec<Block>| {
        if !paragraph.is_empty() {
            blocks.push(Block::Paragraph(inline(&paragraph.join(" "))));
            paragraph.clear();
        }
    };
    while let Some(line) = lines.next() {
        let trimmed = line.trim();
        if let Some(fence) = trimmed.strip_prefix("```") {
            flush(&mut paragraph, &mut blocks);
            let language = fence.trim().to_string();
            let mut code = Vec::new();
            for line in lines.by_ref() {
                if line.trim_start().starts_with("```") {
                    break;
                }
                code.push(line);
            }
            let text = code.join("\n");
            if !text.trim().is_empty() {
                blocks.push(Block::Code { language, text });
            }
        } else if trimmed.is_empty() {
            flush(&mut paragraph, &mut blocks);
        } else if matches!(trimmed, "---" | "***" | "___") {
            flush(&mut paragraph, &mut blocks);
            // No two dividers in a row, none first.
            if !matches!(blocks.last(), None | Some(Block::Rule)) {
                blocks.push(Block::Rule);
            }
        } else if let Some(heading) = trimmed.strip_prefix('#') {
            flush(&mut paragraph, &mut blocks);
            blocks.push(Block::Heading(inline(heading.trim_start_matches('#').trim())));
        } else if let Some((marker, rest)) = list_item(trimmed) {
            flush(&mut paragraph, &mut blocks);
            blocks.push(Block::Item(marker, inline(rest)));
        } else {
            paragraph.push(trimmed.to_string());
        }
    }
    flush(&mut paragraph, &mut blocks);
    while matches!(blocks.last(), Some(Block::Rule)) {
        blocks.pop();
    }
    blocks
}

fn list_item(line: &str) -> Option<(String, &str)> {
    if let Some(rest) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
        return Some(("•".into(), rest));
    }
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    (digits > 0).then(|| line[digits..].strip_prefix(". ").map(|rest| (format!("{}.", &line[..digits]), rest))).flatten()
}

/// Inline markdown: `code`, [text](url), **bold**, *italic*, and `\` escapes.
fn inline(text: &str) -> Vec<Inline> {
    let mut out = Vec::new();
    let mut plain = String::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    let rest = |from: usize| chars[from..].iter().collect::<String>();
    let flush = |plain: &mut String, out: &mut Vec<Inline>| {
        if !plain.is_empty() {
            out.push(Inline::Text(std::mem::take(plain)));
        }
    };
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && i + 1 < chars.len() {
            plain.push(chars[i + 1]);
            i += 2;
            continue;
        }
        if c == '`'
            && let Some(end) = chars[i + 1..].iter().position(|&c| c == '`')
        {
            flush(&mut plain, &mut out);
            out.push(Inline::Code(chars[i + 1..i + 1 + end].iter().collect()));
            i += end + 2;
            continue;
        }
        if c == '['
            && let Some(close) = chars[i + 1..].iter().position(|&c| c == ']')
            && chars.get(i + 2 + close) == Some(&'(')
            && let Some(paren) = chars[i + 3 + close..].iter().position(|&c| c == ')')
        {
            let label: String = chars[i + 1..i + 1 + close].iter().collect();
            let url: String = chars[i + 3 + close..i + 3 + close + paren].iter().collect();
            flush(&mut plain, &mut out);
            // Link text is often code (`Vec`): show it without the backticks.
            out.push(Inline::Link { text: label.trim_matches('`').to_string(), url });
            i += close + paren + 4;
            continue;
        }
        if rest(i).starts_with("**")
            && let Some(end) = rest(i + 2).find("**")
        {
            flush(&mut plain, &mut out);
            let bold: String = chars[i + 2..].iter().take(rest(i + 2)[..end].chars().count()).collect();
            let len = bold.chars().count();
            out.push(Inline::Bold(bold));
            i += len + 4;
            continue;
        }
        // `*italic*` (not `_`, which is everywhere in snake_case).
        if c == '*'
            && let Some(end) = chars[i + 1..].iter().position(|&c| c == '*')
            && end > 0
        {
            flush(&mut plain, &mut out);
            out.push(Inline::Italic(chars[i + 1..i + 1 + end].iter().collect()));
            i += end + 2;
            continue;
        }
        plain.push(c);
        i += 1;
    }
    flush(&mut plain, &mut out);
    out
}

/// A file name the highlighter recognizes for a code block's language.
fn path_for(language: &str) -> &'static str {
    match language {
        "rust" | "rs" => "x.rs",
        "go" => "x.go",
        "typescript" | "ts" => "x.ts",
        "tsx" | "typescriptreact" => "x.tsx",
        "javascript" | "js" | "jsx" | "javascriptreact" => "x.js",
        "python" | "py" => "x.py",
        "c" | "cpp" | "c++" | "objc" => "x.c",
        "json" => "x.json",
        "toml" => "x.toml",
        "yaml" | "yml" => "x.yaml",
        "bash" | "sh" | "shell" | "zsh" => "x.sh",
        "css" => "x.css",
        "html" => "x.html",
        _ => "x.txt",
    }
}

/// Inline runs as one styled text: code tinted, links in the link color, bold, italic. Returns
/// the text, its highlights and the links' ranges and URLs.
fn styled(inlines: &[Inline], theme: &Theme) -> (String, Vec<(Range<usize>, HighlightStyle)>, Vec<(Range<usize>, String)>) {
    let link: Hsla = if theme.is_dark { gpui::rgb(0x3794ff).into() } else { gpui::rgb(0x006ab1).into() };
    let mut text = String::new();
    let mut highlights = Vec::new();
    let mut links = Vec::new();
    for piece in inlines {
        let start = text.len();
        let style = match piece {
            Inline::Text(t) => {
                text.push_str(t);
                None
            }
            Inline::Code(t) => {
                text.push_str(t);
                Some(HighlightStyle { background_color: Some(Hsla::from(theme.list_hover_bg).opacity(0.9)), color: Some(theme.code_fg.into()), ..Default::default() })
            }
            Inline::Bold(t) => {
                text.push_str(t);
                Some(HighlightStyle { font_weight: Some(FontWeight::BOLD), ..Default::default() })
            }
            Inline::Italic(t) => {
                text.push_str(t);
                Some(HighlightStyle { font_style: Some(gpui::FontStyle::Italic), ..Default::default() })
            }
            Inline::Link { text: label, url } => {
                text.push_str(label);
                links.push((start..text.len(), url.clone()));
                Some(HighlightStyle { color: Some(link), ..Default::default() })
            }
        };
        if let Some(style) = style
            && text.len() > start
        {
            highlights.push((start..text.len(), style));
        }
    }
    (text, highlights, links)
}

/// The card. Links to web pages open in the browser.
pub fn render(blocks: &[Block], theme: &Theme, cx: &App, on_action: impl Fn(usize, &mut gpui::Window, &mut App) + 'static) -> AnyElement {
    let on_action = std::rc::Rc::new(on_action);
    let fonts = Fonts::get(cx).clone();
    let mut card = div()
        .id("hover-card")
        .occlude()
        .flex()
        .flex_col()
        .max_w(px(600.))
        .max_h(px(360.))
        .overflow_y_scroll()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.side_bar)
        .shadow_lg()
        .text_size(px(13.))
        .text_color(theme.foreground)
        .font_family(fonts.ui.clone());
    for (index, block) in blocks.iter().enumerate() {
        let element: AnyElement = match block {
            Block::Code { language, text } => {
                let lines = scry_core::highlight::highlight(path_for(language), text);
                let mut code = div().flex().flex_col().px_2().py_1().font_family(fonts.code.clone()).text_size(px(fonts.code_size)).text_color(theme.code_fg);
                for (row, line) in text.split('\n').enumerate() {
                    let highlights: Vec<(Range<usize>, HighlightStyle)> = lines
                        .as_ref()
                        .and_then(|l| l.get(row))
                        .map(|spans| {
                            spans
                                .iter()
                                .filter(|(r, _)| r.end <= line.len())
                                .map(|(r, token)| (r.clone(), HighlightStyle { color: Some(theme.token_color(*token).into()), ..Default::default() }))
                                .collect()
                        })
                        .unwrap_or_default();
                    code = code.child(div().whitespace_nowrap().child(StyledText::new(SharedString::from(line.to_string())).with_highlights(highlights)));
                }
                code.into_any_element()
            }
            Block::Rule => div().h(px(1.)).mx_1().bg(theme.border).into_any_element(),
            Block::Actions(titles) => {
                let link: Hsla = if theme.is_dark { gpui::rgb(0x3794ff).into() } else { gpui::rgb(0x006ab1).into() };
                let mut text = String::from("Go to ");
                let mut highlights = Vec::new();
                let mut ranges = Vec::new();
                for (i, title) in titles.iter().enumerate() {
                    if i > 0 {
                        let start = text.len();
                        text.push_str(" | ");
                        highlights.push((start..text.len(), HighlightStyle { color: Some(theme.description.into()), ..Default::default() }));
                    }
                    let start = text.len();
                    text.push_str(title);
                    highlights.push((start..text.len(), HighlightStyle { color: Some(link), ..Default::default() }));
                    ranges.push(start..text.len());
                }
                let on_action = on_action.clone();
                let body = InteractiveText::new(("hover-actions", index), StyledText::new(SharedString::from(text)).with_highlights(highlights))
                    .on_click(ranges, move |clicked, window, cx| on_action(clicked, window, cx));
                div().px_2().py_1().line_height(px(20.)).cursor_pointer().child(body).into_any_element()
            }
            Block::Paragraph(inlines) | Block::Item(_, inlines) | Block::Heading(inlines) => {
                let (text, highlights, links) = styled(inlines, theme);
                let urls: Vec<String> = links.iter().map(|(_, url)| url.clone()).collect();
                let ranges: Vec<Range<usize>> = links.iter().map(|(range, _)| range.clone()).collect();
                let body = InteractiveText::new(("hover-text", index), StyledText::new(SharedString::from(text)).with_highlights(highlights))
                    .on_click(ranges, move |clicked, _window, cx| {
                        if let Some(url) = urls.get(clicked).filter(|u| u.starts_with("http://") || u.starts_with("https://")) {
                            cx.open_url(url);
                        }
                    });
                let row = div().px_2().py_1().line_height(px(20.));
                match block {
                    Block::Item(marker, _) => row.flex().gap_1p5().child(div().flex_none().text_color(theme.description).child(marker.clone())).child(div().flex_1().child(body)).into_any_element(),
                    Block::Heading(_) => row.font_weight(FontWeight::SEMIBOLD).child(body).into_any_element(),
                    _ => row.child(body).into_any_element(),
                }
            }
        };
        card = card.child(element);
    }
    card.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rust_analyzer_style_markdown() {
        let markdown = "```rust\nscry_core::ipc::Listener\n```\n\n```rust\npub fn serve(self)\n```\n\n---\n\nAccepts requests, calling `on_paths`\nfor each one. See [`Vec`](https://doc.rust-lang.org/std/vec/struct.Vec.html).\n\n- first\n- **second**";
        assert_eq!(
            parse(markdown),
            vec![
                Block::Code { language: "rust".into(), text: "scry_core::ipc::Listener".into() },
                Block::Code { language: "rust".into(), text: "pub fn serve(self)".into() },
                Block::Rule,
                Block::Paragraph(vec![
                    Inline::Text("Accepts requests, calling ".into()),
                    Inline::Code("on_paths".into()),
                    Inline::Text(" for each one. See ".into()),
                    Inline::Link { text: "Vec".into(), url: "https://doc.rust-lang.org/std/vec/struct.Vec.html".into() },
                    Inline::Text(".".into()),
                ]),
                Block::Item("•".into(), vec![Inline::Text("first".into())]),
                Block::Item("•".into(), vec![Inline::Bold("second".into())]),
            ]
        );
    }

    #[test]
    fn edges() {
        assert_eq!(parse("---\n\ntext\n\n---\n"), vec![Block::Paragraph(vec![Inline::Text("text".into())])], "no leading or trailing dividers");
        assert_eq!(inline("snake_case_name and *it*"), vec![Inline::Text("snake_case_name and ".into()), Inline::Italic("it".into())]);
        assert_eq!(inline("a \\`b\\` c"), vec![Inline::Text("a `b` c".into())]);
        assert_eq!(list_item("12. step"), Some(("12.".into(), "step")));
        let hover: Hover = serde_json::from_value(serde_json::json!({ "contents": { "language": "go", "value": "func f()" } })).unwrap();
        assert_eq!(markdown_of(&hover), "```go\nfunc f()\n```");
    }
}
