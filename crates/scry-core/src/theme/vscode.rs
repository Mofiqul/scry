//! VS Code colour themes (spec 4.2): a `.json` theme, as in an extension's `themes/` folder,
//! read as a [`ThemeSource`]. Its `colors` map onto Scry's tokens through [`COLORS`], its
//! `tokenColors` onto the syntax kinds through [`SCOPES`], and its `type` picks the built-in that
//! fills the rest.

use super::ThemeSource;

/// VS Code colour keys and the Scry tokens (`table.key`) each sets. Later rows win, so the
/// specific keys (`terminal.background`) come after the general ones (`editor.background`).
pub const COLORS: &[(&str, &[&str])] = &[
    ("foreground", &["ui.foreground"]),
    ("descriptionForeground", &["ui.description"]),
    ("disabledForeground", &["ui.disabled"]),
    ("focusBorder", &["ui.focus_border", "ui.tab_active_border_top"]),
    ("titleBar.activeBackground", &["ui.title_bar"]),
    ("tab.activeBackground", &["ui.tab_active_bg", "ui.tab_pill_bg"]),
    ("tab.inactiveBackground", &["ui.tab_inactive_bg"]),
    ("tab.activeForeground", &["ui.tab_active_fg"]),
    ("tab.inactiveForeground", &["ui.tab_inactive_fg"]),
    ("tab.activeBorderTop", &["ui.tab_active_border_top"]),
    ("tab.hoverBackground", &["ui.tab_hover_bg"]),
    ("tab.border", &["ui.tab_separator"]),
    ("editorGroupHeader.tabsBackground", &["ui.tab_bar_bg", "ui.tab_track_bg"]),
    ("sideBar.background", &["ui.side_bar"]),
    ("sideBarTitle.foreground", &["ui.side_bar_title"]),
    ("editor.background", &["ui.editor", "ui.window_bg", "terminal.background"]),
    ("editor.foreground", &["ui.code_fg", "terminal.foreground"]),
    ("panel.background", &["ui.panel"]),
    ("panel.border", &["ui.border"]),
    ("editorGroup.border", &["ui.border"]),
    ("editorWidget.background", &["ui.card_bg"]),
    ("editorWidget.border", &["ui.card_border"]),
    ("widget.border", &["ui.card_border"]),
    ("input.background", &["ui.input_bg"]),
    ("input.border", &["ui.input_border"]),
    ("input.placeholderForeground", &["ui.input_placeholder"]),
    ("badge.background", &["ui.badge_bg"]),
    ("badge.foreground", &["ui.badge_fg"]),
    ("button.background", &["ui.button_bg", "vim.normal", "ui.agent_accent"]),
    ("button.hoverBackground", &["ui.button_hover"]),
    ("button.foreground", &["ui.button_fg", "ui.on_accent"]),
    ("toolbar.hoverBackground", &["ui.button_hover_bg"]),
    ("statusBar.background", &["ui.status_bar"]),
    ("statusBar.foreground", &["ui.status_bar_fg"]),
    ("list.hoverBackground", &["ui.list_hover_bg"]),
    ("list.activeSelectionBackground", &["ui.list_active_bg"]),
    ("list.inactiveSelectionBackground", &["ui.list_inactive_bg"]),
    ("list.dropBackground", &["ui.list_drop_bg"]),
    ("list.focusOutline", &["ui.list_focus_outline"]),
    ("list.highlightForeground", &["ui.match_highlight"]),
    ("editor.findMatchHighlightBackground", &["ui.find_match_bg"]),
    ("editor.findMatchBackground", &["ui.find_match_current_bg"]),
    ("editorLineNumber.foreground", &["ui.line_number"]),
    ("editorCursor.foreground", &["ui.cursor", "terminal.cursor"]),
    ("editor.selectionBackground", &["ui.selection_bg", "terminal.selection"]),
    ("editor.lineHighlightBackground", &["ui.cursor_line_bg"]),
    ("editor.foldBackground", &["diff.fold_bg"]),
    ("textLink.foreground", &["ui.link"]),
    ("textPreformat.foreground", &["ui.inline_code"]),
    ("symbolIcon.methodForeground", &["ui.symbol_method"]),
    ("symbolIcon.variableForeground", &["ui.symbol_variable"]),
    ("symbolIcon.classForeground", &["ui.symbol_class"]),
    ("terminal.background", &["terminal.background"]),
    ("terminal.foreground", &["terminal.foreground"]),
    ("terminalCursor.foreground", &["terminal.cursor"]),
    ("terminal.selectionBackground", &["terminal.selection"]),
    ("terminal.ansiBlack", &["terminal.black"]),
    ("terminal.ansiRed", &["terminal.red"]),
    ("terminal.ansiGreen", &["terminal.green"]),
    ("terminal.ansiYellow", &["terminal.yellow"]),
    ("terminal.ansiBlue", &["terminal.blue"]),
    ("terminal.ansiMagenta", &["terminal.magenta"]),
    ("terminal.ansiCyan", &["terminal.cyan"]),
    ("terminal.ansiWhite", &["terminal.white"]),
    ("terminal.ansiBrightBlack", &["terminal.bright_black"]),
    ("terminal.ansiBrightRed", &["terminal.bright_red"]),
    ("terminal.ansiBrightGreen", &["terminal.bright_green"]),
    ("terminal.ansiBrightYellow", &["terminal.bright_yellow"]),
    ("terminal.ansiBrightBlue", &["terminal.bright_blue"]),
    ("terminal.ansiBrightMagenta", &["terminal.bright_magenta"]),
    ("terminal.ansiBrightCyan", &["terminal.bright_cyan"]),
    ("terminal.ansiBrightWhite", &["terminal.bright_white"]),
    ("diffEditor.insertedLineBackground", &["diff.inserted_line"]),
    ("diffEditor.removedLineBackground", &["diff.removed_line"]),
    ("diffEditor.insertedTextBackground", &["diff.inserted_text"]),
    ("diffEditor.removedTextBackground", &["diff.removed_text"]),
    ("diffEditor.diagonalFill", &["diff.filler"]),
    ("editorGutter.addedBackground", &["diff.gutter_added"]),
    ("editorGutter.modifiedBackground", &["diff.gutter_modified"]),
    ("editorGutter.deletedBackground", &["diff.gutter_deleted"]),
    ("gitDecoration.modifiedResourceForeground", &["git.modified"]),
    ("gitDecoration.untrackedResourceForeground", &["git.added"]),
    ("gitDecoration.addedResourceForeground", &["git.added", "ui.live"]),
    ("gitDecoration.deletedResourceForeground", &["git.deleted"]),
    ("gitDecoration.conflictingResourceForeground", &["git.conflict"]),
    ("editorError.foreground", &["diagnostics.error"]),
    ("editorWarning.foreground", &["diagnostics.warning"]),
    ("editorInfo.foreground", &["diagnostics.info"]),
    ("editorHint.foreground", &["diagnostics.hint"]),
];

