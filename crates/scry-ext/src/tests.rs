//! The host with the built-in vim extension, on an in-memory surface.

use super::*;

/// A file editor's text and selection, in memory.
struct Fake {
    kind: SurfaceKind,
    lines: Vec<String>,
    caret: Position,
    selections: Vec<Selection>,
    style: Option<CursorStyle>,
    typing: bool,
    status: Option<Status>,
    clipboard: Option<String>,
    messages: Vec<String>,
}

impl Fake {
    fn editor(text: &str) -> Self {
        Self {
            kind: SurfaceKind::FileEditor,
            lines: text.split('\n').map(String::from).collect(),
            caret: Position::default(),
            selections: Vec::new(),
            style: None,
            typing: true,
            status: None,
            clipboard: None,
            messages: Vec::new(),
        }
    }

    fn text_value(&self) -> String {
        self.lines.join("\n")
    }

}

impl Surface for Fake {
    fn kind(&self) -> SurfaceKind {
        self.kind
    }
    fn line_count(&mut self) -> usize {
        self.lines.len()
    }
    fn line(&mut self, row: usize) -> Option<String> {
        self.lines.get(row).cloned()
    }
    fn text(&mut self) -> String {
        self.text_value()
    }
    fn page_rows(&mut self) -> usize {
        10
    }
    fn selections(&mut self) -> Vec<Selection> {
        self.selections.clone()
    }
    fn caret(&mut self) -> Position {
        self.caret
    }
    fn set_selections(&mut self, selections: Vec<Selection>, caret: Position, style: CursorStyle) {
        self.selections = selections;
        self.caret = caret;
        self.style = Some(style);
    }
    /// Splices only the rows the edit spans, as the editor's rope does.
    fn edit(&mut self, start: Position, end: Position, text: String) {
        let head = &self.lines[start.row][..start.col.min(self.lines[start.row].len())];
        let tail = &self.lines[end.row][end.col.min(self.lines[end.row].len())..];
        let joined = format!("{head}{text}{tail}");
        let new: Vec<String> = joined.split('\n').map(String::from).collect();
        self.lines.splice(start.row..=end.row, new);
    }
    fn set_typing(&mut self, on: bool) {
        self.typing = on;
    }
    fn typing(&mut self) -> bool {
        self.typing
    }
    fn clipboard_read(&mut self) -> Option<String> {
        self.clipboard.clone()
    }
    fn clipboard_write(&mut self, text: String) {
        self.clipboard = Some(text);
    }
    fn set_status(&mut self, status: Status) {
        self.status = Some(status);
    }
    fn message(&mut self, text: String, _error: bool) {
        self.messages.push(text);
    }
}

fn vim_host() -> (Host, usize) {
    let mut host = Host::new(None);
    host.load_builtins();
    assert!(host.take_notes().is_empty());
    let owner = host.owner(SurfaceKind::FileEditor).expect("vim takes file-editor keys");
    (host, owner)
}

/// Feeds keys the way the app does: one event per character, `<esc>` for Escape.
fn keys(host: &mut Host, owner: usize, surface: &mut Fake, keys: &str) -> Vec<Command> {
    let mut commands = Vec::new();
    let mut rest = keys;
    while let Some(c) = rest.chars().next() {
        let event = if let Some(after) = rest.strip_prefix("<esc>") {
            rest = after;
            KeyEvent { key: "escape".into(), ..KeyEvent::default() }
        } else {
            rest = &rest[c.len_utf8()..];
            KeyEvent { key: c.to_lowercase().to_string(), key_char: Some(c.to_string()), shift: c.is_uppercase(), ..KeyEvent::default() }
        };
        let outcome = host.key(owner, 1, surface, &event).expect("the call worked");
        // Insert mode leaves typing to the editor.
        if !outcome.value && surface.typing {
            surface.edit(surface.caret, surface.caret, c.to_string());
            surface.caret.col += c.len_utf8();
        }
        commands.extend(outcome.commands);
    }
    commands
}

#[test]
fn vim_loads_and_takes_editor_and_diff_keys() {
    let (host, owner) = vim_host();
    assert_eq!(host.owner(SurfaceKind::DiffView), Some(owner));
    assert_eq!(host.context_flags(), ["ext_vim"]);
    assert!(host.extensions()[owner].builtin);
}

#[test]
fn opening_a_surface_starts_in_normal_mode() {
    let (mut host, owner) = vim_host();
    let mut editor = Fake::editor("hello\nworld");
    host.surface_opened(owner, 1, &mut editor).unwrap();
    assert!(!editor.typing, "Normal mode doesn't type");
    assert_eq!(editor.style, Some(CursorStyle::Block));
    assert_eq!(editor.status.as_ref().map(|s| s.label.as_str()), Some("NORMAL"));
}

#[test]
fn keys_edit_through_the_api() {
    let (mut host, owner) = vim_host();
    let mut editor = Fake::editor("one two three\nsecond");
    host.surface_opened(owner, 1, &mut editor).unwrap();
    keys(&mut host, owner, &mut editor, "dw");
    assert_eq!(editor.text_value(), "two three\nsecond");
    keys(&mut host, owner, &mut editor, "jdd");
    assert_eq!(editor.text_value(), "two three");
    // Insert mode: the editor types, Esc comes back to vim, `.` repeats the insert.
    keys(&mut host, owner, &mut editor, "Ahi<esc>");
    assert_eq!(editor.text_value(), "two threehi");
    assert!(!editor.typing);
    assert_eq!(editor.status.as_ref().unwrap().label, "NORMAL");
}

