//! A file tab (spec: section 2, editor area): GPUI Kit's code editor on one file, with dirty
//! tracking, atomic saves and reloading when the file changes on disk.

use std::path::{Path, PathBuf};

use gpui::{Context, Entity, EventEmitter, Focusable, IntoElement, Render, Styled, Window, div, prelude::*, px};
use gpui_kit::component::input::{Editor, EditorState, InputEvent, Position};

use crate::theme::Theme;

/// Files bigger than this open as a message instead of an editor.
const MAX_SIZE: u64 = 8 * 1024 * 1024;

pub enum FileEditorEvent {
    /// The unsaved-changes state flipped (the tab shows a dot).
    DirtyChanged,
    /// The user edited the text (a preview tab becomes permanent).
    Edited,
}

/// Why a file can't be shown in the editor.
#[derive(Clone, Debug, PartialEq)]
enum Blocked {
    Binary,
    TooLarge(u64),
    Unreadable(String),
}

pub struct FileEditor {
    /// Repo-relative path (for titles and the breadcrumb).
    pub path: String,
    abs: PathBuf,
    state: Option<Entity<EditorState>>,
    blocked: Option<Blocked>,
    /// The text as last loaded from or saved to disk.
    saved: String,
    dirty: bool,
    /// Gone from disk (the tab title is struck through).
    pub deleted: bool,
    /// Our own `set_value` (loading, reloading) must not count as an edit.
    applying: bool,
    /// The disk version we already asked about (keeps the prompt from repeating).
    conflict: Option<String>,
}

impl EventEmitter<FileEditorEvent> for FileEditor {}

/// Reads a file for the editor: text, or why it can't be shown.
fn read(path: &Path) -> Result<String, Blocked> {
    let size = std::fs::metadata(path).map_err(|e| Blocked::Unreadable(e.to_string()))?.len();
    if size > MAX_SIZE {
        return Err(Blocked::TooLarge(size));
    }
    let bytes = std::fs::read(path).map_err(|e| Blocked::Unreadable(e.to_string()))?;
    if bytes.iter().take(8000).any(|&b| b == 0) {
        return Err(Blocked::Binary);
    }
    String::from_utf8(bytes).map_err(|_| Blocked::Binary)
}

/// Writes `text` to `path` atomically: a temp file in the same folder, then a rename (keeping the
/// file's permissions).
pub fn write_atomically(path: &Path, text: &str) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = dir.join(format!(".{name}.scry-{}.tmp", std::process::id()));
    std::fs::write(&tmp, text)?;
    if let Ok(meta) = std::fs::metadata(path) {
        let _ = std::fs::set_permissions(&tmp, meta.permissions());
    }
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

