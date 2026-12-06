//! Markdown structure for the preview (spec: section 2, Markdown preview): the document's
//! top-level blocks with their source lines, so the preview can follow the editor's scrolling.

use std::ops::Range;

/// A top-level block: a heading, paragraph, list, code block, quote, table…
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    /// 0-based source lines it covers (end exclusive).
    pub lines: Range<usize>,
    /// Its source bytes.
    pub bytes: Range<usize>,
}

/// The blocks in order, and the link reference definitions (`[x]: url`), which every block
/// needs to resolve reference links.
pub fn blocks(text: &str) -> (Vec<Block>, String) {
    let mut parser = tree_sitter::Parser::new();
    if parser.set_language(&tree_sitter_md::LANGUAGE.into()).is_err() {
        return (whole(text), String::new());
    }
    let Some(tree) = parser.parse(text, None) else { return (whole(text), String::new()) };
    let mut out = Vec::new();
    let mut definitions = String::new();
    collect(tree.root_node(), text, &mut out, &mut definitions);
    (out, definitions)
}

fn whole(text: &str) -> Vec<Block> {
    vec![Block { lines: 0..text.lines().count().max(1), bytes: 0..text.len() }]
}

/// Sections (a heading and what follows it) are opened up; everything else is a block.
fn collect(node: tree_sitter::Node, text: &str, out: &mut Vec<Block>, definitions: &mut String) {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        match child.kind() {
            "section" => collect(child, text, out, definitions),
            "link_reference_definition" => {
                definitions.push_str(text[child.byte_range()].trim_end());
                definitions.push('\n');
            }
            _ => {
                let bytes = child.byte_range();
                let source = &text[bytes.clone()];
                if source.trim().is_empty() {
                    continue;
                }
                // Lines up to its last non-blank one (lists keep a trailing blank line).
                let start = child.start_position().row;
                let content_end = bytes.start + source.trim_end().len();
                let end = start + text[bytes.start..content_end].matches('\n').count() + 1;
                out.push(Block { lines: start..end, bytes });
            }
        }
    }
}

/// Where the preview should be for an editor whose top line is `line` (fractional): the block
/// to put at the top and how far into it (0.0..1.0). Between blocks, the next one's start.
pub fn position(blocks: &[Block], line: f32) -> Option<(usize, f32)> {
    let first = blocks.first()?;
    if line < first.lines.start as f32 {
        return Some((0, 0.0));
    }
    let ix = blocks.partition_point(|b| b.lines.start as f32 <= line).saturating_sub(1);
    let block = &blocks[ix];
    if line >= block.lines.end as f32 {
        // In the blank lines after it: the next block's top (or this one's end).
        return Some(if ix + 1 < blocks.len() { (ix + 1, 0.0) } else { (ix, 1.0) });
    }
    let fraction = (line - block.lines.start as f32) / block.lines.len() as f32;
    Some((ix, fraction.clamp(0.0, 1.0)))
}

/// The other way: the editor line (fractional) for a preview whose top is `fraction` of the way
/// into block `ix`.
pub fn line_at(blocks: &[Block], ix: usize, fraction: f32) -> Option<f32> {
    let block = blocks.get(ix)?;
    Some(block.lines.start as f32 + fraction.clamp(0.0, 1.0) * block.lines.len() as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = "# Title\n\nIntro line one\nline two\n\n## Part\n\n- a\n- b\n\n```rust\nfn x() {}\n```\n\nSee [docs][d].\n\n[d]: https://x.y\n";

    #[test]
    fn top_level_blocks_with_lines() {
        let (blocks, definitions) = blocks(DOC);
        let lines: Vec<Range<usize>> = blocks.iter().map(|b| b.lines.clone()).collect();
        assert_eq!(lines, [0..1, 2..4, 5..6, 7..9, 10..13, 14..15]);
        assert_eq!(&DOC[blocks[3].bytes.clone()], "- a\n- b\n\n", "a list is one block");
        assert_eq!(definitions, "[d]: https://x.y\n");
    }

    #[test]
    fn preview_position_for_an_editor_line() {
        let (blocks, _) = blocks(DOC);
        assert_eq!(position(&blocks, 0.0), Some((0, 0.0)));
        assert_eq!(position(&blocks, 3.0), Some((1, 0.5)), "half way into the intro");
        assert_eq!(position(&blocks, 4.5), Some((2, 0.0)), "the blank line before `## Part`");
        assert_eq!(position(&blocks, 11.0), Some((4, 1.0 / 3.0)));
        assert_eq!(position(&blocks, 99.0), Some((5, 1.0)));
        assert_eq!(position(&[], 3.0), None);
        // And back.
        assert_eq!(line_at(&blocks, 1, 0.5), Some(3.0));
        assert_eq!(line_at(&blocks, 4, 1.0 / 3.0), Some(11.0));
        assert_eq!(line_at(&blocks, 9, 0.0), None);
    }
}