/// Each syntax kind and the TextMate scope standing for it: a `tokenColors` rule colours the
/// kind when its selector is that scope or a prefix of it (`keyword` covers `keyword.control`),
/// the most specific rule winning.
pub const SCOPES: &[(&str, &str)] = &[
    ("keyword", "keyword"),
    ("control", "keyword.control"),
    ("string", "string.quoted"),
    ("escape", "constant.character.escape"),
    ("comment", "comment"),
    ("function", "entity.name.function"),
    ("type", "entity.name.type"),
    ("number", "constant.numeric"),
    ("constant", "constant.language"),
    ("variable", "variable"),
    ("variable_builtin", "variable.language"),
    ("property", "variable.other.property"),
    ("operator", "keyword.operator"),
    ("punctuation", "punctuation"),
    ("tag", "entity.name.tag"),
    ("attribute", "entity.other.attribute-name"),
    ("label", "entity.name.label"),
];

/// Kinds that are plain text in most themes: the editor's foreground when no rule colours them.
const PLAIN: &[&str] = &["variable", "operator", "punctuation"];

/// Reads a VS Code colour theme (JSON with comments and trailing commas, as VS Code allows).
/// `fallback_name` (the file's name) is used when it has no `name`.
pub fn parse(text: &str, fallback_name: &str) -> Result<ThemeSource, String> {
    let json: serde_json::Value = serde_json::from_str(&strip_jsonc(text)).map_err(|e| e.to_string())?;
    let object = json.as_object().ok_or("a VS Code theme is a JSON object")?;
    let mut problems = Vec::new();
    let name = match object.get("name").and_then(|n| n.as_str()).map(str::trim) {
        Some(name) if !name.is_empty() => name.to_string(),
        _ if !fallback_name.trim().is_empty() => fallback_name.trim().to_string(),
        _ => return Err("a theme needs a `name`".into()),
    };
    // "dark", "light", "hc" / "hcDark" / "hc-black", "hcLight" / "hc-light".
    let dark = !object.get("type").and_then(|t| t.as_str()).is_some_and(|t| t.to_lowercase().contains("light"));
    if object.contains_key("include") {
        problems.push("`include` isn't followed: put the included theme's colours in this file".into());
    }

    let mut tokens: Vec<(String, String, String)> = Vec::new();
    let mut set = |target: &str, value: &str| {
        let (table, key) = target.split_once('.').expect("targets are table.key");
        tokens.retain(|(t, k, _)| !(t == table && k == key));
        tokens.push((table.to_string(), key.to_string(), value.to_string()));
    };
    let colors = object.get("colors").and_then(|c| c.as_object());
    if let Some(colors) = colors {
        for (vs_key, targets) in COLORS {
            if let Some(value) = colors.get(*vs_key).and_then(|v| v.as_str()) {
                for target in *targets {
                    set(target, value);
                }
            }
        }
    }

    let rules = token_rules(object.get("tokenColors"));
    let editor_fg = colors.and_then(|c| c.get("editor.foreground")).and_then(|v| v.as_str());
    for (kind, scope) in SCOPES {
        let best = rules
            .iter()
            .enumerate()
            .filter(|(_, (selector, _))| scope_matches(selector, scope))
            // Most specific selector; of equals, the later rule (as in VS Code).
            .max_by_key(|(i, (selector, _))| (selector.split('.').count(), *i));
        match (best, editor_fg) {
            (Some((_, (_, color))), _) => set(&format!("syntax.{kind}"), color),
            (None, Some(fg)) if PLAIN.contains(kind) => set(&format!("syntax.{kind}"), fg),
            _ => {}
        }
    }
    Ok(ThemeSource { name, dark, extends: None, tokens, problems })
}