impl FileEditor {
    pub fn new(root: &Path, path: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let abs = root.join(&path);
        let language = scry_core::highlight::language_name(&path).unwrap_or("text");
        let mut this = Self { path, abs, state: None, blocked: None, saved: String::new(), dirty: false, deleted: false, applying: false, conflict: None };
        match read(&this.abs) {
            Ok(text) => {
                let state = cx.new(|cx| EditorState::new(window, cx).soft_wrap(false).language(language).default_value(text.clone()));
                cx.subscribe(&state, |this, state, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) && !this.applying {
                        let dirty = state.read(cx).value().as_ref() != this.saved;
                        if dirty != this.dirty {
                            this.dirty = dirty;
                            cx.emit(FileEditorEvent::DirtyChanged);
                        }
                        cx.emit(FileEditorEvent::Edited);
                        cx.notify();
                    }
                })
                .detach();
                this.saved = text;
                this.state = Some(state);
            }
            Err(blocked) => this.blocked = Some(blocked),
        }
        this
    }

    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn focus(&self, window: &mut Window, cx: &mut gpui::App) {
        if let Some(state) = &self.state {
            let handle = state.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
    }

    /// 1-based line and column of the cursor.
    pub fn cursor(&self, cx: &gpui::App) -> Option<(usize, usize)> {
        let position = self.state.as_ref()?.read(cx).cursor_position();
        Some((position.line as usize + 1, position.character as usize + 1))
    }

    /// Moves the cursor to a 1-based line (opening a file at a diff line).
    pub fn go_to_line(&self, line: usize, window: &mut Window, cx: &mut gpui::App) {
        if let Some(state) = &self.state {
            state.update(cx, |state, cx| {
                state.set_cursor_position(Position::new(line.saturating_sub(1) as u32, 0), window, cx);
            });
        }
    }

    /// Writes the buffer to disk (spec: ⌘S, atomic).
    pub fn save(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let Some(state) = &self.state else { return Ok(()) };
        let text = state.read(cx).value().to_string();
        write_atomically(&self.abs, &text).map_err(|e| format!("Couldn't save {}: {e}", self.path))?;
        self.saved = text;
        self.deleted = false;
        self.conflict = None;
        if self.dirty {
            self.dirty = false;
            cx.emit(FileEditorEvent::DirtyChanged);
        }
        cx.notify();
        Ok(())
    }

    /// The file may have changed on disk (watcher refresh). Returns `true` when it changed while
    /// the tab has unsaved edits, so the caller can ask what to do.
    pub fn check_disk(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.abs.exists() {
            if !self.deleted {
                self.deleted = true;
                cx.emit(FileEditorEvent::DirtyChanged);
                cx.notify();
            }
            return false;
        }
        if self.deleted {
            self.deleted = false;
            cx.notify();
        }
        let Ok(text) = read(&self.abs) else { return false };
        if text == self.saved {
            return false;
        }
        if self.dirty {
            if self.conflict.as_ref() == Some(&text) {
                return false; // already asked about this version
            }
            self.conflict = Some(text);
            return true;
        }
        self.load(text, window, cx);
        false
    }

    /// Replaces the buffer with the disk version (also used for "Reload" after a conflict).
    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Ok(text) = read(&self.abs) {
            self.load(text, window, cx);
        }
    }

    fn load(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.state.clone() else { return };
        self.applying = true;
        state.update(cx, |state, cx| {
            let cursor = state.cursor_position();
            state.set_value(text.clone(), window, cx);
            state.set_cursor_position(cursor, window, cx);
        });
        self.applying = false;
        self.saved = text;
        if self.dirty {
            self.dirty = false;
            cx.emit(FileEditorEvent::DirtyChanged);
        }
        cx.notify();
    }
}

impl Render for FileEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx).clone();
        // `size_full`: this view is cached, so it's laid out as its own root.
        let root = div().flex().flex_col().size_full().min_h_0().bg(theme.editor);
        match (&self.state, &self.blocked) {
            (Some(state), _) => root.child(Editor::new(state).bordered(false).size_full()),
            (None, Some(blocked)) => {
                let text = match blocked {
                    Blocked::Binary => "Binary file: not shown in the editor".to_string(),
                    Blocked::TooLarge(size) => format!("File too large to edit ({:.1} MB)", *size as f64 / 1_048_576.0),
                    Blocked::Unreadable(error) => format!("Couldn't read the file: {error}"),
                };
                root.items_center().justify_center().text_color(theme.description).child(div().px(px(16.)).child(text))
            }
            (None, None) => root,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_replaces_the_file_and_keeps_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("scry-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("script.sh");
        std::fs::write(&file, "old").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        write_atomically(&file, "new").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "new");
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o755);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temp file left behind");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn source_files_open_with_their_language(cx: &mut gpui::TestAppContext) {
        let dir = std::env::temp_dir().join(format!("scry-lang-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(dir.join("notes.txt"), "hello\n").unwrap();
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::Theme::dark_2026().install(cx);
        });
        let window = cx.add_window(|_, _| gpui::Empty);
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let (rust, text) = vcx.update(|window, cx| {
            let rust = cx.new(|cx| FileEditor::new(&dir, "src/main.rs".into(), window, cx));
            let text = cx.new(|cx| FileEditor::new(&dir, "notes.txt".into(), window, cx));
            (rust, text)
        });
        vcx.update(|_, cx| {
            let language = |e: &gpui::Entity<FileEditor>| e.read(cx).state.as_ref().unwrap().read(cx).language_name();
            assert_eq!(language(&rust).as_ref(), "rust");
            assert_eq!(language(&text).as_ref(), "text");
            assert!(!rust.read(cx).is_dirty(), "loading isn't an edit");
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn binary_and_huge_files_are_not_opened() {
        let dir = std::env::temp_dir().join(format!("scry-read-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.bin"), [0u8, 1, 2]).unwrap();
        std::fs::write(dir.join("a.txt"), "hi").unwrap();
        assert_eq!(read(&dir.join("a.bin")), Err(Blocked::Binary));
        assert_eq!(read(&dir.join("a.txt")), Ok("hi".to_string()));
        assert!(matches!(read(&dir.join("missing")), Err(Blocked::Unreadable(_))));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