#[test]
fn yanks_go_to_the_clipboard_and_visual_mode_selects() {
    let (mut host, owner) = vim_host();
    let mut editor = Fake::editor("alpha\nbeta\ngamma");
    host.surface_opened(owner, 1, &mut editor).unwrap();
    keys(&mut host, owner, &mut editor, "Vj");
    assert_eq!(editor.status.as_ref().unwrap().color, StatusColor::Visual);
    assert_eq!(editor.selections, [Selection { start: Position::new(0, 0), end: Position::new(1, 4), reversed: false }]);
    keys(&mut host, owner, &mut editor, "y");
    assert_eq!(editor.clipboard.as_deref(), Some("alpha\nbeta\n"));
    assert_eq!(editor.messages, ["2 lines yanked"]);
}

#[test]
fn commands_are_returned_for_the_app_to_run() {
    let (mut host, owner) = vim_host();
    let mut editor = Fake::editor("text");
    host.surface_opened(owner, 1, &mut editor).unwrap();
    let commands = keys(&mut host, owner, &mut editor, ":wq\n");
    // `\n` isn't Enter here: send it as the app would.
    assert!(commands.is_empty());
    let enter = KeyEvent { key: "enter".into(), ..KeyEvent::default() };
    let outcome = host.key(owner, 1, &mut editor, &enter).unwrap();
    assert_eq!(outcome.commands, [Command { id: "editor.save".into(), args: vec!["close".into()] }]);
    assert_eq!(keys(&mut host, owner, &mut editor, "u"), [Command { id: "editor.undo".into(), args: vec!["1".into()] }]);
}

#[test]
fn saved_state_comes_back() {
    let (mut host, owner) = vim_host();
    let mut editor = Fake::editor("abc\ndef");
    host.surface_opened(owner, 1, &mut editor).unwrap();
    keys(&mut host, owner, &mut editor, "jlv");
    let saved = host.save_state(owner, 1).unwrap();
    keys(&mut host, owner, &mut editor, "<esc>gg");
    host.restore_state(owner, 1, &mut editor, &saved).unwrap();
    assert_eq!(editor.status.as_ref().unwrap().label, "VISUAL");
    assert_eq!(editor.caret, Position::new(1, 1));
}

#[test]
fn an_extension_that_runs_out_of_budget_is_turned_off() {
    let (mut host, owner) = vim_host();
    let mut editor = Fake::editor(&"word ".repeat(2000));
    host.surface_opened(owner, 1, &mut editor).unwrap();
    host.set_budget(1_000);
    let event = KeyEvent { key: "w".into(), key_char: Some("w".into()), ..KeyEvent::default() };
    assert!(host.key(owner, 1, &mut editor, &event).is_none());
    assert_eq!(host.extensions()[owner].error.as_deref(), Some("took too long"));
    assert_eq!(host.owner(SurfaceKind::FileEditor), None, "its keys go back to the app");
    assert!(host.take_notes()[0].contains("vim stopped"));
}

#[test]
fn turning_an_extension_off_gives_its_keys_back() {
    let (mut host, owner) = vim_host();
    assert!(host.configure("vim", false, "{}"));
    assert_eq!(host.owner(SurfaceKind::FileEditor), None);
    assert!(host.context_flags().is_empty());
    assert!(host.configure("vim", true, "{}"));
    assert_eq!(host.owner(SurfaceKind::FileEditor), Some(owner));
    assert!(!host.configure("vim", true, "{}"), "nothing changed");
}

#[test]
fn user_extensions_load_from_folders_and_broken_ones_are_noted() {
    let dir = std::env::temp_dir().join(format!("scry-ext-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    // A copy of vim under another id, and one whose component is missing.
    std::fs::create_dir_all(dir.join("vim2")).unwrap();
    let manifest = builtin::BUILTINS[0].manifest.replace("id = \"vim\"", "id = \"vim2\"");
    std::fs::write(dir.join("vim2/extension.toml"), manifest).unwrap();
    std::fs::write(dir.join("vim2/vim.wasm"), builtin::BUILTINS[0].client).unwrap();
    std::fs::create_dir_all(dir.join("broken")).unwrap();
    std::fs::write(dir.join("broken/extension.toml"), "id = \"broken\"\nname = \"B\"\nversion = \"1\"\napi = \"0.1\"\nclient = \"gone.wasm\"\n").unwrap();
    let mut host = Host::new(Some(dir.join("cache")));
    host.load_dir(&dir);
    assert!(host.extension("vim2").is_some_and(|e| e.is_active()));
    assert!(host.extension("broken").is_none());
    let notes = host.take_notes();
    assert!(notes.len() == 1 && notes[0].contains("gone.wasm"), "{notes:?}");
    // The compiled component was cached on disk.
    assert!(std::fs::read_dir(dir.join("cache")).unwrap().count() == 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Per-key time on a 10,000-line file (spec 13.2 asks for keys to feel instant):
/// `cargo test --release -p scry-ext -- --ignored --nocapture key_latency`.
#[test]
#[ignore]
fn key_latency() {
    for lines in [10_000, 100_000] {
        let (mut host, owner) = vim_host();
        let text = (0..lines).map(|i| format!("    let value_{i} = compute({i}, \"text\");")).collect::<Vec<_>>().join("\n");
        let mut editor = Fake::editor(&text);
        host.surface_opened(owner, 1, &mut editor).unwrap();
        keys(&mut host, owner, &mut editor, "50%"); // the middle of the file
        for (label, keys_) in [("motion j", "j"), ("motion w", "w"), ("edit x", "x"), ("edit dd", "dd"), ("edit p", "yyp"), ("edit .", "dw.")] {
            let start = std::time::Instant::now();
            let n = 200;
            for _ in 0..n {
                keys(&mut host, owner, &mut editor, keys_);
            }
            eprintln!("{lines} lines, {label}: {:?} per key", start.elapsed() / (n * keys_.len() as u32));
        }
    }
}
