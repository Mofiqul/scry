//! Markdown highlighting for file tabs (spec: section 2, syntax highlighting).
//!
//! GPUI Kit's own highlighter gives each injection layer a fixed ~20 ms budget, even when it
//! reparses in the background. Markdown's inline grammar (code spans, links, emphasis) is one
//! combined layer over the whole document, so on long files (e.g. a 30 KB spec) that layer never
//! finishes and all inline styling disappears. This adapter uses the kit's highlighter with the
//! same quick synchronous attempt, and when that doesn't finish, reparses everything off the UI
//! thread with no budget and swaps the result in. Folding: heading sections and fenced code
//! blocks, like VS Code.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use gpui::{HighlightStyle, SharedString, Task, Window};
use gpui_kit::base::input::{EditorState, FoldRange, HighlightStyleResolver, InputEdit, InputHighlighter, InputHighlighterFactory, Rope};
use gpui_kit::component::highlighter::SyntaxHighlighter;

/// The synchronous attempt per edit (the kit's own value).
const SYNC_BUDGET: Duration = Duration::from_millis(2);
/// The background reparse waits for typing to pause.
const DEBOUNCE: Duration = Duration::from_millis(150);

/// Installs the Markdown adapter on an editor (only Markdown tabs get it; other languages keep
/// the kit's default).
pub fn factory() -> InputHighlighterFactory {
    Rc::new(|language| (language == "markdown").then(|| Box::new(MarkdownHighlighter::new()) as Box<dyn InputHighlighter>))
}

struct MarkdownHighlighter {
    inner: Rc<RefCell<SyntaxHighlighter>>,
    task: Rc<RefCell<Option<Task<()>>>>,
}

impl MarkdownHighlighter {
    fn new() -> Self {
        Self { inner: Rc::new(RefCell::new(SyntaxHighlighter::new("markdown"))), task: Rc::default() }
    }

    fn finish(&mut self, completed: bool, text: &Rope, folding: bool, window: &mut Window, cx: &mut gpui::Context<EditorState>) {
        if completed {
            self.task.borrow_mut().take();
            return;
        }
        let inner = self.inner.clone();
        let text = text.clone();
        let task = cx.spawn_in(window, async move |entity, cx| {
            cx.background_executor().timer(DEBOUNCE).await;
            let parsed = text.clone();
            let fresh = cx
                .background_executor()
                .spawn(async move {
                    let mut highlighter = SyntaxHighlighter::new("markdown");
                    highlighter.update(None, &parsed, None);
                    let folds = if folding { fold_ranges(&highlighter, &parsed) } else { Vec::new() };
                    (highlighter, folds)
                })
                .await;
            let (highlighter, folds) = fresh;
            // Dropped (by a newer edit's task) before this finishes, the result never lands.
            *inner.borrow_mut() = highlighter;
            let _ = entity.update(cx, |state, cx| state.apply_highlighter_fold_candidates(folds, cx));
        });
        self.task.borrow_mut().replace(task);
    }
}

fn to_tree_sitter(edit: InputEdit) -> tree_sitter::InputEdit {
    tree_sitter::InputEdit {
        start_byte: edit.start_byte,
        old_end_byte: edit.old_end_byte,
        new_end_byte: edit.new_end_byte,
        start_position: tree_sitter::Point::new(edit.start_position.row, edit.start_position.column),
        old_end_position: tree_sitter::Point::new(edit.old_end_position.row, edit.old_end_position.column),
        new_end_position: tree_sitter::Point::new(edit.new_end_position.row, edit.new_end_position.column),
    }
}

impl InputHighlighter for MarkdownHighlighter {
    fn language(&self) -> SharedString {
        "markdown".into()
    }

    fn update(&mut self, edit: Option<InputEdit>, text: &Rope, folding: bool, window: &mut Window, cx: &mut gpui::Context<EditorState>) {
        let completed = self.inner.borrow_mut().update(edit.map(to_tree_sitter), text, Some(SYNC_BUDGET));
        self.finish(completed, text, folding, window, cx);
    }