/// `tokenColors`' rules as (selector, foreground), one per selector. Selectors with a space
/// (`meta.tag string`: by context) are left out; Scry's kinds have no context.
fn token_rules(value: Option<&serde_json::Value>) -> Vec<(String, String)> {
    let mut rules = Vec::new();
    for rule in value.and_then(|v| v.as_array()).into_iter().flatten() {
        let Some(color) = rule.pointer("/settings/foreground").and_then(|f| f.as_str()) else { continue };
        let selectors: Vec<String> = match rule.get("scope") {
            Some(serde_json::Value::String(s)) => s.split(',').map(|s| s.trim().to_string()).collect(),
            Some(serde_json::Value::Array(list)) => list.iter().filter_map(|s| s.as_str()).flat_map(|s| s.split(',')).map(|s| s.trim().to_string()).collect(),
            _ => continue,
        };
        for selector in selectors {
            if !selector.is_empty() && !selector.contains(' ') {
                rules.push((selector, color.to_string()));
            }
        }
    }
    rules
}

fn scope_matches(selector: &str, scope: &str) -> bool {
    scope == selector || scope.strip_prefix(selector).is_some_and(|rest| rest.starts_with('.'))
}

/// JSON with comments (`//`, `/* */`) and trailing commas, as plain JSON.
fn strip_jsonc(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '"' {
            // A string, escapes and all.
            out.push(c);
            i += 1;
            while i < chars.len() {
                out.push(chars[i]);
                if chars[i] == '\\' && i + 1 < chars.len() {
                    out.push(chars[i + 1]);
                    i += 2;
                    continue;
                }
                i += 1;
                if chars[i - 1] == '"' {
                    break;
                }
            }
        } else if c == '/' && chars.get(i + 1) == Some(&'/') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
        } else if c == '/' && chars.get(i + 1) == Some(&'*') {
            i += 2;
            while i < chars.len() && !(chars[i] == '*' && chars.get(i + 1) == Some(&'/')) {
                i += 1;
            }
            i += 2;
        } else if c == ',' {
            // Trailing: only whitespace and comments before `}` or `]`.
            let mut j = i + 1;
            loop {
                while j < chars.len() && chars[j].is_whitespace() {
                    j += 1;
                }
                if chars.get(j) == Some(&'/') && chars.get(j + 1) == Some(&'/') {
                    while j < chars.len() && chars[j] != '\n' {
                        j += 1;
                    }
                } else if chars.get(j) == Some(&'/') && chars.get(j + 1) == Some(&'*') {
                    j += 2;
                    while j < chars.len() && !(chars[j] == '*' && chars.get(j + 1) == Some(&'/')) {
                        j += 1;
                    }
                    j += 2;
                } else {
                    break;
                }
            }
            if !matches!(chars.get(j), Some('}') | Some(']')) {
                out.push(c);
            }
            i += 1;
        } else {
            out.push(c);
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Color, ColorTheme, ThemeSet};

    const FIXTURE: &str = r##"// A VS Code theme, as an extension ships it.
{
    "name": "Harbor Night",
    "type": "dark",
    "colors": {
        "editor.background": "#101820",
        "editor.foreground": "#d0d8e0",
        "terminal.background": "#0c1218", // more specific than editor.background
        "sideBar.background": "#141c24",
        "terminal.ansiRed": "#ff5f5f",
        "gitDecoration.modifiedResourceForeground": "#e0b060",
        "editorGutter.addedBackground": "#40a060",
        "button.background": "#2060a0",
        "some.unknownKey": "#ffffff", /* ignored */
    },
    "tokenColors": [
        { "settings": { "foreground": "#d0d8e0", "background": "#101820" } },
        { "scope": "comment", "settings": { "foreground": "#607080", "fontStyle": "italic" } },
        { "scope": ["keyword", "storage.type"], "settings": { "foreground": "#c080ff" } },
        { "scope": "keyword.control, keyword.other", "settings": { "foreground": "#ff80c0" } },
        { "scope": "string", "settings": { "foreground": "#a0e080" } },
        { "scope": "meta.tag string", "settings": { "foreground": "#000000" } },
        { "scope": "entity.name.function", "settings": { "foreground": "#80c0ff" } },
        { "scope": "comment", "settings": { "foreground": "#708090" } },
    ],
}
"##;

    #[test]
    fn every_mapping_names_a_token() {
        let mut theme = ColorTheme::scry_dark();
        for (vs_key, targets) in COLORS {
            for target in *targets {
                let (table, key) = target.split_once('.').unwrap();
                assert!(theme.set(table, key, Color::rgb(0)), "{vs_key} → {target}");
            }
        }
        for (kind, _) in SCOPES {
            assert!(theme.set("syntax", kind, Color::rgb(0)), "syntax.{kind}");
        }
    }

    #[test]
    fn reads_colors_and_token_colors_over_the_builtin_of_its_type() {
        let source = parse(FIXTURE, "harbor-night").unwrap();
        assert_eq!((source.name.as_str(), source.dark), ("Harbor Night", true));
        let (theme, problems) = source.resolve_over(None);
        assert!(problems.is_empty(), "{problems:?}");
        let c = |hex| Color::parse(hex).unwrap();
        assert_eq!(theme.ui.editor, c("#101820"));
        assert_eq!(theme.ui.window_bg, c("#101820"));
        assert_eq!(theme.terminal.background, c("#0c1218"), "the specific key wins");
        assert_eq!(theme.terminal.foreground, c("#d0d8e0"));
        assert_eq!(theme.ui.side_bar, c("#141c24"));
        assert_eq!(theme.terminal.red, c("#ff5f5f"));
        assert_eq!(theme.git.modified, c("#e0b060"));
        assert_eq!(theme.diff.gutter_added, c("#40a060"));
        assert_eq!((theme.ui.button_bg, theme.vim.normal), (c("#2060a0"), c("#2060a0")));
        // Syntax: the most specific rule, the later of equals; plain kinds take the foreground.
        assert_eq!(theme.syntax.comment, c("#708090"));
        assert_eq!(theme.syntax.keyword, c("#c080ff"));
        assert_eq!(theme.syntax.control, c("#ff80c0"));
        assert_eq!(theme.syntax.string, c("#a0e080"), "a selector by context is left out");
        assert_eq!(theme.syntax.function, c("#80c0ff"));
        assert_eq!(theme.syntax.variable, c("#d0d8e0"));
        assert_eq!(theme.syntax.punctuation, c("#d0d8e0"));
        // What it doesn't say comes from Scry Dark.
        let base = ColorTheme::scry_dark();
        assert_eq!(theme.ui.status_bar, base.ui.status_bar);
        assert_eq!(theme.syntax.number, base.syntax.number);
    }

    #[test]
    fn diagnostic_colors_come_from_the_editor_keys() {
        let text = r##"{ "type": "dark", "colors": { "editorError.foreground": "#ff0000", "editorHint.foreground": "#00ff00" } }"##;
        let (theme, problems) = parse(text, "x").unwrap().resolve_over(None);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(theme.diagnostics.error, Color::parse("#ff0000").unwrap());
        assert_eq!(theme.diagnostics.hint, Color::parse("#00ff00").unwrap());
        assert_eq!(theme.diagnostics.warning, ColorTheme::scry_dark().diagnostics.warning, "the rest from the built-in");
    }

    #[test]
    fn a_light_theme_without_a_name_is_named_by_its_file() {
        let source = parse(r#"{ "type": "hcLight", "include": "./base.json" }"#, "paper").unwrap();
        assert_eq!((source.name.as_str(), source.dark), ("paper", false));
        assert_eq!(source.problems.len(), 1, "include isn't followed");
        assert_eq!(source.resolve_over(None).0.ui, ColorTheme::scry_light().ui);
        assert!(parse("[1, 2]", "x").is_err());
        assert!(parse("{ nope", "x").is_err());
    }

    #[test]
    fn comments_and_trailing_commas_are_dropped_but_not_inside_strings() {
        assert_eq!(strip_jsonc(r#"{"a": "//x, /*y*/", /* c */ "b": [1, 2, ], // d
}"#), "{\"a\": \"//x, /*y*/\",  \"b\": [1, 2 ] \n}");
        assert_eq!(strip_jsonc(r#"{"a": "q\"//", }"#), r#"{"a": "q\"//" }"#);
    }

    #[test]
    fn json_themes_load_from_a_folder_and_can_be_extended() {
        let dir = std::env::temp_dir().join(format!("scry-vscode-themes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("harbor-night.json"), FIXTURE).unwrap();
        std::fs::write(dir.join("harbor-tweak.toml"), "name = \"Harbor Tweak\"\nextends = \"Harbor Night\"\n[ui]\nstatus_bar = \"#000000\"\n").unwrap();
        let set = ThemeSet::load(std::slice::from_ref(&dir));
        assert!(set.problems.is_empty(), "{:?}", set.problems);
        assert!(set.names().contains(&("Harbor Night".to_string(), true)));
        let (theme, problems) = set.resolve("Harbor Tweak").unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(theme.ui.editor, Color::parse("#101820").unwrap());
        assert_eq!(theme.ui.status_bar, Color::rgb(0));
        std::fs::remove_dir_all(&dir).ok();
    }
}