    fn update_batch(&mut self, edits: &[(InputEdit, Rope)], folding: bool, window: &mut Window, cx: &mut gpui::Context<EditorState>) {
        let Some((_, text)) = edits.last() else { return };
        let mut completed = true;
        for (edit, text) in edits {
            completed = self.inner.borrow_mut().update(Some(to_tree_sitter(*edit)), text, Some(SYNC_BUDGET));
        }
        self.finish(completed, text, folding, window, cx);
    }

    fn styles(&self, range: &Range<usize>, resolver: &dyn HighlightStyleResolver) -> Vec<(Range<usize>, HighlightStyle)> {
        self.inner.borrow().styles(range, resolver)
    }

    fn fold_ranges(&self, text: &Rope) -> Vec<FoldRange> {
        fold_ranges(&self.inner.borrow(), text)
    }
}

/// VS Code's Markdown folds: each heading's section (up to its last non-blank line) and each
/// fenced code block (keeping the closing fence visible).
fn fold_ranges(highlighter: &SyntaxHighlighter, text: &Rope) -> Vec<FoldRange> {
    let Some(tree) = highlighter.tree() else { return Vec::new() };
    let source = text.to_string();
    let lines: Vec<&str> = source.split('\n').collect();
    let blank = |line: usize| lines.get(line).is_none_or(|l| l.trim().is_empty());
    let mut folds = Vec::new();
    let mut stack = vec![tree.root_node()];
    while let Some(node) = stack.pop() {
        let mut cursor = node.walk();
        stack.extend(node.children(&mut cursor));
        let start = node.start_position().row;
        // A node ending at column 0 ends on the line before.
        let end = node.end_position();
        let mut last = if end.column == 0 { end.row.saturating_sub(1) } else { end.row };
        match node.kind() {
            "section" => {
                while last > start && blank(last) {
                    last -= 1;
                }
                if last > start {
                    folds.push(FoldRange::new(start, last + 1));
                }
            }
            // Hide the code, keep the closing fence.
            "fenced_code_block" if last >= start + 2 => folds.push(FoldRange::new(start, last)),
            _ => {}
        }
    }
    folds.sort_by_key(|f| (f.start_line, f.end_line));
    folds
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_sections_and_fences() {
        let text = Rope::from("# A\nintro\n\n## B\n```rust\nfn x() {}\n```\n\n# C\nlast\n");
        let mut highlighter = SyntaxHighlighter::new("markdown");
        highlighter.update(None, &text, None);
        let folds: Vec<(usize, usize)> = fold_ranges(&highlighter, &text).iter().map(|f| (f.start_line, f.end_line)).collect();
        // `# A` hides through B's fence (line 6); `## B` likewise; the fence hides its code; `# C` its line.
        assert_eq!(folds, [(0, 7), (3, 7), (4, 6), (8, 10)]);
    }

    /// The reason for this adapter: on a long file (Scry's own spec) the quick parse leaves code
    /// spans plain, and the background reparse colors them.
    #[gpui::test]
    fn long_files_get_inline_styles_after_the_background_parse(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let theme: gpui_kit::component::highlighter::HighlightTheme =
            serde_json::from_value(crate::theme::Theme::dark_2026().kit_highlight()).unwrap();
        let spec = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../specs/scry.md")).unwrap();
        let text = Rope::from(spec.as_str());
        let at = spec.rfind("`cargo test`").unwrap();
        let window = cx.add_window(|window, cx| EditorState::new(window, cx));
        let state = window.root(cx).unwrap();
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let adapter = Rc::new(RefCell::new(MarkdownHighlighter::new()));
        let colored = |adapter: &Rc<RefCell<MarkdownHighlighter>>| adapter.borrow().styles(&(at..at + 12), &theme).iter().any(|(_, s)| s.color.is_some());
        {
            let adapter = adapter.clone();
            let text = text.clone();
            state.update_in(&mut vcx, move |_, window, cx| adapter.borrow_mut().update(None, &text, true, window, cx));
        }
        assert!(!colored(&adapter), "the quick parse doesn't reach the inline layer on a file this long");
        for _ in 0..50 {
            vcx.executor().advance_clock(DEBOUNCE);
            vcx.run_until_parked();
            if colored(&adapter) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(colored(&adapter), "colored after the background reparse");
    }
}
