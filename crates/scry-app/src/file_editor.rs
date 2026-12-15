//! A file tab (spec 9.2): GPUI Kit's code editor on one file, with dirty
//! tracking, atomic saves and reloading when the file changes on disk.

use std::path::{Path, PathBuf};

use gpui::{
    ClipboardItem, Context, Entity, EventEmitter, Focusable, IntoElement, KeystrokeEvent, Render, Styled, Subscription,
    Window, div, prelude::*, px,
};
use gpui_kit::base::input::RopeExt as _;
use gpui_kit::component::input::{Editor, EditorState, GoToDefinition, InputEvent, Position, Redo, Undo};

use crate::actions::{AddToAgent, CancelRename, ConfirmRename, CopyLocation, FindInFile, FindNext, FindPrevious, FindReplaceInFile, RenameSymbol, TriggerSuggest};
use crate::find_bar::{FindBar, FindBarEvent, FindStatus};
use crate::completion::CompletionMenu;
use crate::text_input::TextInput;
use crate::lsp::LspManager;
use crate::native_menu::MenuEntry;
use crate::extensions::{CursorStyle, Extensions, SelectionCause, SurfaceKind};
use crate::backend::Backend;
use crate::settings::Settings;
use crate::theme::Theme;

pub enum FileEditorEvent {
    /// The unsaved-changes state flipped (the tab shows a dot).
    DirtyChanged,
    /// The user edited the text (a preview tab becomes permanent).
    Edited,
    /// A status-bar message (an extension's: yanks, `:w`, errors), and whether it's an error.
    Message(String, bool),
    /// `:q`, `:wq`: close this tab.
    Close,
    /// `:e <file>`: open another file (repo-relative or absolute).
    OpenFile(String),
    /// `:tabnext` / `:tabprev`.
    Cycle(bool),
    /// Go to definition landed in another file: open it at this 0-based line and character.
    OpenLocation { path: PathBuf, line: usize, character: usize },
    /// The Markdown preview opened or closed (the tab bar's preview button follows it).
    PreviewChanged,
    /// The file changed on disk while the tab has unsaved edits: the project asks what to do.
    DiskConflict,
    /// Add to Agent (spec 12.7): mention the file, and these lines (1-based, first and last),
    /// to the agent running in a terminal.
    AddToAgent { abs: PathBuf, lines: Option<(usize, usize)> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preview {
    Off,
    Side,
    Only,
}

/// The first and last line (0-based) a selection covers; one ending at the start of a line (a
/// drag to the line below) leaves that line out.
fn selection_rows(text: &str, range: std::ops::Range<usize>) -> (usize, usize) {
    let start = range.start.min(text.len());
    let mut end = range.end.min(text.len()).max(start);
    if end > start && text[..end].ends_with('\n') {
        end -= 1;
    }
    (text[..start].matches('\n').count(), text[..end].matches('\n').count())
}

/// `name.rs:10` or `name.rs:10-14` (1-based lines).
fn location_label(name: &str, (first, last): (usize, usize)) -> String {
    if first == last { format!("{name}:{}", first + 1) } else { format!("{name}:{}-{}", first + 1, last + 1) }
}

/// The cursor, selection and scroll of an editor (see [`FileEditor::view_state`]).
#[derive(Debug, Clone)]
pub struct ViewState {
    selection: std::ops::Range<usize>,
    reversed: bool,
    scroll: gpui::Point<gpui::Pixels>,
    /// The extension's own state (vim's mode and cursor, spec 13.3).
    ext: Option<Vec<u8>>,
}

struct HoverCard {
    blocks: Vec<crate::hover::Block>,
    /// Where the card's "Go to" links lead.
    links: Vec<crate::lsp::HoverLink>,
    anchor: gpui::Point<gpui::Pixels>,
    above: bool,
    word: std::ops::Range<usize>,
}

/// Why a file can't be shown in the editor.
use scry_core::file_ops::ReadError as Blocked;

pub struct FileEditor {
    /// Repo-relative path (for titles and the breadcrumb).
    pub path: String,
    abs: PathBuf,
    state: Option<Entity<EditorState>>,
    /// The server's diagnostics for this file, for `]d` / `[d` (spec 11.3).
    diagnostics: Vec<scry_core::lsp::lsp_types::Diagnostic>,
    /// Find / replace (spec 9.9): the widget while open, its matches (bytes), the current one,
    /// and their highlights (every match, the current one, the overview ruler).
    find: Option<Entity<FindBar>>,
    find_matches: Vec<std::ops::Range<usize>>,
    find_current: Option<usize>,
    find_marks: Option<FindMarks>,
    _find_task: Option<gpui::Task<()>>,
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
    /// The extension taking this editor's keys (vim, spec 13.3), since it was opened here.
    ext_owner: Option<usize>,
    /// This editor's surface id for extensions.
    ext_id: u64,
    /// Typing on; an extension turns it off (vim outside Insert mode).
    typing: bool,
    /// The extension's status-bar badge and command line (vim's mode).
    ext_status: Option<crate::extensions::Status>,
    /// The editor's selection (range, reversed) as the extension last set it or was told of it:
    /// any other selection was made with the mouse.
    applied_selection: Option<(std::ops::Range<usize>, bool)>,
    /// The last mouse press's click count (a triple click selects lines: Visual Line).
    click_count: usize,
    /// Where the last right-click was (window coordinates): the context menu opens there.
    right_click_at: gpui::Point<gpui::Pixels>,
    /// The right-click menu while it's open (spec 9.2).
    context_menu: Option<(Entity<gpui_kit::component::menu::PopupMenu>, gpui::Point<gpui::Pixels>, Subscription)>,
    _intercept: Option<Subscription>,
    /// The highlighter's language (`rust`…), which also picks the language server.
    pub language: Option<&'static str>,
    lsp: Option<gpui::WeakEntity<LspManager>>,
    /// Waits for a pause in typing before sending the text to the server.
    _lsp_sync: Option<gpui::Task<()>>,
    provider: Option<std::rc::Rc<crate::lsp::LspProvider>>,
    /// The rename box: its input and where the symbol starts.
    rename: Option<(Entity<TextInput>, usize)>,
    _rename_task: Option<gpui::Task<()>>,
    /// Scry's completion list (spec 11.4) and the provider behind it.
    completion: Option<CompletionMenu>,
    completer: Option<std::rc::Rc<crate::lsp::LspProvider>>,
    _completion_task: Option<gpui::Task<()>>,
    /// Scry's hover card: its blocks, where it's anchored (window coordinates), whether it opens
    /// upwards, and the word it's for.
    hover: Option<HoverCard>,
    /// A hover waiting for the mouse to rest on a word.
    _hover_task: Option<gpui::Task<()>>,
    hover_pending: Option<std::ops::Range<usize>>,
    /// Closes the card shortly after the mouse leaves its word, so there's time to reach it.
    _hover_close: Option<gpui::Task<()>>,
    /// The project's machine: file reads and writes, and (spec 9.7) the gutter's index version.
    backend: Backend,
    git_base: Option<String>,
    gutter: Option<(gpui_kit::base::input::GutterDecorationCollection, gpui_kit::base::input::OverviewRulerDecorationCollection)>,
    _gutter_task: Option<gpui::Task<()>>,
    _git_base_task: Option<gpui::Task<()>>,
    /// The file's repository and its path in it, once looked up (`Some(None)`: not in one).
    git_repo: Option<Option<(Backend, String)>>,
    /// Sends the unsaved text to the server a moment after the last edit (client-server.md 4.6).
    _buffer_sync: Option<gpui::Task<()>>,
    /// The disk check in flight (async: a round trip to the server, client-server.md 3).
    _disk_check: Option<gpui::Task<()>>,
    /// Bumped by every save and load, so a disk check that started before one is ignored.
    disk_generation: u64,
    /// Markdown preview (spec 9.6): off, beside the editor (⌘K V), or alone (⌘⇧V).
    preview: Preview,
    /// The tab's own focus (the preview alone has no editor to hold it).
    focus_handle: gpui::FocusHandle,
    /// ⌘K was the last key: a `v` now opens the side preview.
    after_cmd_k: bool,
    md_preview: crate::markdown_preview::MarkdownPreview,
    /// The editor's share of the side-by-side split, and the divider drag.
    split: f32,
    split_dragging: bool,
    split_bounds: std::rc::Rc<std::cell::Cell<gpui::Bounds<gpui::Pixels>>>,
    /// Scroll sync: both sides' top lines last frame, frames left in which a side's movement is
    /// the follower settling (not to be echoed back), and whether the text just changed.
    last_editor_line: Option<f32>,
    last_preview_line: Option<f32>,
    editor_settle: u8,
    preview_settle: u8,
    preview_text_changed: bool,
    /// The text our own last replacement produced (vim, rename, completion): its change event,
    /// which arrives after the replacement, isn't typing and doesn't open the completion list.
    own_edit: Option<String>,
}

impl EventEmitter<FileEditorEvent> for FileEditor {}

impl FileEditor {
    pub fn new(backend: Backend, path: String, lsp: Option<gpui::WeakEntity<LspManager>>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let abs = backend.root().join(&path);
        let language = scry_core::highlight::language_name(&path).unwrap_or("text");
        let path_for_language = path.clone();
        let mut this = Self { path, abs, state: None, diagnostics: Vec::new(), find: None, find_matches: Vec::new(), find_current: None, find_marks: None, _find_task: None, blocked: None, saved: String::new(), dirty: false, deleted: false, applying: false, conflict: None, ext_owner: None, ext_id: cx.entity_id().as_u64(), typing: true, ext_status: None, applied_selection: None, click_count: 0, right_click_at: Default::default(), context_menu: None, _intercept: None, language: scry_core::highlight::language_name(&path_for_language), lsp, _lsp_sync: None, provider: None, rename: None, _rename_task: None, completion: None, completer: None, _completion_task: None, own_edit: None, hover: None, _hover_task: None, hover_pending: None, _hover_close: None, backend, git_base: None, gutter: None, _gutter_task: None, _git_base_task: None, git_repo: None, _buffer_sync: None, _disk_check: None, disk_generation: 0, preview: Preview::Off, focus_handle: cx.focus_handle(), after_cmd_k: false, md_preview: crate::markdown_preview::MarkdownPreview::new(), split: 0.5, split_dragging: false, split_bounds: Default::default(), last_editor_line: None, last_preview_line: None, editor_settle: 0, preview_settle: 0, preview_text_changed: false };
        match this.backend.read_text(&this.abs) {
            Ok(text) => {
                // Unsaved text the server kept from an earlier window (client-server.md 4.6).
                let unsaved = this.backend.take_unsaved(&this.abs).filter(|u| *u != text);
                let initial = unsaved.clone().unwrap_or_else(|| text.clone());
                // VS Code's gutter: line numbers, then the git change strip, then the fold icons.
                let order = [gpui_kit::base::input::GutterColumn::FoldIcons, gpui_kit::base::input::GutterColumn::Decorations, gpui_kit::base::input::GutterColumn::LineNumbers];
                let state = cx.new(|cx| {
                    let wrap = cx.global::<Settings>().config.soft_wrap;
                    // Scry's own find widget (spec 9.9) instead of the kit's: its ⌘F reaches us.
                    let mut state = EditorState::new(window, cx).searchable(false).soft_wrap(wrap).language(language).gutter_order(order).default_value(initial);
                    // Long Markdown files keep their inline styling (see markdown_highlight).
                    if language == "markdown" {
                        state.set_highlighter_factory(crate::markdown_highlight::factory(), cx);
                    }
                    state
                });
                cx.subscribe(&state, |this, state, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) && !this.applying {
                        let dirty = state.read(cx).value().as_ref() != this.saved;
                        if dirty != this.dirty {
                            this.dirty = dirty;
                            cx.emit(FileEditorEvent::DirtyChanged);
                        }
                        cx.emit(FileEditorEvent::Edited);
                        this.sync_buffer(cx);
                        this.sync_to_server(cx);
                        this.schedule_gutter(cx);
                        this.schedule_find(cx);
                        let own = this.own_edit.take().is_some_and(|own| own.as_str() == state.read(cx).value().as_ref());
                        if !own {
                            this.after_typing(cx);
                        }
                        cx.notify();
                    }
                })
                .detach();
                this.saved = text;
                this.dirty = unsaved.is_some();
                // Keys reach the extension (vim) before the editor's own bindings (Esc, Enter, arrows…).
                let weak = cx.entity().downgrade();
                this._intercept = Some(cx.intercept_keystrokes(move |event, window, cx| {
                    if let Some(this) = weak.upgrade() {
                        this.update(cx, |this, cx| this.intercept(event, window, cx));
                    }
                }));
                // The side preview follows the editor's scrolling.
                cx.observe(&state, |this, _, cx| this.sync_preview(cx)).detach();
                // The extension hears of mouse selections (vim: Visual mode).
                cx.observe_in(&state, window, |this, state, window, cx| this.follow_mouse_selection(&state, window, cx)).detach();
                // The kit's own popup over a squiggle repeats what the hover card already says
                // (spec 11.3): close it before it's drawn.
                cx.observe(&state, |_, state, cx| {
                    if state.read(cx).diagnostic_popover().is_some() {
                        state.update(cx, |s, cx| s.clear_diagnostic_popover(cx));
                    }
                })
                .detach();
                this.state = Some(state);
                this.sync_extension(window, cx);
                let id = this.ext_id;
                cx.on_release(move |this, cx| {
                    if let Some(owner) = this.ext_owner {
                        Extensions::get(cx).borrow_mut().surface_closed(owner, id);
                    }
                })
                .detach();
                this.connect_lsp(cx);
                this.refresh_git_base(cx);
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

    /// Keeps the server's copy of the unsaved text current: sent half a second after the last
    /// edit, and cleared once the buffer is clean (client-server.md 4.6).
    fn sync_buffer(&mut self, cx: &mut Context<Self>) {
        if !self.dirty {
            self._buffer_sync = None;
            self.backend.buffer_clean(&self.abs);
            return;
        }
        self._buffer_sync = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(500)).await;
            this.update(cx, |this, cx| {
                if let Some(state) = &this.state
                    && this.dirty
                {
                    this.backend.buffer_update(&this.abs, state.read(cx).value().to_string());
                }
            })
            .ok();
        }));
    }

    /// The unsaved text, if there is any (a detaching project keeps it on the server).
    pub fn unsaved_text(&self, cx: &gpui::App) -> Option<String> {
        self.state.as_ref().filter(|_| self.dirty).map(|s| s.read(cx).value().to_string())
    }

    /// The tab is closing without saving: the server forgets its unsaved text.
    pub fn discard_unsaved(&mut self) {
        self._buffer_sync = None;
        self.backend.buffer_clean(&self.abs);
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

    // MARK: Language server

    pub fn abs_path(&self) -> &Path {
        &self.abs
    }

    /// The current text, unsaved changes included (empty for files that aren't shown).
    pub fn text(&self, cx: &gpui::App) -> String {
        self.state.as_ref().map(|s| s.read(cx).value().to_string()).unwrap_or_default()
    }

    /// Marks the buffer as having unsaved changes, without typing (tests elsewhere).
    #[cfg(test)]
    pub fn set_dirty_for_test(&mut self, dirty: bool) {
        self.dirty = dirty;
    }

    #[cfg(test)]
    pub fn rename_open(&self) -> bool {
        self.rename.is_some()
    }

    #[cfg(test)]
    pub fn state_entity(&self) -> Option<Entity<EditorState>> {
        self.state.clone()
    }

    #[cfg(test)]
    pub fn provider(&self) -> Option<std::rc::Rc<crate::lsp::LspProvider>> {
        self.provider.clone()
    }

    /// The file was renamed or moved on disk: keep the buffer and follow the new path (and its
    /// language server document).
    pub fn renamed(&mut self, path: String, cx: &mut Context<Self>) {
        if path == self.path {
            return;
        }
        let old_abs = std::mem::replace(&mut self.abs, self.backend.root().join(&path));
        self.git_repo = None;
        if self.dirty {
            self.backend.buffer_clean(&old_abs);
            self.sync_buffer(cx);
        }
        if let Some(manager) = self.lsp.as_ref().and_then(|m| m.upgrade()) {
            manager.update(cx, |manager, _| manager.close(&old_abs));
        }
        self.path = path.clone();
        self.language = scry_core::highlight::language_name(&path);
        self.provider = None;
        self.completer = None;
        // Drop the providers for the old document (they'd answer for the old path, and
        // `connect_lsp` adds a code action provider rather than replacing it); a new extension
        // also changes the highlighting.
        if let Some(state) = self.state.clone() {
            let language = self.language.unwrap_or("text");
            state.update(cx, |s, cx| {
                let lsp = s.lsp_mut();
                lsp.definition_provider = None;
                lsp.code_action_providers.clear();
                lsp.show_document = None;
                s.set_highlighter(language, cx);
            });
        }
        self.connect_lsp(cx);
        // The server now has the file's text as last saved; send any unsaved edits too.
        self.send_text(cx);
        cx.notify();
    }

    /// Opens the document on its server and plugs the providers into the editor.
    fn connect_lsp(&mut self, cx: &mut Context<Self>) {
        let (Some(manager), Some(state)) = (self.lsp.clone(), self.state.clone()) else { return };
        let Some(entity) = manager.upgrade() else { return };
        let provider = crate::lsp::providers(manager, scry_core::lsp::file_uri(&self.abs));
        // Completion everywhere (Scry's own list): the server's items, or words from the file.
        self.completer = Some(provider.clone());
        let Some(language) = self.language else { return };
        let text = self.saved.clone();
        let abs = self.abs.clone();
        entity.update(cx, |m, cx| m.open(&abs, language, text, cx));
        self.provider = Some(provider.clone());
        let weak = cx.entity().downgrade();
        state.update(cx, |s, _| {
            let lsp = s.lsp_mut();
            lsp.definition_provider = Some(provider.clone());
            lsp.code_action_providers.push(provider);
            // Definitions in other files open in a tab (same-file ones the editor handles).
            lsp.show_document = Some(std::rc::Rc::new(move |params, _window, cx| {
                let Some(path) = scry_core::lsp::uri_path(params.uri.as_str()) else { return false };
                let start = params.selection.map(|r| r.start).unwrap_or_default();
                weak.update(cx, |this, cx| {
                    if path == this.abs {
                        return false;
                    }
                    cx.emit(FileEditorEvent::OpenLocation { path, line: start.line as usize, character: start.character as usize });
                    true
                })
                .unwrap_or(false)
            }));
        });
    }

    // MARK: Rename and edits

    /// F2 / `:rename [name]`: with a name, renames right away; without, asks the server what's
    /// renamable here and opens the rename box with its name.
    pub fn start_rename(&mut self, name: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(state), Some(provider)) = (self.state.clone(), self.provider.clone()) else {
            cx.emit(FileEditorEvent::Message("No language server for this file".into(), true));
            return;
        };
        let text = state.read(cx).value().to_string();
        let offset = state.read(cx).cursor();
        if let Some(name) = name {
            self.run_rename(offset, name, cx);
            return;
        }
        let task = provider.prepare_rename(&text, offset, cx);
        self._rename_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(Some((range, name))) => {
                    // The box opens under the symbol: put the cursor at its start.
                    this.move_cursor_to(range.start, window, cx);
                    let input = cx.new(|cx| TextInput::new("New name", cx));
                    input.update(cx, |i, cx| i.set_text(name, cx));
                    input.update(cx, |i, cx| i.focus(window, cx));
                    this.rename = Some((input, range.start));
                    // The caret's position is measured while laying out; place the box again
                    // once the moved caret has been laid out.
                    cx.on_next_frame(window, |_, _, cx| cx.notify());
                    cx.notify();
                }
                Ok(None) => cx.emit(FileEditorEvent::Message("Nothing to rename here".into(), true)),
                Err(error) => cx.emit(FileEditorEvent::Message(format!("Can't rename: {error}"), true)),
            })
            .ok();
        }));
    }

    fn run_rename(&mut self, offset: usize, name: String, cx: &mut Context<Self>) {
        let (Some(state), Some(provider)) = (self.state.clone(), self.provider.clone()) else { return };
        let text = state.read(cx).value().to_string();
        let task = provider.rename(&text, offset, name, cx);
        self._rename_task = Some(cx.spawn(async move |this, cx| {
            if let Err(error) = task.await {
                this.update(cx, |_, cx| cx.emit(FileEditorEvent::Message(format!("Can't rename: {error}"), true))).ok();
            }
        }));
    }

    /// ⌥⌘C: copies `name.rs:10`, or `name.rs:10-14` for the selected lines (vim's Visual
    /// selection when there is one).
    fn on_copy_location(&mut self, _: &CopyLocation, _: &mut Window, cx: &mut Context<Self>) {
        let Some((rows, _)) = self.selected_rows(cx) else { return };
        let label = location_label(self.name(), rows);
        cx.write_to_clipboard(ClipboardItem::new_string(label.clone()));
        cx.emit(FileEditorEvent::Message(format!("Copied {label}"), false));
    }

    /// ⌥⌘K: mention the file, with the selected lines when there's a selection, to the agent
    /// running in a terminal (spec 12.7).
    fn on_add_to_agent(&mut self, _: &AddToAgent, _: &mut Window, cx: &mut Context<Self>) {
        let Some((rows, selected)) = self.selected_rows(cx) else { return };
        let lines = selected.then_some((rows.0 + 1, rows.1 + 1));
        cx.emit(FileEditorEvent::AddToAgent { abs: self.abs.clone(), lines });
    }

    /// The selected lines (0-based, first and last; vim's Visual selection is the editor's) and
    /// whether anything is selected (else it's the caret's line). A selection ending at the start
    /// of a line leaves that line out.
    fn selected_rows(&self, cx: &gpui::App) -> Option<((usize, usize), bool)> {
        let state = self.state.as_ref()?.read(cx);
        let range = state.selected_range();
        let text = state.value().to_string();
        Some((selection_rows(&text, range.clone()), !range.is_empty()))
    }

    /// The file's symbols from its language server (Quick Open's `@`).
    pub fn document_symbols(&self, cx: &mut gpui::App) -> gpui::Task<anyhow::Result<Vec<crate::lsp::DocSymbol>>> {
        let (Some(state), Some(provider)) = (self.state.as_ref(), self.provider.as_ref()) else {
            return gpui::Task::ready(Err(anyhow::anyhow!("No language server for this file")));
        };
        let text = state.read(cx).value().to_string();
        provider.document_symbols(&text, cx)
    }

    /// Puts the cursor on a byte offset with its line in the middle of the view, without taking
    /// focus (Quick Open previews symbols while its field keeps focus).
    pub fn go_to_offset(&mut self, offset: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.state.clone() else { return };
        let text = state.read(cx).value().to_string();
        let offset = offset.min(text.len());
        self.move_cursor_to(offset, window, cx);
        // Centre the line (its wrapped row); applied after the reveal the move asked for.
        let line = text[..offset].matches('\n').count();
        let (row, line_height, height) = {
            let s = state.read(cx);
            (s.display_map().buffer_line_to_display_row(line), s.line_height().unwrap_or(px(20.)), s.input_bounds().size.height)
        };
        let top = f32::from(line_height) * row as f32 - (f32::from(height) - f32::from(line_height)) / 2.;
        state.update(cx, |s, cx| s.set_scroll_y_f64(-f64::from(top.max(0.)), cx));
        cx.notify();
    }

    /// The caret's row and the editor's selection (tests elsewhere).
    #[cfg(test)]
    pub fn cursor_for_test(&self, cx: &gpui::App) -> (usize, std::ops::Range<usize>) {
        let Some(state) = self.state.as_ref().map(|s| s.read(cx)) else { return Default::default() };
        (state.text().offset_to_point(state.cursor()).row, state.selected_range())
    }

    /// Where the cursor, selection and scroll are, to come back to after a preview.
    pub fn view_state(&self, cx: &gpui::App) -> Option<ViewState> {
        let state = self.state.as_ref()?.read(cx);
        Some(ViewState {
            selection: state.selected_range(),
            reversed: state.is_selection_reversed(),
            scroll: state.scroll_offset(),
            ext: self.ext_owner.and_then(|owner| Extensions::get(cx).borrow_mut().save_state(owner, self.surface_id())),
        })
    }

    /// Back to a [`Self::view_state`].
    pub fn restore_view_state(&mut self, view: ViewState, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.state.clone() else { return };
        state.update(cx, |s, cx| s.set_selected_range_with_direction(view.selection, view.reversed, cx));
        if let Some(saved) = view.ext {
            self.with_ext(window, cx, |host, owner, id, surface| host.restore_state(owner, id, surface, &saved));
        }
        state.update(cx, |s, cx| s.set_scroll_offset(view.scroll, cx));
        cx.notify();
    }

    /// Puts the cursor (the extension's too) at a byte offset.
    fn move_cursor_to(&mut self, offset: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.state.clone() else { return };
        state.update(cx, |s, cx| s.set_selected_range(offset..offset, cx));
        self.cursor_moved(window, cx);
    }

    fn on_rename_symbol(&mut self, _: &RenameSymbol, window: &mut Window, cx: &mut Context<Self>) {
        self.start_rename(None, window, cx);
    }

    fn on_confirm_rename(&mut self, _: &ConfirmRename, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm_rename(window, cx);
    }

    fn confirm_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((input, offset)) = self.rename.take() else { return };
        let name = input.read(cx).text().trim().to_string();
        self.focus(window, cx);
        cx.notify();
        if !name.is_empty() {
            self.run_rename(offset, name, cx);
        }
    }

    fn on_cancel_rename(&mut self, _: &CancelRename, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_rename(true, window, cx);
    }

    /// Closes the rename box; back to the editor unless the user clicked somewhere else.
    fn cancel_rename(&mut self, refocus: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.rename.take().is_none() {
            return;
        }
        if refocus {
            self.focus(window, cx);
        }
        cx.notify();
    }

    /// Applies a server's text edits (positions in `encoding`) as one undo step. Returns whether
    /// anything changed.
    pub fn apply_edits(&mut self, edits: &[scry_core::lsp::lsp_types::TextEdit], encoding: scry_core::lsp::Encoding, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(state) = self.state.clone() else { return false };
        if edits.is_empty() {
            return false;
        }
        let text = state.read(cx).value().to_string();
        let mut ranges: Vec<(usize, usize, &str)> = edits
            .iter()
            .map(|e| {
                let start = scry_core::lsp::positions::offset_of(&text, e.range.start, encoding);
                let end = scry_core::lsp::positions::offset_of(&text, e.range.end, encoding).max(start);
                (start, end, e.new_text.as_str())
            })
            .collect();
        ranges.sort_by_key(|r| (r.0, r.1));
        // One replacement spanning every edit keeps it a single undo step.
        let (first, last) = (ranges[0].0, ranges.iter().map(|r| r.1).max().unwrap_or(0));
        let mut span = String::new();
        let mut at = first;
        for (start, end, new_text) in &ranges {
            if *start < at {
                continue; // overlapping edits aren't allowed by the protocol; skip
            }
            span.push_str(&text[at..*start]);
            span.push_str(new_text);
            at = *end;
        }
        span.push_str(&text[at..last]);
        let caret = state.read(cx).cursor();
        self.replace(first..last, span, window, cx);
        // Keep the cursor near where it was.
        let caret = caret.min(state.read(cx).text().len());
        state.update(cx, |s, cx| s.set_selected_range(caret..caret, cx));
        self.cursor_moved(window, cx);
        true
    }

    /// Sends the text to the server after a short pause in typing (full sync).
    fn sync_to_server(&mut self, cx: &mut Context<Self>) {
        if self.language.is_none() || self.lsp.is_none() {
            return;
        }
        self._lsp_sync = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(150)).await;
            this.update(cx, |this, cx| this.send_text(cx)).ok();
        }));
    }

    fn send_text(&mut self, cx: &mut Context<Self>) {
        let (Some(state), Some(manager)) = (self.state.clone(), self.lsp.as_ref().and_then(|m| m.upgrade())) else { return };
        let text = state.read(cx).value().to_string();
        let abs = self.abs.clone();
        manager.update(cx, |m, _| m.change(&abs, text));
    }

    /// Diagnostics from the server, shown as squiggles.
    pub fn set_diagnostics(&mut self, diagnostics: &[scry_core::lsp::lsp_types::Diagnostic], cx: &mut Context<Self>) {
        self.diagnostics = diagnostics.to_vec();
        let Some(state) = self.state.clone() else { return };
        state.update(cx, |s, cx| {
            if let Some(set) = s.diagnostics_mut() {
                set.clear();
                set.extend(diagnostics.iter().cloned());
            }
            cx.notify();
        });
    }

    /// `]d` / `[d`, F8 / ⇧F8 (spec 11.3): `count` diagnostics on from the cursor, wrapping around
    /// the file. False when the file has none.
    pub fn go_to_diagnostic(&mut self, forward: bool, count: usize, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some((line, column)) = self.cursor(cx) else { return false };
        let starts: Vec<(u32, u32)> = self.diagnostics.iter().map(|d| (d.range.start.line, d.range.start.character)).collect();
        let Some((line, character)) = next_diagnostic(&starts, ((line - 1) as u32, (column - 1) as u32), forward, count) else { return false };
        self.go_to(line as usize, character as usize, window, cx);
        true
    }

    // MARK: Search (spec 6.8)

    /// The selected text when it's on one line (⇧⌘F's query), not vim's block cursor.
    pub fn selected_line_text(&self, cx: &gpui::App) -> Option<String> {
        let state = self.state.as_ref()?.read(cx);
        let text = state.value();
        let range = state.selected_range();
        let block_cursor = !self.typing && text[range.clone()].chars().count() <= 1;
        let selected = &text[range];
        (!block_cursor && !selected.is_empty() && !selected.contains('\n')).then(|| selected.to_string())
    }

    /// Selects a byte range and scrolls to it (a Search result); vim gets the cursor at its start.
    pub fn select_range(&mut self, range: std::ops::Range<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.state.clone() else { return };
        self.go_to_offset(range.start, window, cx);
        if self.ext_owner.is_none() || self.typing {
            state.update(cx, |s, cx| s.set_selected_range(range, cx));
        }
    }

    /// Replace All from the Search view in this open file: the matches at `ranges` that still
    /// match, as one undo step, left unsaved. How many were replaced.
    pub fn replace_matches(&mut self, query: &scry_core::search::Query, ranges: &[std::ops::Range<usize>], replacement: &str, window: &mut Window, cx: &mut Context<Self>) -> usize {
        let (Some(state), Ok(re)) = (self.state.clone(), query.compile()) else { return 0 };
        let (Some(first), Some(last)) = (ranges.iter().map(|r| r.start).min(), ranges.iter().map(|r| r.end).max()) else { return 0 };
        let text = state.read(cx).value().to_string();
        if last > text.len() {
            return 0;
        }
        let (new_text, count) = scry_core::search::replace_in_text(&re, &text, ranges, replacement, query.regex);
        if count > 0 {
            let span = new_text[first..new_text.len() - (text.len() - last)].to_string();
            let caret = state.read(cx).cursor().min(first);
            self.replace(first..last, span, window, cx);
            state.update(cx, |s, cx| s.set_selected_range(caret..caret, cx));
            self.cursor_moved(window, cx);
        }
        count
    }

    // MARK: Find and replace (spec 9.9)

    /// ⌘F / ⌥⌘F: opens the find widget (or focuses it), with the selection or the word under the
    /// cursor as the query.
    pub fn open_find(&mut self, replace: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.state.clone() else { return };
        let seed = {
            let s = state.read(cx);
            let text = s.value();
            let selected = s.selected_range();
            // A selection on one line, except vim's block cursor (one character outside Insert mode).
            let selection = (self.typing || selected.len() > text[selected.clone()].chars().next().map_or(0, char::len_utf8))
                .then(|| &text[selected.clone()])
                .filter(|t| !t.is_empty() && !t.contains('\n'));
            selection.map(str::to_string).or_else(|| crate::lsp::word_at(&text, selected.start).map(|r| text[r].to_string())).filter(|t| !t.is_empty())
        };
        let bar = match &self.find {
            Some(bar) => bar.clone(),
            None => {
                let bar = cx.new(FindBar::new);
                cx.subscribe_in(&bar, window, |this, _, event: &FindBarEvent, window, cx| this.on_find_event(*event, window, cx)).detach();
                self.find = Some(bar.clone());
                bar
            }
        };
        bar.update(cx, |bar, cx| bar.open(seed, replace, window, cx));
        self.refresh_find(true, window, cx);
        cx.notify();
    }

    /// "3 of 12" for the status bar while the widget is open (spec 4.8).
    pub fn find_label(&self, cx: &gpui::App) -> Option<String> {
        let bar = self.find.as_ref()?.read(cx);
        match bar.status() {
            FindStatus::Matches { total, .. } if *total > 0 => Some(bar.status().label()),
            _ => None,
        }
    }

    fn on_find_event(&mut self, event: FindBarEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            FindBarEvent::Changed => self.refresh_find(true, window, cx),
            FindBarEvent::Next => self.find_step(true, window, cx),
            FindBarEvent::Previous => self.find_step(false, window, cx),
            FindBarEvent::SelectAll => self.select_all_matches(window, cx),
            FindBarEvent::ReplaceOne => self.replace_match(window, cx),
            FindBarEvent::ReplaceAll => self.replace_all_matches(window, cx),
            FindBarEvent::Close => self.close_find(window, cx),
        }
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find = None;
        self.find_matches.clear();
        self.find_current = None;
        self._find_task = None;
        self.update_find_marks(cx);
        self.focus(window, cx);
        cx.notify();
    }

    /// The text changed: find again a moment later, keeping the current match's place.
    fn schedule_find(&mut self, cx: &mut Context<Self>) {
        if self.find.is_none() {
            return;
        }
        self._find_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(100)).await;
            this.update(cx, |this, cx| this.refresh_find_quietly(cx)).ok();
        }));
    }

    /// The matches for the widget's query, without moving to one.
    fn refresh_find_quietly(&mut self, cx: &mut Context<Self>) {
        let (Some(state), Some(bar)) = (self.state.clone(), self.find.clone()) else { return };
        let query = bar.read(cx).query(cx);
        let status = if query.is_empty() {
            self.find_matches.clear();
            FindStatus::Empty
        } else {
            match query.compile() {
                Err(error) => {
                    self.find_matches.clear();
                    FindStatus::Error(error)
                }
                Ok(re) => {
                    let text = state.read(cx).value().to_string();
                    let mut matches = scry_core::search::find_in_text(&re, &text, MAX_FIND + 1);
                    let capped = matches.len() > MAX_FIND;
                    matches.truncate(MAX_FIND);
                    self.find_matches = matches;
                    FindStatus::Matches { current: None, total: self.find_matches.len(), capped }
                }
            }
        };
        self.find_current = self.find_current.filter(|_| !self.find_matches.is_empty()).map(|i| i.min(self.find_matches.len() - 1));
        let status = match status {
            FindStatus::Matches { total, capped, .. } => FindStatus::Matches { current: self.find_current, total, capped },
            other => other,
        };
        bar.update(cx, |bar, cx| bar.set_status(status, cx));
        self.update_find_marks(cx);
        cx.notify();
    }

    /// The query changed (or the widget opened): find, and show the first match from the cursor.
    fn refresh_find(&mut self, reveal: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.state.clone() else { return };
        self.refresh_find_quietly(cx);
        let caret = state.read(cx).selected_range().start;
        self.find_current = (!self.find_matches.is_empty()).then(|| self.find_matches.iter().position(|r| r.start >= caret).unwrap_or(0));
        if reveal && let Some(index) = self.find_current {
            self.reveal_match(index, window, cx);
        } else {
            self.after_current_changed(cx);
        }
    }

    /// Enter / ⇧Enter, F3, ⌘G: the match after (before) the cursor, wrapping.
    fn find_step(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.state.clone() else { return };
        if self.find_matches.is_empty() {
            return;
        }
        let at = state.read(cx).selected_range().start;
        let n = self.find_matches.len();
        let index = if forward {
            self.find_matches.iter().position(|r| r.start > at).unwrap_or(0)
        } else {
            self.find_matches.iter().rposition(|r| r.start < at).unwrap_or(n - 1)
        };
        self.reveal_match(index, window, cx);
    }

    /// Makes a match the current one: selected (vim: the cursor at its start), scrolled into view.
    fn reveal_match(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(state), Some(range)) = (self.state.clone(), self.find_matches.get(index).cloned()) else { return };
        self.find_current = Some(index);
        let vim = self.ext_owner.is_some() && !self.typing;
        state.update(cx, |s, cx| s.set_selected_range(if vim { range.start..range.start } else { range.clone() }, cx));
        self.cursor_moved(window, cx);
        // Centre it when it's off screen.
        let (row, line_height, height, scroll) = {
            let s = state.read(cx);
            let text = s.value();
            let line = text[..range.start.min(text.len())].matches('\n').count();
            (s.display_map().buffer_line_to_display_row(line), f32::from(s.line_height().unwrap_or(px(20.))), f32::from(s.input_bounds().size.height), -s.scroll_y_f64() as f32)
        };
        let y = line_height * row as f32;
        if height > 0. && (y < scroll || y + line_height > scroll + height) {
            let top = (y - (height - line_height) / 2.).max(0.);
            state.update(cx, |s, cx| s.set_scroll_y_f64(-f64::from(top), cx));
        }
        self.after_current_changed(cx);
    }

    fn after_current_changed(&mut self, cx: &mut Context<Self>) {
        if let Some(bar) = self.find.clone() {
            let (current, total) = (self.find_current, self.find_matches.len());
            bar.update(cx, |bar, cx| {
                if let FindStatus::Matches { capped, .. } = *bar.status() {
                    bar.set_status(FindStatus::Matches { current, total, capped }, cx);
                }
            });
        }
        self.update_find_marks(cx);
        cx.notify();
    }

    /// Paints the matches: all faintly, the current one strongly, each on the overview ruler.
    fn update_find_marks(&mut self, cx: &mut Context<Self>) {
        use gpui_kit::base::input::{OverviewRulerDecoration, OverviewRulerLane, RangeDecoration, RangeDecorationStyle};
        let Some(state) = self.state.clone() else { return };
        if self.find_marks.is_none() {
            if self.find_matches.is_empty() {
                return;
            }
            self.find_marks = Some(state.update(cx, |s, cx| FindMarks {
                all: s.create_range_decorations_collection(Vec::new(), cx),
                current: s.create_range_decorations_collection(Vec::new(), cx),
                ruler: s.create_overview_ruler_decorations_collection(Vec::new(), cx),
            }));
        }
        let theme = Theme::get(cx);
        let (all_color, current_color) = (gpui::Hsla::from(theme.find_match_bg), gpui::Hsla::from(theme.find_match_current_bg));
        let current = self.find_current;
        let fill = |range: &std::ops::Range<usize>, color| RangeDecoration::new(range.clone()).with_style(RangeDecorationStyle::Fill).with_color(color);
        let all: Vec<_> = self.find_matches.iter().enumerate().filter(|(i, _)| Some(*i) != current).map(|(_, r)| fill(r, all_color)).collect();
        let now: Vec<_> = current.and_then(|i| self.find_matches.get(i)).map(|r| fill(r, current_color)).into_iter().collect();
        let ruler: Vec<_> = self.find_matches.iter().map(|r| OverviewRulerDecoration::new(r.clone()).with_lane(OverviewRulerLane::Center).with_color(current_color)).collect();
        let marks = self.find_marks.as_ref().expect("made above");
        marks.all.set(all, cx);
        marks.current.set(now, cx);
        marks.ruler.set(ruler, cx);
    }

    /// The replacement for the matches at `ranges` (expanded with a regular expression): the new
    /// text from the first to the last, as one edit.
    fn replaced_span(&self, ranges: &[std::ops::Range<usize>], cx: &gpui::App) -> Option<(std::ops::Range<usize>, String, usize)> {
        let (state, bar) = (self.state.as_ref()?, self.find.as_ref()?);
        let (first, last) = (ranges.first()?.start, ranges.last()?.end);
        let bar = bar.read(cx);
        let query = bar.query(cx);
        let re = query.compile().ok()?;
        let text = state.read(cx).value().to_string();
        let (new_text, count) = scry_core::search::replace_in_text(&re, &text, ranges, &bar.replacement(cx), query.regex);
        if count == 0 {
            return None;
        }
        let span = new_text[first..new_text.len() - (text.len() - last)].to_string();
        Some((first..last, span, count))
    }

    /// Enter in the replace field: the current match, then on to the next.
    fn replace_match(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.find_current else {
            self.find_step(true, window, cx);
            return;
        };
        let Some(range) = self.find_matches.get(index).cloned() else { return };
        let Some((span_range, span, _)) = self.replaced_span(std::slice::from_ref(&range), cx) else { return };
        let after = span_range.start + span.len();
        self.replace(span_range, span, window, cx);
        self.refresh_find_quietly(cx);
        if let Some(next) = self.find_matches.iter().position(|r| r.start >= after).or((!self.find_matches.is_empty()).then_some(0)) {
            self.reveal_match(next, window, cx);
        } else {
            self.find_current = None;
            self.after_current_changed(cx);
        }
    }

    /// ⌘Enter: every match (not only the first 10,000 shown), as one undo step.
    fn replace_all_matches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(state), Some(bar)) = (self.state.clone(), self.find.clone()) else { return };
        let Ok(re) = bar.read(cx).query(cx).compile() else { return };
        let all = scry_core::search::find_in_text(&re, &state.read(cx).value(), usize::MAX);
        let Some((range, span, count)) = self.replaced_span(&all, cx) else { return };
        self.replace(range.clone(), span, window, cx);
        state.update(cx, |s, cx| s.set_selected_range(range.start..range.start, cx));
        self.cursor_moved(window, cx);
        self.refresh_find_quietly(cx);
        cx.emit(FileEditorEvent::Message(format!("Replaced {count} {}", if count == 1 { "occurrence" } else { "occurrences" }), false));
    }

    /// ⌥Enter: a cursor on every match.
    fn select_all_matches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.state.clone() else { return };
        let Some((first, rest)) = self.find_matches.split_first() else { return };
        let (first, rest) = (first.clone(), rest.to_vec());
        state.update(cx, |s, cx| {
            s.set_selected_range(first, cx);
            for range in rest {
                s.add_selection(range, cx);
            }
        });
        self.focus(window, cx);
        cx.notify();
    }

    fn on_find_in_file(&mut self, _: &FindInFile, window: &mut Window, cx: &mut Context<Self>) {
        self.open_find(false, window, cx);
    }
    fn on_find_replace_in_file(&mut self, _: &FindReplaceInFile, window: &mut Window, cx: &mut Context<Self>) {
        self.open_find(true, window, cx);
    }
    /// F3 / ⌘G in the editor: the next match, opening the widget when it's closed.
    fn on_find_next(&mut self, _: &FindNext, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.is_none() {
            self.open_find(false, window, cx);
        } else {
            self.find_step(true, window, cx);
        }
    }
    fn on_find_previous(&mut self, _: &FindPrevious, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.is_none() {
            self.open_find(false, window, cx);
        } else {
            self.find_step(false, window, cx);
        }
    }

    /// Moves the cursor to a 0-based line and character (a definition in this file).
    pub fn go_to(&mut self, line: usize, character: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(state) = self.state.clone() {
            state.update(cx, |s, cx| s.set_cursor_position(Position::new(line as u32, character as u32), window, cx));
            self.cursor_moved(window, cx);
        }
    }

    // MARK: Extensions (spec 13.3)

    /// The extension's status-bar badge and command line (vim's mode), while it has the keys.
    pub fn ext_status(&self) -> Option<&crate::extensions::Status> {
        self.ext_owner.and(self.ext_status.as_ref())
    }

    /// The settings changed: soft wrap, and the extension may have been turned on or off.
    pub fn settings_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.state.clone() else { return };
        let wrap = cx.global::<Settings>().config.soft_wrap;
        state.update(cx, |s, cx| s.set_soft_wrap(wrap, window, cx));
        self.sync_extension(window, cx);
        cx.notify();
    }

    fn surface_id(&self) -> u64 {
        self.ext_id
    }

    /// Gives this editor's keys to the extension that takes them now (or back to the editor, when
    /// none does or the one it had stopped).
    fn sync_extension(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let owner = Extensions::owner(SurfaceKind::FileEditor, cx);
        if owner == self.ext_owner || self.state.is_none() {
            return;
        }
        if let Some(old) = self.ext_owner.take() {
            Extensions::get(cx).borrow_mut().surface_closed(old, self.surface_id());
            self.release_extension(cx);
        }
        if let Some(owner) = owner {
            self.ext_owner = Some(owner);
            self.with_ext(window, cx, |host, owner, id, surface| host.surface_opened(owner, id, surface));
        }
        cx.notify();
    }

    /// No extension has the keys any more: typing on, a plain caret, no badge.
    fn release_extension(&mut self, cx: &mut Context<Self>) {
        self.ext_owner = None;
        self.ext_status = None;
        self.typing = true;
        self.applied_selection = None;
        if let Some(state) = self.state.clone() {
            state.update(cx, |s, cx| {
                s.set_readonly(false, cx);
                let caret = s.cursor();
                s.set_selected_range(caret..caret, cx);
            });
        }
    }

    /// Calls the extension with this editor as its surface, then runs the commands it asked for.
    /// `None` when no extension has the keys, or it stopped (then the keys come back).
    fn with_ext<R>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        call: impl FnOnce(&mut crate::extensions::Host, usize, u64, &mut dyn scry_ext::Surface) -> Option<scry_ext::Outcome<R>>,
    ) -> Option<R> {
        let owner = self.ext_owner?;
        let state = self.state.clone()?;
        let id = self.surface_id();
        let host = Extensions::get(cx);
        let outcome = {
            let mut surface = EditorSurface { editor: self, state, window, cx };
            let mut host = host.borrow_mut();
            call(&mut host, owner, id, &mut surface)
        };
        for note in Extensions::take_notes(cx) {
            cx.emit(FileEditorEvent::Message(note, true));
        }
        let Some(outcome) = outcome else {
            self.release_extension(cx);
            return None;
        };
        for command in outcome.commands {
            self.run_command(command, window, cx);
        }
        Some(outcome.value)
    }

    /// Scry moved the caret (go to definition, an LSP edit, undo): the extension follows.
    fn cursor_moved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.typing {
            self.with_ext(window, cx, |host, owner, id, surface| host.selection_changed(owner, id, surface, SelectionCause::Moved));
        }
    }

    /// Shows an extension's selections: an empty list is just the caret (a block cursor is the
    /// character under it, selected).
    fn show_selections(&mut self, selections: Vec<scry_ext::Selection>, caret: scry_ext::Position, style: CursorStyle, cx: &mut Context<Self>) {
        let Some(state) = self.state.clone() else { return };
        state.update(cx, |s, cx| {
            let offset = |text: &gpui_kit::base::input::Rope, p: scry_ext::Position| {
                let row = p.row.min(text.lines_len().saturating_sub(1));
                text.line_start_offset(row) + p.col.min(text.line_len(row))
            };
            let text = s.text().clone();
            match selections.split_first() {
                None => {
                    let at = offset(&text, caret);
                    let line = text.slice_line(caret.row.min(text.lines_len().saturating_sub(1)));
                    let under = line.chars_at(caret.col.min(line.len())).next().filter(|c| *c != '\r' && *c != '\n');
                    match (style, under) {
                        (CursorStyle::Block | CursorStyle::Underline, Some(c)) => {
                            s.set_selected_range_with_direction(at..at + c.len_utf8(), true, cx)
                        }
                        _ => s.set_selected_range(at..at, cx),
                    }
                }
                Some((first, rest)) => {
                    s.set_selected_range_with_direction(offset(&text, first.start)..offset(&text, first.end), first.reversed, cx);
                    for other in rest {
                        s.add_selection(offset(&text, other.start)..offset(&text, other.end), cx);
                    }
                }
            }
        });
        self.applied_selection = Some((state.read(cx).selected_range(), state.read(cx).is_selection_reversed()));
    }

    /// A command an extension asked for (spec 13.5): this editor's own, else the app's.
    fn run_command(&mut self, command: crate::extensions::Command, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.state.clone() else { return };
        match command.id.as_str() {
            "editor.save" => match self.save(cx) {
                Ok(()) => {
                    cx.emit(FileEditorEvent::Message(format!("Saved {}", self.name()), false));
                    if command.args.first().is_some_and(|a| a == "close") {
                        cx.emit(FileEditorEvent::Close);
                    }
                }
                Err(error) => cx.emit(FileEditorEvent::Message(error, true)),
            },
            // `:e` alone reloads the file, unless there are unsaved changes.
            "editor.reload" => {
                if self.dirty {
                    cx.emit(FileEditorEvent::Message("No write since last change (:w first)".into(), true));
                } else {
                    self.reload(window, cx);
                }
            }
            "editor.open-file" => {
                if let Some(path) = command.args.first() {
                    cx.emit(FileEditorEvent::OpenFile(path.clone()));
                }
            }
            "editor.go-to-definition" => window.dispatch_action(Box::new(GoToDefinition), cx),
            "editor.next-diagnostic" | "editor.previous-diagnostic" => {
                if !self.go_to_diagnostic(command.id == "editor.next-diagnostic", command.count(), window, cx) {
                    cx.emit(FileEditorEvent::Message("No diagnostics in this file".into(), false));
                }
            }
            "editor.hover" => self.hover_at_cursor(window, cx),
            "editor.rename" => self.start_rename(command.args.first().cloned(), window, cx),
            "editor.code-actions" => window.dispatch_action(Box::new(gpui_kit::component::input::ToggleCodeActions), cx),
            "editor.undo" | "editor.redo" => {
                let undo = command.id == "editor.undo";
                // The editor only undoes while editable; switch back once the actions ran.
                state.update(cx, |s, cx| s.set_readonly(false, cx));
                for _ in 0..command.count() {
                    if undo {
                        window.dispatch_action(Box::new(Undo), cx);
                    } else {
                        window.dispatch_action(Box::new(Redo), cx);
                    }
                }
                let weak = cx.entity().downgrade();
                window.defer(cx, move |window, cx| {
                    weak.update(cx, |this, cx| this.after_history(window, cx)).ok();
                });
            }
            "surface.close" => cx.emit(FileEditorEvent::Close),
            // `:N`: the line's first non-blank character.
            "surface.go-to-line" => {
                let line = command.count();
                let text = state.read(cx).text().clone();
                let row = (line - 1).min(text.lines_len().saturating_sub(1));
                let indent = text.slice_line(row).chars().take_while(|c| c.is_whitespace()).map(char::len_utf8).sum::<usize>();
                self.move_cursor_to(text.line_start_offset(row) + indent, window, cx);
            }
            "tab.next" => cx.emit(FileEditorEvent::Cycle(true)),
            "tab.previous" => cx.emit(FileEditorEvent::Cycle(false)),
            _ => match crate::extensions::global_action(&command) {
                Some(action) => window.dispatch_action(action, cx),
                None => cx.emit(FileEditorEvent::Message(format!("Not a command: {}", command.id), true)),
            },
        }
    }

    /// Every keystroke while this editor has focus, before the editor sees it.
    fn intercept(&mut self, event: &KeystrokeEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Markdown preview keys, before vim (so the `v` of ⌘K V isn't Visual mode).
        if self.language == Some("markdown") && self.focus_handle.contains_focused(window, cx) {
            let keystroke = &event.keystroke;
            let m = &keystroke.modifiers;
            let key = keystroke.key.to_ascii_lowercase();
            if std::mem::take(&mut self.after_cmd_k) && key == "v" && !m.modified() {
                cx.stop_propagation();
                self.toggle_preview(Preview::Side, window, cx);
                return;
            }
            if m.platform && !m.control && !m.alt {
                if key == "k" && !m.shift {
                    self.after_cmd_k = true;
                    cx.stop_propagation();
                    return;
                }
                if key == "v" && m.shift {
                    cx.stop_propagation();
                    self.toggle_preview(Preview::Only, window, cx);
                    return;
                }
            }
        }
        // The completion list takes its keys first (the editor still gets typing).
        if self.completion.as_ref().is_some_and(|m| !m.is_empty())
            && self.state.as_ref().is_some_and(|s| s.read(cx).focus_handle(cx).is_focused(window))
        {
            let keystroke = &event.keystroke;
            let ctrl = keystroke.modifiers.control && !keystroke.modifiers.platform;
            let plain = !keystroke.modifiers.modified();
            let handled = match (keystroke.key.as_str(), plain, ctrl) {
                ("up", true, _) | ("p", _, true) => {
                    self.completion.as_mut().unwrap().move_selection(-1);
                    true
                }
                ("down", true, _) | ("n", _, true) => {
                    self.completion.as_mut().unwrap().move_selection(1);
                    true
                }
                ("pageup", true, _) => {
                    self.completion.as_mut().unwrap().page(false);
                    true
                }
                ("pagedown", true, _) => {
                    self.completion.as_mut().unwrap().page(true);
                    true
                }
                ("enter" | "tab", true, _) => {
                    let selected = self.completion.as_ref().unwrap().selected;
                    self.accept_completion(selected, window, cx);
                    true
                }
                // The first Esc closes the list; the next one is vim's.
                ("escape", true, _) => {
                    self.completion = None;
                    true
                }
                ("left" | "right" | "home" | "end", _, _) => {
                    self.completion = None;
                    false
                }
                _ => false,
            };
            if handled {
                cx.stop_propagation();
                cx.notify();
                return;
            }
        }
        // Esc closes the hover card first.
        if self.hover.is_some() && event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() {
            self.hover = None;
            cx.stop_propagation();
            cx.notify();
            return;
        }
        // The rename box takes Enter and Esc first, whatever else would handle them.
        if self.rename.is_some() && !event.keystroke.modifiers.modified() {
            match event.keystroke.key.as_str() {
                "escape" => {
                    cx.stop_propagation();
                    self.cancel_rename(true, window, cx);
                    return;
                }
                "enter" => {
                    cx.stop_propagation();
                    self.confirm_rename(window, cx);
                    return;
                }
                _ => {}
            }
        }
        let Some(state) = self.state.clone() else { return };
        if !state.read(cx).focus_handle(cx).is_focused(window) {
            return;
        }
        // ⌘ shortcuts (save, close, copy…) stay the app's.
        if event.keystroke.modifiers.platform {
            return;
        }
        self.sync_extension(window, cx);
        let key = crate::extensions::key_event(&event.keystroke);
        // A key the extension doesn't use (typing in Insert mode) goes on to the editor.
        if self.with_ext(window, cx, |host, owner, id, surface| host.key(owner, id, surface, &key)) == Some(true) {
            cx.stop_propagation();
            cx.notify();
        }
    }

    /// Replaces a byte range as one undo step.
    fn replace(&mut self, range: std::ops::Range<usize>, text: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(state) = self.state.clone() {
            state.update(cx, |s, cx| {
                s.set_selected_range(range, cx);
                s.replace(text, window, cx);
            });
            self.own_edit = Some(state.read(cx).value().to_string());
        }
    }

    // MARK: Hover

    /// The mouse moved over the editor: after it rests on a word, ask for its hover.
    fn on_editor_mouse_move(&mut self, event: &gpui::MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(state), Some(provider)) = (self.state.clone(), self.provider.clone()) else { return };
        let word = match state.read(cx).hit_test(event.position) {
            Some(gpui_kit::base::input::InputHit { area: gpui_kit::base::input::InputHitArea::Text { offset, .. }, .. }) => {
                let text = state.read(cx).value();
                // Over a word (not past the end of a line).
                text[offset.min(text.len())..].chars().next().filter(|c| c.is_alphanumeric() || *c == '_').and_then(|_| crate::lsp::word_at(&text, offset))
            }
            _ => None,
        };
        let Some(word) = word else {
            self.hover_pending = None;
            self._hover_task = None;
            self.close_hover_soon(cx);
            return;
        };
        if self.hover.as_ref().is_some_and(|h| h.word == word) {
            self._hover_close = None; // back on the word
            return;
        }
        if self.hover_pending.as_ref() == Some(&word) {
            return;
        }
        self.close_hover_soon(cx);
        // VS Code's card opens above the line, below it near the top of the window. It touches the
        // word's line (overlapping it by a pixel), so the mouse can move straight onto it.
        let line_height = state.read(cx).prepaint_caret_geometry().map_or(px(20.), |g| g.line_height());
        let bounds = state.read(cx).range_to_bounds(&word).unwrap_or_else(|| {
            gpui::Bounds::new(gpui::point(event.position.x, event.position.y - line_height / 2.), gpui::size(px(0.), line_height))
        });
        let above = bounds.top() > px(260.);
        let anchor = if above { gpui::point(bounds.left(), bounds.top() + px(1.)) } else { gpui::point(bounds.left(), bounds.bottom() - px(1.)) };
        self.hover_pending = Some(word.clone());
        let _ = (provider, window);
        self._hover_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(350)).await;
            this.update(cx, |this, cx| this.request_hover(word, anchor, above, cx)).ok();
        }));
    }

    /// Closes the hover card after a moment, unless the mouse reaches the card (or its word) first.
    fn close_hover_soon(&mut self, cx: &mut Context<Self>) {
        if self.hover.is_none() || self._hover_close.is_some() {
            return;
        }
        self._hover_close = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
            this.update(cx, |this, cx| {
                this._hover_close = None;
                if this.hover.take().is_some() {
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// A hover card's "Go to" link: this file moves the cursor, others open in a tab.
    fn follow_hover_link(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(link) = self.hover.take().and_then(|h| h.links.get(index).cloned()) else { return };
        let Some(path) = scry_core::lsp::uri_path(link.location.uri.as_str()) else { return };
        let start = link.location.range.start;
        if path == self.abs {
            self.go_to(start.line as usize, start.character as usize, window, cx);
            if let Some(state) = &self.state {
                state.update(cx, |s, cx| s.focus(window, cx));
            }
        } else {
            cx.emit(FileEditorEvent::OpenLocation { path, line: start.line as usize, character: start.character as usize });
        }
        cx.notify();
    }

    /// `K`: the hover card for the word at the cursor.
    fn hover_at_cursor(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.state.clone() else { return };
        let text = state.read(cx).value().to_string();
        let caret = state.read(cx).cursor().min(text.len());
        let Some(word) = crate::lsp::word_at(&text, caret) else { return };
        let Some(geometry) = state.read(cx).prepaint_caret_geometry() else { return };
        let caret_box = geometry.cursor_bounds();
        let top = caret_box.origin.y + geometry.scroll_offset().y;
        let above = top > px(260.);
        let anchor = if above { gpui::point(caret_box.origin.x, top - px(2.)) } else { gpui::point(caret_box.origin.x, top + geometry.line_height() + px(2.)) };
        self.request_hover(word, anchor, above, cx);
    }

    /// Asks the server about a word, then shows its hover (with any diagnostics there first).
    fn request_hover(&mut self, word: std::ops::Range<usize>, anchor: gpui::Point<gpui::Pixels>, above: bool, cx: &mut Context<Self>) {
        let (Some(state), Some(provider)) = (self.state.clone(), self.provider.clone()) else { return };
        let text = state.read(cx).value().to_string();
        let offset = word.start;
        let diagnostics = self
            .lsp
            .as_ref()
            .and_then(|m| m.upgrade())
            .map(|m| m.read(cx).diagnostics_at(&scry_core::lsp::file_uri(&self.abs), &text, offset))
            .unwrap_or_default();
        let task = provider.hover_at(&gpui_kit::base::input::Rope::from(text.as_str()), offset, cx);
        self._hover_task = Some(cx.spawn(async move |this, cx| {
            let hover = task.await.ok().flatten();
            this.update(cx, |this, cx| {
                if this.hover_pending.as_ref().is_some_and(|pending| *pending != word) {
                    return; // the mouse moved on
                }
                this.hover_pending = None;
                let mut markdown = diagnostics
                    .iter()
                    .map(|d| {
                        let source = d.source.as_deref().map(|s| format!(" ({s})")).unwrap_or_default();
                        format!("{}{source}", d.message)
                    })
                    .collect::<Vec<_>>()
                    .join("\n\n");
                let mut links = Vec::new();
                if let Some((hover, hover_links)) = hover {
                    if !markdown.is_empty() {
                        markdown.push_str("\n\n---\n\n");
                    }
                    markdown.push_str(&crate::hover::markdown_of(&hover));
                    links = hover_links;
                }
                let mut blocks = crate::hover::parse(&markdown);
                if !links.is_empty() && !blocks.is_empty() {
                    blocks.push(crate::hover::Block::Rule);
                    blocks.push(crate::hover::Block::Actions(links.iter().map(|l| l.title.clone()).collect()));
                }
                this._hover_close = None;
                this.hover = (!blocks.is_empty()).then(|| HoverCard { blocks, links, anchor, above, word });
                cx.notify();
            })
            .ok();
        }));
    }

    // MARK: Completion

    /// Typing changed the text: open, refilter or close the completion list.
    fn after_typing(&mut self, cx: &mut Context<Self>) {
        self.hover = None;
        let (Some(state), Some(completer)) = (self.state.clone(), self.completer.clone()) else { return };
        // Only while typing: Insert mode in vim (the editor is read-only otherwise).
        if !self.typing {
            self.completion = None;
            return;
        }
        let text = state.read(cx).value().to_string();
        let caret = state.read(cx).cursor().min(text.len());
        let query = crate::lsp::word_before(&text, caret).to_string();
        let before = text[..caret].chars().last();
        match before {
            Some(c) if c.is_alphanumeric() || c == '_' => {
                let start = caret - query.len();
                match &mut self.completion {
                    // Still the same word: refilter now, ask the server for fresh items too.
                    Some(menu) if menu.start == start => menu.update(None, &query),
                    _ => self.completion = Some(CompletionMenu::new(start, query.clone())),
                }
                self.request_completions(text, caret, false, cx);
            }
            Some(c) if completer.is_trigger_character(c, cx) => {
                self.completion = Some(CompletionMenu::new(caret, String::new()));
                self.request_completions(text, caret, true, cx);
            }
            _ => self.completion = None,
        }
    }

    /// ⌃Space: the list for the word at the cursor (or an empty word).
    fn on_trigger_suggest(&mut self, _: &TriggerSuggest, _: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.state.clone() else { return };
        let text = state.read(cx).value().to_string();
        let caret = state.read(cx).cursor().min(text.len());
        let query = crate::lsp::word_before(&text, caret).to_string();
        self.completion = Some(CompletionMenu::new(caret - query.len(), query));
        self.request_completions(text, caret, false, cx);
        cx.notify();
    }

    fn request_completions(&mut self, text: String, caret: usize, trigger_character: bool, cx: &mut Context<Self>) {
        let Some(completer) = self.completer.clone() else { return };
        let context: scry_core::lsp::lsp_types::CompletionContext = serde_json::from_value(if trigger_character {
            serde_json::json!({ "triggerKind": 2, "triggerCharacter": text[..caret].chars().last().map(String::from) })
        } else {
            serde_json::json!({ "triggerKind": 1 })
        })
        .expect("valid completion context");
        let task = completer.complete(&gpui_kit::base::input::Rope::from(text.as_str()), caret, context, cx);
        self._completion_task = Some(cx.spawn(async move |this, cx| {
            let Ok(response) = task.await else { return };
            this.update(cx, |this, cx| {
                let Some(state) = this.state.clone() else { return };
                let Some(menu) = this.completion.as_mut() else { return };
                let text = state.read(cx).value().to_string();
                let caret = state.read(cx).cursor().min(text.len());
                // Answered for a word the cursor has left: drop it.
                if caret < menu.start || !text[menu.start..caret].chars().all(|c| c.is_alphanumeric() || c == '_') {
                    this.completion = None;
                    cx.notify();
                    return;
                }
                let query = text[menu.start..caret].to_string();
                let items = match response {
                    scry_core::lsp::lsp_types::CompletionResponse::Array(items) => items,
                    scry_core::lsp::lsp_types::CompletionResponse::List(list) => list.items,
                };
                menu.update(Some(items), &query);
                cx.notify();
            })
            .ok();
        }));
    }

    /// Inserts a completion: the server's edit (or the label over the typed word) plus its extra
    /// edits (e.g. an added `use`), as one undo step, with the cursor after the inserted text.
    fn accept_completion(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.completion.as_ref().and_then(|m| m.shown.get(index).cloned()) else { return };
        let start = self.completion.as_ref().map_or(0, |m| m.start);
        self.completion = None;
        let Some(state) = self.state.clone() else { return };
        let text = state.read(cx).value().to_string();
        let caret = state.read(cx).cursor().min(text.len());
        use scry_core::lsp::lsp_types::CompletionTextEdit;
        let offset = |p| scry_core::lsp::positions::offset_of(&text, p, scry_core::lsp::Encoding::Utf32);
        let (main_range, main_text) = match &item.text_edit {
            Some(CompletionTextEdit::Edit(edit)) => (offset(edit.range.start)..offset(edit.range.end), edit.new_text.clone()),
            Some(CompletionTextEdit::InsertAndReplace(edit)) => (offset(edit.replace.start)..offset(edit.replace.end), edit.new_text.clone()),
            None => (start.min(caret)..caret, item.insert_text.clone().unwrap_or_else(|| item.label.clone())),
        };
        // A main edit ending before the cursor (typed further since the request) covers it too.
        let main_range = main_range.start..main_range.end.max(caret);
        let mut edits: Vec<(usize, usize, String, bool)> = vec![(main_range.start, main_range.end, main_text, true)];
        for extra in item.additional_text_edits.iter().flatten() {
            edits.push((offset(extra.range.start), offset(extra.range.end), extra.new_text.clone(), false));
        }
        edits.sort_by_key(|e| (e.0, e.1));
        let (first, last) = (edits[0].0, edits.iter().map(|e| e.1).max().unwrap_or(caret));
        let mut span = String::new();
        let mut at = first;
        let mut cursor = None;
        for (from, to, new_text, main) in &edits {
            if *from < at {
                continue; // overlaps an earlier edit
            }
            span.push_str(&text[at..*from]);
            span.push_str(new_text);
            if *main {
                cursor = Some(first + span.len());
            }
            at = *to;
        }
        span.push_str(&text[at..last]);
        self.replace(first..last, span, window, cx);
        if let Some(cursor) = cursor {
            state.update(cx, |s, cx| s.set_selected_range(cursor..cursor, cx));
        }
        cx.notify();
    }

    /// After undo / redo: typing back as the extension had it, and it hears where the editor
    /// left the cursor.
    fn after_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.state.clone() else { return };
        let typing = self.typing;
        state.update(cx, |s, cx| s.set_readonly(!typing, cx));
        self.cursor_moved(window, cx);
        cx.notify();
    }

    /// The editor's selection changed without the extension (a click, a drag, a double or triple
    /// click, shift-click): it hears of it (vim: Visual mode, Visual Line for a triple click; a
    /// caret is Normal mode there). The selection is left as it is, so a drag isn't disturbed.
    /// While typing (Insert mode) the mouse selects as usual.
    fn follow_mouse_selection(&mut self, state: &Entity<EditorState>, window: &mut Window, cx: &mut Context<Self>) {
        if self.ext_owner.is_none() || self.typing {
            return;
        }
        let current = (state.read(cx).selected_range(), state.read(cx).is_selection_reversed());
        if self.applied_selection.as_ref() == Some(&current) {
            return;
        }
        self.applied_selection = Some(current);
        let clicks = self.click_count as u32;
        self.with_ext(window, cx, |host, owner, id, surface| {
            host.selection_changed(owner, id, surface, SelectionCause::Mouse { clicks, released: false })
        });
        cx.notify();
    }

    /// The mouse button went up: the extension draws its cursor after a click, its selection
    /// after a drag.
    fn after_mouse_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.state.clone() else { return };
        if self.ext_owner.is_none() || self.typing || !state.read(cx).focus_handle(cx).is_focused(window) {
            return;
        }
        self.applied_selection = Some((state.read(cx).selected_range(), state.read(cx).is_selection_reversed()));
        let clicks = self.click_count as u32;
        self.with_ext(window, cx, |host, owner, id, surface| {
            host.selection_changed(owner, id, surface, SelectionCause::Mouse { clicks, released: true })
        });
        cx.notify();
    }

    /// The right-click menu (spec 9.2): VS Code's editor items with their shortcuts from the key
    /// bindings in the editor's context. Native on macOS (glass); GPUI Kit's drawn menu elsewhere.
    fn open_context_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((entries, focus)) = self.context_menu_entries(cx) else { return };
        self.hover = None;

        #[cfg(target_os = "macos")]
        {
            let items = crate::native_menu::menu_items(entries, &focus, window);
            crate::native_menu::show(items, focus, self.right_click_at, window, cx);
        }

        #[cfg(not(target_os = "macos"))]
        {
            use gpui_kit::component::menu::PopupMenu;
            let menu = PopupMenu::build(window, cx, move |mut menu, _, _| {
                menu = menu.action_context(focus).min_w(px(220.));
                for entry in entries {
                    menu = match entry {
                        None => menu.separator(),
                        Some((label, action, disabled)) => menu.menu_with_disabled(label, action, disabled),
                    };
                }
                menu
            });
            let dismissed = cx.subscribe(&menu, |this, _, _: &gpui::DismissEvent, cx| {
                this.context_menu = None;
                cx.notify();
            });
            menu.read(cx).focus_handle(cx).focus(window, cx);
            self.context_menu = Some((menu, self.right_click_at, dismissed));
        }
        cx.notify();
    }

    /// The context menu's rows (`None`: a separator) and the editor's focus handle, whose key
    /// bindings give the shortcuts.
    fn context_menu_entries(&self, cx: &gpui::App) -> Option<(Vec<MenuEntry>, gpui::FocusHandle)> {
        use gpui_kit::component::input::{Copy, Cut, Paste, SelectAll, ToggleCodeActions};
        let state = self.state.clone()?;
        let capabilities = state.read(cx).context_menu_capabilities();
        // An extension can turn typing off (vim outside Insert mode, spec 13.3).
        let editable = !capabilities.is_disabled() && !capabilities.is_readonly() && self.typing;
        let copyable = capabilities.is_copyable();
        // (label, action, disabled); `None` is a separator.
        let entries: Vec<MenuEntry> = vec![
            Some(("Go to Definition", Box::new(GoToDefinition), !capabilities.has_definition())),
            Some(("Rename Symbol", Box::new(RenameSymbol), self.provider.is_none())),
            Some(("Show Code Actions", Box::new(ToggleCodeActions), !capabilities.has_code_actions())),
            None,
            Some(("Cut", Box::new(Cut), !(editable && copyable))),
            Some(("Copy", Box::new(Copy), !copyable)),
            Some(("Paste", Box::new(Paste), !editable)),
            None,
            Some(("Copy File Name and Line", Box::new(CopyLocation), false)),
            Some(("Add to Agent", Box::new(AddToAgent), false)),
            Some(("Select All", Box::new(SelectAll), false)),
        ];
        Some((entries, state.read(cx).focus_handle(cx)))
    }

    /// Writes the buffer to disk (spec 9.2: ⌘S, atomic).
    pub fn save(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let Some(state) = &self.state else { return Ok(()) };
        let text = state.read(cx).value().to_string();
        self.backend.write_atomic(&self.abs, &text).map_err(|e| format!("Couldn't save {}: {e}", self.path))?;
        self.disk_generation += 1;
        self.saved = text;
        self.deleted = false;
        self.conflict = None;
        if self.dirty {
            self.dirty = false;
            self.sync_buffer(cx);
            cx.emit(FileEditorEvent::DirtyChanged);
        }
        // The server gets the saved text right away, then `didSave`.
        self._lsp_sync = None;
        self.send_text(cx);
        if let Some(manager) = self.lsp.as_ref().and_then(|m| m.upgrade()) {
            let abs = self.abs.clone();
            manager.update(cx, |m, _| m.save(&abs));
        }
        cx.notify();
        Ok(())
    }

    /// The file may have changed on disk (watcher refresh): reads it in the background, then
    /// reloads it, marks it deleted, or (with unsaved edits) emits `DiskConflict` so the caller can
    /// ask what to do.
    pub fn check_disk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Staging, commits and checkouts change the gutter's base.
        self.refresh_git_base(cx);
        let read = self.backend.read_disk(&self.abs);
        let generation = self.disk_generation;
        self._disk_check = Some(cx.spawn_in(window, async move |this, cx| {
            let disk = read.await;
            this.update_in(cx, |this, window, cx| {
                if this.disk_generation == generation {
                    this.apply_disk(disk, window, cx);
                }
            })
            .ok();
        }));
    }

    fn apply_disk(&mut self, disk: Option<Result<String, Blocked>>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(read) = disk else {
            if !self.deleted {
                self.deleted = true;
                cx.emit(FileEditorEvent::DirtyChanged);
                cx.notify();
            }
            return;
        };
        if self.deleted {
            self.deleted = false;
            cx.notify();
        }
        let Ok(text) = read else { return };
        if text == self.saved {
            return;
        }
        if self.dirty {
            if self.conflict.as_ref() != Some(&text) {
                self.conflict = Some(text);
                cx.emit(FileEditorEvent::DiskConflict);
            }
            return;
        }
        self.load(text, window, cx);
    }

    /// Replaces the buffer with the disk version (also used for "Reload" after a conflict).
    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Ok(text) = self.backend.read_text(&self.abs) {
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
        self.disk_generation += 1;
        self.saved = text;
        self.send_text(cx);
        self.update_gutter(cx);
        if self.dirty {
            self.dirty = false;
            self.sync_buffer(cx);
            cx.emit(FileEditorEvent::DirtyChanged);
        }
        cx.notify();
    }

    // MARK: Markdown preview

    /// Shows `mode`, or goes back to the editor when it's already showing.
    pub fn toggle_preview(&mut self, mode: Preview, window: &mut Window, cx: &mut Context<Self>) {
        self.preview = if self.preview == mode { Preview::Off } else { mode };
        self.completion = None;
        self.hover = None;
        match self.preview {
            Preview::Only => window.focus(&self.focus_handle, cx),
            _ => self.focus(window, cx),
        }
        cx.emit(FileEditorEvent::PreviewChanged);
        // Opened beside the editor: start where the editor is.
        self.last_editor_line = None;
        self.last_preview_line = None;
        self.editor_settle = 0;
        self.preview_settle = 0;
        self.preview_text_changed = true;
        let weak = cx.entity().downgrade();
        window.on_next_frame(move |_, cx| {
            weak.update(cx, |this, cx| this.sync_preview(cx)).ok();
        });
        cx.notify();
    }

    /// Whether this tab can show a Markdown preview.
    pub fn is_markdown(&self) -> bool {
        self.language == Some("markdown") && self.state.is_some()
    }

    pub fn preview(&self) -> Preview {
        self.preview
    }

    /// The preview's style: VS Code's preview heading sizes, the theme's code colors.
    fn preview_style(&self, cx: &Context<Self>) -> gpui_kit::component::text::TextViewStyle {
        crate::markdown_preview::markdown_style(cx)
    }

    /// The editor's top line in the file, fractional: its scroll offset in display rows, through
    /// the display map (folds and wrapped lines), into a file line and how far into it.
    fn editor_top_line(&self, cx: &gpui::App) -> Option<f32> {
        let state = self.state.as_ref()?.read(cx);
        let line_height = state.prepaint_caret_geometry()?.line_height();
        if line_height <= px(0.) {
            return None;
        }
        let display = (-state.scroll_offset().y / line_height).max(0.);
        let map = state.display_map();
        let row = (display.floor() as usize).min(map.display_row_count().saturating_sub(1));
        let line = map.display_row_to_buffer_line(row);
        let rows = map.buffer_line_to_display_row_range(line).filter(|r| !r.is_empty()).unwrap_or(row..row + 1);
        let into = ((display - rows.start as f32) / rows.len() as f32).clamp(0., 1.);
        Some(line as f32 + into)
    }

    /// The other way: the editor's scroll offset (display rows) that puts file line `line` at
    /// the top. A folded-away line goes to its fold's row.
    fn editor_scroll_for_line(&self, line: f32, cx: &gpui::App) -> Option<f32> {
        let state = self.state.as_ref()?.read(cx);
        let map = state.display_map();
        let whole = line.max(0.).floor() as usize;
        Some(match map.buffer_line_to_display_row_range(whole).filter(|r| !r.is_empty()) {
            Some(rows) => rows.start as f32 + (line - whole as f32) * rows.len() as f32,
            None => map.buffer_line_to_display_row(whole) as f32,
        })
    }

    /// Side preview scroll sync, each frame: compare both sides with the last frame; the one
    /// that moved leads and the other follows. The follower settling (and the preview
    /// re-laying out after an edit) is absorbed for a couple of frames instead of echoed back.
    fn sync_preview(&mut self, cx: &mut Context<Self>) {
        if self.preview != Preview::Side {
            return;
        }
        let Some(editor_line) = self.editor_top_line(cx) else { return };
        let preview_line = self.md_preview.top_line();
        let moved = |last: Option<f32>, now: Option<f32>| match (last, now) {
            (Some(last), Some(now)) => (last - now).abs() > 0.01,
            (None, _) => true,
            _ => false,
        };
        let mut editor_moved = moved(self.last_editor_line, Some(editor_line));
        let mut preview_moved = moved(self.last_preview_line, preview_line);
        if self.editor_settle > 0 {
            self.editor_settle -= 1;
            editor_moved = false;
        }
        if self.preview_settle > 0 {
            self.preview_settle -= 1;
            preview_moved = false;
        }
        // Typing re-lays out the preview: the editor leads.
        if std::mem::take(&mut self.preview_text_changed) {
            editor_moved = true;
            preview_moved = false;
        }
        if preview_moved && !editor_moved {
            let target = preview_line.unwrap_or(0.);
            if let (Some(rows), Some(state)) = (self.editor_scroll_for_line(target, cx), self.state.clone()) {
                let line_height = state.read(cx).prepaint_caret_geometry().map_or(px(0.), |g| g.line_height());
                let x = state.read(cx).scroll_offset().x;
                state.update(cx, |s, cx| s.set_scroll_offset(gpui::point(x, -line_height * rows), cx));
                self.md_preview.set_synced(target);
                self.editor_settle = 2;
            }
        } else if editor_moved && self.md_preview.sync(editor_line) {
            self.preview_settle = 2;
            cx.notify();
        }
        self.last_editor_line = Some(editor_line);
        self.last_preview_line = self.md_preview.top_line();
    }

    /// The editor, the preview beside it (split where the divider was dragged), or the preview
    /// alone.
    fn render_body(&mut self, state: &Entity<EditorState>, theme: &Theme, cx: &mut Context<Self>) -> gpui::AnyElement {
        // Scry's context menu instead of the kit's native one (which can't show shortcuts).
        let weak = cx.entity().downgrade();
        let editor = || {
            let weak = weak.clone();
            Editor::new(state).bordered(false).size_full().context_menu(move |menu, window, cx| {
                weak.update(cx, |this, cx| this.open_context_menu(window, cx)).ok();
                menu // empty: nothing native shows
            })
        };
        if self.language != Some("markdown") || self.preview == Preview::Off {
            return editor().into_any_element();
        }
        if self.md_preview.update(state.read(cx).value().as_ref()) {
            self.preview_text_changed = true;
        }
        let preview = self.md_preview.render(self.preview_style(cx), theme, cx);
        if self.preview == Preview::Only {
            return preview;
        }
        let bounds = self.split_bounds.clone();
        let dragging = self.split_dragging;
        let weak = cx.entity().downgrade();
        div()
            .id("markdown-split")
            .relative()
            .flex()
            .size_full()
            .min_h_0()
            // Where the split is (to turn the pointer's x into a ratio), and, every frame once the
            // editor has laid out its scroll position, the preview following it.
            .child(
                gpui::canvas(
                    move |b, _, cx| {
                        bounds.set(b);
                        weak.update(cx, |this, cx| this.sync_preview(cx)).ok();
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .on_mouse_move(cx.listener(|this, event: &gpui::MouseMoveEvent, _, cx| {
                if !this.split_dragging {
                    return;
                }
                if event.pressed_button != Some(gpui::MouseButton::Left) {
                    this.split_dragging = false;
                    return;
                }
                let b = this.split_bounds.get();
                if b.size.width > px(0.) {
                    this.split = ((event.position.x - b.origin.x) / b.size.width).clamp(0.15, 0.85);
                    cx.notify();
                }
            }))
            .on_mouse_up(gpui::MouseButton::Left, cx.listener(|this, _: &gpui::MouseUpEvent, _, cx| {
                this.split_dragging = false;
                cx.notify();
            }))
            .child(div().h_full().min_w_0().flex_none().w(gpui::relative(self.split)).child(editor()))
            // VS Code's sash: a 1 px line, a wider grab area, the focus color while dragging.
            .child(
                div()
                    .id("markdown-sash")
                    .flex_none()
                    .w(px(5.))
                    .h_full()
                    .flex()
                    .justify_center()
                    .cursor_col_resize()
                    .group("sash")
                    .child(div().w(px(1.)).h_full().bg(theme.border).when(dragging, |d| d.bg(theme.focus_border)).group_hover("sash", |s| s.bg(theme.focus_border)))
                    .on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                        this.split_dragging = true;
                        cx.stop_propagation();
                        cx.notify();
                    }))
                    .on_click(cx.listener(|this, event: &gpui::ClickEvent, _, cx| {
                        // Double-click: back to half and half.
                        if event.click_count() == 2 {
                            this.split = 0.5;
                            cx.notify();
                        }
                    })),
            )
            .child(
                div()
                    .id("markdown-preview-side")
                    .h_full()
                    .min_w_0()
                    .flex_1()
                    .child(preview),
            )
            .into_any_element()
    }

    // MARK: Git gutter

    /// Re-reads the file's index version in the background, then redraws the marks.
    pub fn refresh_git_base(&mut self, cx: &mut Context<Self>) {
        if self.state.is_none() {
            return;
        }
        // The repository containing the file, found once: files can be anywhere (spec 9.7).
        let known = self.git_repo.clone();
        let (backend, abs) = (self.backend.clone(), self.abs.clone());
        self._git_base_task = Some(cx.spawn(async move |this, cx| {
            let repo = match known {
                Some(repo) => repo,
                None => {
                    let found = backend.discover(abs.clone()).await.and_then(|root| {
                        let relative = abs.strip_prefix(&root).ok()?.to_string_lossy().into_owned();
                        Some((backend.at(root), relative))
                    });
                    this.update(cx, |this, _| this.git_repo = Some(found.clone())).ok();
                    found
                }
            };
            let base = match repo {
                Some((repo, path)) => repo.index_text(path).await,
                None => None,
            };
            this.update(cx, |this, cx| {
                if this.git_base != base {
                    this.git_base = base;
                    this.update_gutter(cx);
                }
            })
            .ok();
        }));
    }

    /// Typing: redraw the marks once it pauses.
    fn schedule_gutter(&mut self, cx: &mut Context<Self>) {
        if self.git_base.is_none() && self.gutter.is_none() {
            return;
        }
        self._gutter_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(100)).await;
            this.update(cx, |this, cx| this.update_gutter(cx)).ok();
        }));
    }

    /// The marks for the buffer against the index version (none without one): green added
    /// lines, blue modified ones, a red marker where lines were deleted; the scrollbar's left lane
    /// too.
    fn update_gutter(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.state.clone() else { return };
        let text = state.read(cx).value().to_string();
        let changes = self.git_base.as_deref().map(|base| scry_core::line_changes(base, &text)).unwrap_or_default();
        if changes.is_empty() && self.gutter.is_none() {
            return;
        }
        let theme = cx.global::<Theme>();
        let (added, modified, deleted): (gpui::Hsla, gpui::Hsla, gpui::Hsla) = (theme.gutter_added.into(), theme.gutter_modified.into(), theme.gutter_deleted.into());
        let starts = gutter_line_starts(&text);
        let at = |line: usize| starts.get(line).copied().unwrap_or(text.len());
        let mut marks = Vec::new();
        let mut ruler = Vec::new();
        use gpui_kit::base::input::{GutterDecoration, OverviewRulerDecoration, OverviewRulerLane};
        use scry_core::LineChangeKind;
        for change in &changes {
            let (range, color) = match change.kind {
                LineChangeKind::Deleted => (at(change.lines.start)..at(change.lines.start), deleted),
                LineChangeKind::Added => (at(change.lines.start)..at(change.lines.end), added),
                LineChangeKind::Modified => (at(change.lines.start)..at(change.lines.end), modified),
            };
            marks.push(GutterDecoration::new(range.clone()).with_color(color));
            ruler.push(OverviewRulerDecoration::new(range).with_lane(OverviewRulerLane::Left).with_color(color));
        }
        match &self.gutter {
            Some((gutter, overview)) => {
                gutter.set(marks, cx);
                overview.set(ruler, cx);
            }
            None => {
                let collections = state.update(cx, |s, cx| (s.create_gutter_decorations_collection(marks, cx), s.create_overview_ruler_decorations_collection(ruler, cx)));
                self.gutter = Some(collections);
            }
        }
    }

    #[cfg(test)]
    fn gutter_marks(&self, cx: &gpui::App) -> Vec<std::ops::Range<usize>> {
        self.gutter.as_ref().map(|(g, _)| g.get_ranges(cx)).unwrap_or_default()
    }
}

/// Byte offset of each line's start (the git gutter's line numbers to ranges).
fn gutter_line_starts(text: &str) -> Vec<usize> {
    std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1)).collect()
}

impl FileEditor {
    /// The completion list at the caret: below the line, or above it when there's no room, shifted
    /// left so the labels line up with the word being typed (like VS Code).
    fn render_completion(&self, theme: &Theme, window: &mut Window, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let menu = self.completion.as_ref().filter(|m| !m.is_empty())?;
        let geometry = self.state.as_ref()?.read(cx).prepaint_caret_geometry()?;
        let fonts = crate::settings::Fonts::get(cx).clone();
        let height = px(menu.height((fonts.code_size * 1.65).round()));
        let caret = geometry.cursor_bounds();
        let char_width = fonts.code_size * 0.6;
        let x = caret.origin.x - px(menu.query.chars().count() as f32 * char_width + 29.);
        let top = caret.origin.y + geometry.scroll_offset().y;
        let below = top + geometry.line_height() + px(2.);
        let fits_below = below + height <= window.viewport_size().height - px(8.);
        let (anchor, y) = if fits_below || top < height { (gpui::Anchor::TopLeft, below) } else { (gpui::Anchor::BottomLeft, top - px(2.)) };
        let weak = cx.entity().downgrade();
        let list = crate::completion::render(menu, theme, cx, move |index, window, cx| {
            weak.update(cx, |this, cx| this.accept_completion(index, window, cx)).ok();
        });
        // VS Code's details panel beside the list: the selected item's signature and docs.
        let details = menu
            .shown
            .get(menu.selected)
            .and_then(|item| crate::completion::details_markdown(item, self.language.unwrap_or("text")))
            .map(|markdown| crate::hover::parse(&markdown))
            .filter(|blocks| !blocks.is_empty())
            .map(|blocks| div().id("completion-details").max_w(px(440.)).occlude().child(crate::hover::render(&blocks, theme, cx, |_, _, _| {})));
        let row = div()
            .flex()
            .gap_1()
            .when(anchor == gpui::Anchor::TopLeft, |d| d.items_start())
            .when(anchor != gpui::Anchor::TopLeft, |d| d.items_end())
            .child(list)
            .children(details);
        Some(
            gpui::deferred(gpui::anchored().anchor(anchor).position(gpui::point(x, y)).snap_to_window_with_margin(px(8.)).child(row))
                .into_any_element(),
        )
    }
}

/// A file tab's editor as an extension sees it (spec 13.3).
struct EditorSurface<'a, 'b> {
    editor: &'a mut FileEditor,
    state: Entity<EditorState>,
    window: &'a mut Window,
    cx: &'a mut Context<'b, FileEditor>,
}

impl EditorSurface<'_, '_> {
    fn offset(&self, p: scry_ext::Position) -> usize {
        let text = self.state.read(self.cx).text();
        let row = p.row.min(text.lines_len().saturating_sub(1));
        text.line_start_offset(row) + p.col.min(text.line_len(row))
    }

    fn position(&self, offset: usize) -> scry_ext::Position {
        let point = self.state.read(self.cx).text().offset_to_point(offset);
        scry_ext::Position::new(point.row, point.column)
    }
}

impl scry_ext::Surface for EditorSurface<'_, '_> {
    fn kind(&self) -> SurfaceKind {
        SurfaceKind::FileEditor
    }

    fn line_count(&mut self) -> usize {
        self.state.read(self.cx).text().lines_len()
    }

    fn line(&mut self, row: usize) -> Option<String> {
        let text = self.state.read(self.cx).text();
        (row < text.lines_len()).then(|| text.slice_line(row).to_string())
    }

    fn text(&mut self) -> String {
        self.state.read(self.cx).value().to_string()
    }

    fn page_rows(&mut self) -> usize {
        let state = self.state.read(self.cx);
        let line_height = f32::from(state.line_height().unwrap_or(px(20.)));
        (f32::from(state.input_bounds().size.height) / line_height) as usize
    }

    fn selections(&mut self) -> Vec<scry_ext::Selection> {
        let (range, reversed) = {
            let state = self.state.read(self.cx);
            (state.selected_range(), state.is_selection_reversed())
        };
        vec![scry_ext::Selection { start: self.position(range.start), end: self.position(range.end), reversed }]
    }

    fn caret(&mut self) -> scry_ext::Position {
        let caret = self.state.read(self.cx).cursor();
        self.position(caret)
    }

    fn set_selections(&mut self, selections: Vec<scry_ext::Selection>, caret: scry_ext::Position, style: CursorStyle) {
        self.editor.show_selections(selections, caret, style, self.cx);
    }

    fn edit(&mut self, start: scry_ext::Position, end: scry_ext::Position, text: String) {
        let range = self.offset(start)..self.offset(end);
        self.editor.replace(range, text, self.window, self.cx);
    }

    fn set_typing(&mut self, on: bool) {
        self.editor.typing = on;
        self.state.update(self.cx, |s, cx| s.set_readonly(!on, cx));
    }

    fn typing(&mut self) -> bool {
        self.editor.typing
    }

    fn clipboard_read(&mut self) -> Option<String> {
        self.cx.read_from_clipboard().and_then(|item| item.text())
    }

    fn clipboard_write(&mut self, text: String) {
        self.cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    fn set_status(&mut self, status: crate::extensions::Status) {
        self.editor.ext_status = Some(status);
        self.cx.notify();
    }

    fn message(&mut self, text: String, error: bool) {
        self.cx.emit(FileEditorEvent::Message(text, error));
    }
}

impl FileEditor {
    /// With typing off (vim outside Insert mode) the text is read-only (spec 13.3), but the
    /// extension leaves ⌘ / ⌥ / ⌃ chords to the app, so the editor's own editing shortcuts (⌘X,
    /// ⌘V, ⌘⌫, ⌥⌫, ⌘] …) are caught before the editor sees them. Undo / Redo stay: they're fine in
    /// Normal mode.
    fn guard_text(root: gpui::Stateful<gpui::Div>, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        use gpui_kit::component::input::{
            Backspace, Cut, Delete, DeleteToBeginningOfLine, DeleteToEndOfLine, DeleteToNextWordEnd,
            DeleteToPreviousWordStart, Indent, IndentInline, Outdent, OutdentInline, Paste,
        };
        fn guard<A: gpui::Action>(root: gpui::Stateful<gpui::Div>, cx: &mut Context<FileEditor>) -> gpui::Stateful<gpui::Div> {
            root.capture_action(cx.listener(|this, _: &A, window, cx| {
                // Only the text itself: the find bar is an input inside this view too.
                let in_text = this.state.as_ref().is_some_and(|s| s.read(cx).focus_handle(cx).is_focused(window));
                if in_text && !this.typing {
                    cx.stop_propagation();
                }
            }))
        }
        let root = guard::<Cut>(root, cx);
        let root = guard::<Paste>(root, cx);
        let root = guard::<Backspace>(root, cx);
        let root = guard::<Delete>(root, cx);
        let root = guard::<DeleteToBeginningOfLine>(root, cx);
        let root = guard::<DeleteToEndOfLine>(root, cx);
        let root = guard::<DeleteToPreviousWordStart>(root, cx);
        let root = guard::<DeleteToNextWordEnd>(root, cx);
        let root = guard::<Indent>(root, cx);
        let root = guard::<Outdent>(root, cx);
        let root = guard::<IndentInline>(root, cx);
        guard::<OutdentInline>(root, cx)
    }
}

impl Render for FileEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::frame_counter::rendered("FileEditor");
        let theme = Theme::get(cx).clone();
        // `size_full`: this view is cached, so it's laid out as its own root.
        let root = div()
            .id("file-editor")
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .bg(theme.editor)
            .key_context("FileEditor")
            .track_focus(&self.focus_handle)
            .when(self.ext_owner.is_some(), |root| Self::guard_text(root, cx))
            .on_action(cx.listener(Self::on_find_in_file))
            .on_action(cx.listener(Self::on_find_replace_in_file))
            .on_action(cx.listener(Self::on_find_next))
            .on_action(cx.listener(Self::on_find_previous))
            .on_action(cx.listener(Self::on_rename_symbol))
            .on_action(cx.listener(Self::on_trigger_suggest))
            .on_action(cx.listener(Self::on_copy_location))
            .on_action(cx.listener(Self::on_add_to_agent))
            .on_mouse_move(cx.listener(Self::on_editor_mouse_move))
            .capture_any_mouse_down(cx.listener(|this, event: &gpui::MouseDownEvent, _, _| {
                this.click_count = event.click_count;
                if event.button == gpui::MouseButton::Right {
                    this.right_click_at = event.position;
                }
            }))
            // Once the editor has handled the release, the extension draws its cursor or selection.
            .capture_any_mouse_up(cx.listener(|_, _: &gpui::MouseUpEvent, window, cx| {
                let weak = cx.entity().downgrade();
                window.defer(cx, move |window, cx| {
                    weak.update(cx, |this, cx| this.after_mouse_up(window, cx)).ok();
                });
            }))
            .on_scroll(cx.listener(|this, _: &gpui::ScrollEvent, _, cx| {
                if this.hover.take().is_some() {
                    cx.notify();
                }
            }));
        if self.hover.is_some() && self.state.as_ref().is_some_and(|s| !s.read(cx).focus_handle(cx).is_focused(window)) {
            self.hover = None;
        }
        let context_menu = self.context_menu.as_ref().map(|(menu, at, _)| {
            gpui::deferred(gpui::anchored().position(*at).snap_to_window_with_margin(px(8.)).child(menu.clone())).with_priority(2).into_any_element()
        });
        let hover_card = self.hover.as_ref().map(|hover| {
            let card = div()
                .id("hover-wrap")
                // Leaving the card closes it (moving back over the word opens it again).
                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                    if *hovered {
                        this._hover_close = None;
                    } else {
                        this.close_hover_soon(cx);
                    }
                }))
                .child(crate::hover::render(&hover.blocks, &theme, cx, {
                    let weak = cx.entity().downgrade();
                    move |index, window, cx| {
                        weak.update(cx, |this, cx| this.follow_hover_link(index, window, cx)).ok();
                    }
                }));
            let corner = if hover.above { gpui::Anchor::BottomLeft } else { gpui::Anchor::TopLeft };
            gpui::deferred(gpui::anchored().anchor(corner).position(hover.anchor).snap_to_window_with_margin(px(8.)).child(card)).into_any_element()
        });
        // Close the completion list when the editor loses focus or the cursor leaves the word.
        if let (Some(menu), Some(state)) = (&self.completion, &self.state) {
            let state = state.read(cx);
            let text = state.value();
            let caret = state.cursor().min(text.len());
            let left_word = caret < menu.start || !text[menu.start..caret].chars().all(|c| c.is_alphanumeric() || c == '_');
            if !state.focus_handle(cx).is_focused(window) || left_word {
                self.completion = None;
            }
        }
        let completion_list = self.render_completion(&theme, window, cx);
        let body = self.state.clone().map(|state| self.render_body(&state, &theme, cx));
        match (&self.state, &self.blocked) {
            (Some(state), _) => root.children(body).when_some(self.find.clone(), |d, bar| {
                // VS Code's find widget: over the top right, clear of the scrollbar.
                d.child(div().absolute().top(px(4.)).right(px(18.)).child(bar))
            }).children(completion_list).children(hover_card).children(context_menu).when_some(self.rename.clone(), |d, (input, _)| {
                // The rename box, just below the symbol like VS Code's rename widget: placed from
                // where the editor drew the caret (window coordinates, as its completion menu does).
                let anchor = state.read(cx).prepaint_caret_geometry().map(|g| {
                    let caret = g.cursor_bounds();
                    gpui::point(caret.origin.x - px(4.), caret.origin.y + g.scroll_offset().y + g.line_height() + px(4.))
                });
                let boxed = div()
                        .id("rename-box")
                        // A click anywhere else cancels, leaving focus where the click put it.
                        .on_mouse_down_out(cx.listener(|this, _, window, cx| this.cancel_rename(false, window, cx)))
                        .w(px(320.))
                        .p_1p5()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .rounded_md()
                        .border_1()
                        .border_color(theme.focus_border)
                        .bg(theme.side_bar)
                        .shadow_md()
                        .text_size(px(12.))
                        .child(div().text_color(theme.description).child("Rename symbol: Enter to rename, Esc to cancel"))
                        .child(
                            div()
                                .id("rename-input")
                                .key_context("RenameBox")
                                .on_action(cx.listener(Self::on_confirm_rename))
                                .on_action(cx.listener(Self::on_cancel_rename))
                                .flex()
                                .items_center()
                                .h(px(24.))
                                .px_1p5()
                                .rounded_sm()
                                .bg(theme.input_bg)
                                .border_1()
                                .border_color(theme.input_border)
                                .text_color(theme.foreground)
                                .child(input),
                        );
                match anchor {
                    Some(at) => d.child(gpui::deferred(gpui::anchored().position(at).snap_to_window_with_margin(px(8.)).child(boxed))),
                    // Not laid out yet: the top of the editor.
                    None => d.child(div().absolute().top(px(8.)).left(px(48.)).child(boxed)),
                }
            }),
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

/// The most matches the find widget shows in a file (spec 9.9).
const MAX_FIND: usize = 10_000;

/// The find widget's highlights in the editor.
struct FindMarks {
    all: gpui_kit::base::input::RangeDecorationCollection,
    current: gpui_kit::base::input::RangeDecorationCollection,
    ruler: gpui_kit::base::input::OverviewRulerDecorationCollection,
}

/// The diagnostic start `count` steps from `cursor` (after it going forward, before it going
/// back), wrapping around; `None` without any.
fn next_diagnostic(starts: &[(u32, u32)], cursor: (u32, u32), forward: bool, count: usize) -> Option<(u32, u32)> {
    let mut starts = starts.to_vec();
    starts.sort();
    starts.dedup();
    if starts.is_empty() {
        return None;
    }
    let n = starts.len();
    // The first index past the cursor in the direction of travel, then `count - 1` more.
    let steps = count.max(1) - 1;
    let index = if forward {
        let first = starts.iter().position(|&s| s > cursor).unwrap_or(0);
        (first + steps) % n
    } else {
        let first = starts.iter().rposition(|&s| s < cursor).unwrap_or(n - 1);
        (first + n - steps % n) % n
    };
    Some(starts[index])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_and_previous_diagnostic_wrap_around() {
        let starts = [(9, 0), (2, 4), (5, 1)];
        assert_eq!(next_diagnostic(&starts, (3, 0), true, 1), Some((5, 1)));
        assert_eq!(next_diagnostic(&starts, (5, 1), true, 1), Some((9, 0)), "not the one under the cursor");
        assert_eq!(next_diagnostic(&starts, (9, 0), true, 1), Some((2, 4)), "wraps");
        assert_eq!(next_diagnostic(&starts, (3, 0), true, 2), Some((9, 0)), "a count");
        assert_eq!(next_diagnostic(&starts, (3, 0), false, 1), Some((2, 4)));
        assert_eq!(next_diagnostic(&starts, (2, 4), false, 1), Some((9, 0)), "wraps back");
        assert_eq!(next_diagnostic(&starts, (9, 0), false, 2), Some((2, 4)));
        assert_eq!(next_diagnostic(&[], (0, 0), true, 1), None);
    }

    #[gpui::test]
    fn source_files_open_with_their_language(cx: &mut gpui::TestAppContext) {
        let dir = std::env::temp_dir().join(format!("scry-lang-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(dir.join("notes.txt"), "hello\n").unwrap();
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(crate::settings::Settings::defaults());
            crate::theme::Theme::dark_2026().install(cx);
        });
        let window = cx.add_window(|_, _| gpui::Empty);
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let (rust, text) = vcx.update(|window, cx| {
            let rust = cx.new(|cx| FileEditor::new(crate::backend::test_backend(&dir, cx), "src/main.rs".into(), None, window, cx));
            let text = cx.new(|cx| FileEditor::new(crate::backend::test_backend(&dir, cx), "notes.txt".into(), None, window, cx));
            (rust, text)
        });
        vcx.update(|_, cx| {
            let language = |e: &gpui::Entity<FileEditor>| e.read(cx).state.as_ref().unwrap().read(cx).language_name();
            assert_eq!(language(&rust).as_ref(), "rust");
            assert_eq!(language(&text).as_ref(), "text");
            assert!(!rust.read(cx).is_dirty(), "loading isn't an edit");
        });
        // A rename that changes the extension changes the highlighting (spec 7.2).
        std::fs::rename(dir.join("notes.txt"), dir.join("notes.rs")).unwrap();
        vcx.update(|_, cx| text.update(cx, |e, cx| e.renamed("notes.rs".into(), cx)));
        vcx.update(|_, cx| {
            let editor = text.read(cx);
            assert_eq!(editor.path, "notes.rs");
            assert_eq!(editor.state.as_ref().unwrap().read(cx).language_name().as_ref(), "rust");
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Opens `text` in a file tab with vim mode on, focuses it, and returns the tab and window.
    fn vim_editor(cx: &mut gpui::TestAppContext, text: &str) -> (Entity<FileEditor>, gpui::VisualTestContext) {
        // A folder per call: tests run in parallel, and texts of the same length used to share one.
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("scry-vim-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.rs"), text).unwrap();
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(crate::settings::Settings::defaults());
            crate::theme::Theme::dark_2026().install(cx);
            crate::actions::bind_keys(cx);
            crate::extensions::init(cx);
        });
        let window = cx.add_window(|window, cx| FileEditor::new(crate::backend::test_backend(&dir, cx), "a.rs".into(), None, window, cx));
        let editor = window.root(cx).unwrap();
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.update(|window, cx| editor.update(cx, |e, cx| e.focus(window, cx)));
        vcx.run_until_parked();
        (editor, vcx)
    }

    /// The find widget's count (spec 9.9).
    fn find_count(editor: &Entity<FileEditor>, vcx: &mut gpui::VisualTestContext) -> String {
        vcx.update(|_, cx| editor.read(cx).find.as_ref().map(|b| b.read(cx).status().label()).unwrap_or_default())
    }

    #[gpui::test]
    fn find_and_replace_in_a_file_with_vim_on(cx: &mut gpui::TestAppContext) {
        let (editor, mut vcx) = vim_editor(cx, "foo bar foo\nFoo food");
        vcx.update(|_, cx| crate::text_input::bind_keys(cx));
        // ⌘F takes the word under the cursor; smart-case finds every case of it.
        vcx.simulate_keystrokes("cmd-f");
        vcx.run_until_parked();
        assert_eq!(find_count(&editor, &mut vcx), "1 of 4");
        vcx.simulate_keystrokes("enter");
        assert_eq!(find_count(&editor, &mut vcx), "2 of 4");
        vcx.simulate_keystrokes("shift-enter shift-enter");
        assert_eq!(find_count(&editor, &mut vcx), "4 of 4", "wraps back");
        // Whole word: `food` no longer matches.
        vcx.simulate_keystrokes("alt-cmd-w");
        vcx.run_until_parked();
        assert_eq!(find_count(&editor, &mut vcx), "1 of 3");
        // Replace all outside Insert mode, as one undo step.
        vcx.simulate_keystrokes("alt-cmd-f");
        vcx.simulate_input("x");
        vcx.simulate_keystrokes("cmd-enter");
        vcx.run_until_parked();
        assert_eq!(text_of(&editor, &mut vcx), "x bar x\nx food");
        assert_eq!(find_count(&editor, &mut vcx), "No results");
        vcx.simulate_keystrokes("escape");
        assert!(vcx.update(|_, cx| editor.read(cx).find.is_none()), "Esc closes it");
        vcx.simulate_keystrokes("u");
        vcx.run_until_parked();
        assert_eq!(text_of(&editor, &mut vcx), "foo bar foo\nFoo food", "one undo step");
    }

    #[gpui::test]
    fn replace_one_moves_to_the_next_match(cx: &mut gpui::TestAppContext) {
        let (editor, mut vcx) = vim_editor(cx, "a1 a2 a3");
        vcx.update(|_, cx| crate::text_input::bind_keys(cx));
        vcx.simulate_keystrokes("alt-cmd-f");
        // Into the query (filled with the word under the cursor), replacing it.
        vcx.simulate_keystrokes("shift-tab cmd-a");
        vcx.simulate_input(r"a(\d)");
        vcx.simulate_keystrokes("alt-cmd-r tab");
        vcx.simulate_input("b$1");
        vcx.simulate_keystrokes("enter");
        vcx.run_until_parked();
        assert_eq!(text_of(&editor, &mut vcx), "b1 a2 a3", "a regular expression with a capture");
        assert_eq!(find_count(&editor, &mut vcx), "1 of 2");
        vcx.simulate_keystrokes("enter");
        vcx.run_until_parked();
        assert_eq!(text_of(&editor, &mut vcx), "b1 b2 a3");
    }

    /// The extension's mode badge (vim's NORMAL, INSERT…).
    fn mode_of(editor: &Entity<FileEditor>, vcx: &mut gpui::VisualTestContext) -> Option<String> {
        vcx.update(|_, cx| editor.read(cx).ext_status().map(|s| s.label.clone()))
    }

    fn text_of(editor: &Entity<FileEditor>, vcx: &mut gpui::VisualTestContext) -> String {
        vcx.update(|_, cx| editor.read(cx).state.as_ref().unwrap().read(cx).value().to_string())
    }

    #[test]
    fn location_labels() {
        let text = "a\nb\nc\nd";
        assert_eq!(location_label("x.rs", selection_rows(text, 2..2)), "x.rs:2", "a caret");
        assert_eq!(location_label("x.rs", selection_rows(text, 2..5)), "x.rs:2-3");
        assert_eq!(location_label("x.rs", selection_rows(text, 2..6)), "x.rs:2-3", "ending at a line start");
        assert_eq!(location_label("x.rs", selection_rows(text, 0..7)), "x.rs:1-4");
    }

    /// The right-click menu's items (spec 9.2): on macOS each gets its shortcut as a native key
    /// equivalent, read from the editor's key bindings. (Opening the AppKit menu itself would
    /// block a headless test, so this checks what it's given.)
    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn native_context_menu_items_carry_their_shortcuts(cx: &mut gpui::TestAppContext) {
        use crate::native_menu::{Item, key_equivalent};
        let (editor, mut vcx) = vim_editor(cx, "fn main() {}");
        let summary = vcx.update(|window, cx| {
            let (entries, focus) = editor.read(cx).context_menu_entries(cx).unwrap();
            crate::native_menu::menu_items(entries, &focus, window)
                .into_iter()
                .map(|item| match item {
                    Item::Separator => "---".to_string(),
                    Item::Action { label, disabled, shortcut, .. } => {
                        let key = shortcut.as_ref().and_then(key_equivalent).map(|(k, m)| {
                            let k = match k.chars().next() {
                                Some('\u{F705}') => "F2".to_string(),
                                Some('\u{F70F}') => "F12".to_string(),
                                _ => k.to_uppercase(),
                            };
                            format!("{}{}{}", if m.option { "⌥" } else { "" }, if m.command { "⌘" } else { "" }, k)
                        });
                        format!("{label} {}{}", key.unwrap_or_else(|| "(none)".into()), if disabled { " [off]" } else { "" })
                    }
                })
                .collect::<Vec<_>>()
        });
        assert_eq!(
            summary,
            [
                "Go to Definition F12 [off]",
                "Rename Symbol F2 [off]",
                "Show Code Actions ⌘. [off]",
                "---",
                "Cut ⌘X [off]",
                "Copy ⌘C",
                "Paste ⌘V [off]",
                "---",
                "Copy File Name and Line ⌥⌘C",
                "Add to Agent ⌥⌘K",
                "Select All ⌘A",
            ],
            "no language server here; vim Normal mode is read-only (no Cut / Paste)"
        );
    }

    /// ⌃⇧G (and other ⌃⇧ chords) aren't vim's: they reach the app's bindings (spec 5.3).
    #[gpui::test]
    fn ctrl_shift_chords_reach_the_app(cx: &mut gpui::TestAppContext) {
        let (editor, mut vcx) = vim_editor(cx, "one\ntwo");
        let shown = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = shown.clone();
        vcx.update(|_, cx| {
            cx.on_action(move |_: &crate::actions::ShowSourceControl, _| count.set(count.get() + 1));
        });
        vcx.simulate_keystrokes("ctrl-shift-g");
        assert_eq!(shown.get(), 1, "Normal mode");
        vcx.simulate_keystrokes("i");
        vcx.simulate_keystrokes("ctrl-shift-g");
        assert_eq!(shown.get(), 2, "Insert mode");
        // Plain ⌃ keys are still vim's: ⌃d doesn't go anywhere else.
        vcx.simulate_keystrokes("escape ctrl-d");
        assert_eq!(shown.get(), 2);
        let _ = editor;
    }

    /// Outside Insert mode the editor's own editing shortcuts don't change the text (spec 10.3);
    /// in Insert mode they work, and Undo works in Normal mode.
    #[gpui::test]
    fn editing_shortcuts_respect_vim_modes(cx: &mut gpui::TestAppContext) {
        let (editor, mut vcx) = vim_editor(cx, "one two");
        vcx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("X".into())));
        vcx.simulate_keystrokes("w cmd-v cmd-x cmd-backspace alt-backspace cmd-]");
        assert_eq!(text_of(&editor, &mut vcx), "one two", "Normal mode");
        vcx.simulate_keystrokes("v e cmd-x");
        assert_eq!(text_of(&editor, &mut vcx), "one two", "Visual mode");
        vcx.simulate_keystrokes("escape b i cmd-v");
        assert_eq!(text_of(&editor, &mut vcx), "one Xtwo", "Insert mode pastes");
        vcx.simulate_keystrokes("escape cmd-z");
        assert_eq!(text_of(&editor, &mut vcx), "one two", "Undo still works in Normal mode");
    }

    #[gpui::test]
    fn copy_location_in_vim_visual_line(cx: &mut gpui::TestAppContext) {
        let (editor, mut vcx) = vim_editor(cx, "one\ntwo\nthree\nfour\nfive!");
        vcx.simulate_keystrokes("j alt-cmd-c");
        assert_eq!(vcx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text())).as_deref(), Some("a.rs:2"));
        vcx.simulate_keystrokes("shift-v j j alt-cmd-c");
        assert_eq!(vcx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text())).as_deref(), Some("a.rs:2-4"));
        let _ = editor;
    }

    /// The kit's popup over a squiggle never stays open: the hover card shows the message (11.3).
    #[gpui::test]
    fn no_diagnostic_popup_over_a_squiggle(cx: &mut gpui::TestAppContext) {
        use scry_core::lsp::lsp_types::{Diagnostic, Position, Range};
        let (editor, mut vcx) = vim_editor(cx, "let unused = 1;");
        let diagnostic = Diagnostic { range: Range::new(Position::new(0, 4), Position::new(0, 10)), message: "unused".into(), ..Default::default() };
        vcx.update(|_, cx| editor.update(cx, |e, cx| e.set_diagnostics(&[diagnostic], cx)));
        let state = vcx.update(|_, cx| editor.read(cx).state.clone().unwrap());
        let popover = |vcx: &mut gpui::VisualTestContext| vcx.update(|_, cx| state.read(cx).diagnostic_popover().is_some());

        // The pointer resting on the squiggle.
        vcx.update(|_, cx| state.update(cx, |s, cx| s.set_selected_range_with_direction(5..6, false, cx)));
        vcx.run_until_parked();
        let caret = vcx.update(|_, cx| state.read(cx).prepaint_caret_geometry().unwrap().cursor_bounds());
        vcx.simulate_mouse_move(caret.center(), None, gpui::Modifiers::default());
        vcx.run_until_parked();
        assert!(!popover(&mut vcx), "pointer over the squiggle");

        // Asked for directly.
        vcx.update(|_, cx| {
            state.update(cx, |s, cx| {
                let entry = s.diagnostics().and_then(|set| set.for_offset(5)).cloned().expect("a diagnostic under the cursor");
                s.present_diagnostic(entry, cx);
            })
        });
        vcx.run_until_parked();
        assert!(!popover(&mut vcx), "presented directly");
    }

    #[gpui::test]
    fn symbol_preview_and_restore(cx: &mut gpui::TestAppContext) {
        let text = (0..200).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
        let (editor, mut vcx) = vim_editor(cx, &text);
        let selection = |vcx: &mut gpui::VisualTestContext| vcx.update(|_, cx| editor.read(cx).state.as_ref().unwrap().read(cx).selected_range());
        let before = selection(&mut vcx);
        let saved = vcx.update(|_, cx| editor.read(cx).view_state(cx)).unwrap();
        // Something else holds focus while previewing (Quick Open's field).
        let other = vcx.update(|window, cx| {
            let handle = cx.focus_handle();
            window.focus(&handle, cx);
            handle
        });
        let target = text.find("line 150").unwrap();
        vcx.update(|window, cx| editor.update(cx, |e, cx| e.go_to_offset(target, window, cx)));
        vcx.run_until_parked();
        assert_eq!(selection(&mut vcx).start, target, "the cursor (vim's block) is on the symbol");
        assert!(vcx.update(|window, _| other.is_focused(window)), "the preview didn't take focus");
        vcx.update(|window, cx| editor.update(cx, |e, cx| e.restore_view_state(saved, window, cx)));
        vcx.run_until_parked();
        assert_eq!(selection(&mut vcx), before, "back where it was");
        assert_eq!(vcx.update(|_, cx| editor.read(cx).cursor_for_test(cx).0), 0, "the cursor's row came back");
    }

    /// Turning vim off gives the editor plain keys at once; back on, it's in Normal mode.
    #[gpui::test]
    fn vim_turns_off_and_on_live(cx: &mut gpui::TestAppContext) {
        let (editor, mut vcx) = vim_editor(cx, "abc");
        let toggle = |vcx: &mut gpui::VisualTestContext, on: bool| {
            vcx.update(|window, cx| {
                let mut settings = crate::settings::Settings::defaults();
                settings.config.vim_mode = on;
                cx.set_global(settings);
                crate::extensions::configure(cx);
                editor.update(cx, |e, cx| e.settings_changed(window, cx));
            });
            vcx.run_until_parked();
        };
        toggle(&mut vcx, false);
        assert_eq!(mode_of(&editor, &mut vcx), None, "no badge");
        vcx.simulate_input("x");
        assert_eq!(text_of(&editor, &mut vcx), "xabc", "`x` types");
        toggle(&mut vcx, true);
        assert_eq!(mode_of(&editor, &mut vcx).as_deref(), Some("NORMAL"));
        // Vim picks up at the caret: on the `a` after the typed `x`.
        vcx.simulate_keystrokes("x");
        assert_eq!(text_of(&editor, &mut vcx), "xbc", "`x` deletes");
    }

    #[gpui::test]
    fn mouse_selections_and_visual_block(cx: &mut gpui::TestAppContext) {
        let (editor, mut vcx) = vim_editor(cx, "abcd\nefgh\nijkl!");
        let mode = |vcx: &mut gpui::VisualTestContext| mode_of(&editor, vcx);
        let select = |vcx: &mut gpui::VisualTestContext, range: std::ops::Range<usize>| {
            vcx.update(|_, cx| editor.read(cx).state.clone().unwrap().update(cx, |s, cx| s.set_selected_range(range, cx)));
            vcx.run_until_parked();
        };
        // A selection the editor made itself (a drag, a double click) is Visual mode.
        select(&mut vcx, 1..3);
        assert_eq!(mode(&mut vcx).as_deref(), Some("VISUAL"));
        vcx.simulate_keystrokes("d");
        assert_eq!(text_of(&editor, &mut vcx), "ad\nefgh\nijkl!", "the dragged characters, no more");
        // A caret (a click) goes back to Normal.
        select(&mut vcx, 4..6);
        assert_eq!(mode(&mut vcx).as_deref(), Some("VISUAL"));
        select(&mut vcx, 5..5);
        assert_eq!(mode(&mut vcx).as_deref(), Some("NORMAL"));
        // ⌃v: a block; `I` types on its first row and Esc copies that to the others.
        vcx.simulate_keystrokes("g g ctrl-v");
        assert_eq!(mode(&mut vcx).as_deref(), Some("VISUAL BLOCK"));
        vcx.simulate_keystrokes("j I X escape");
        assert_eq!(text_of(&editor, &mut vcx), "Xad\nXefgh\nijkl!");
        assert_eq!(mode(&mut vcx).as_deref(), Some("NORMAL"));
        vcx.simulate_keystrokes("ctrl-v j l d");
        assert_eq!(text_of(&editor, &mut vcx), "d\nfgh\nijkl!");
    }

    #[gpui::test]
    fn vim_keys_edit_the_real_editor(cx: &mut gpui::TestAppContext) {
        let (editor, mut vcx) = vim_editor(cx, "one two three\nsecond");
        assert_eq!(mode_of(&editor, &mut vcx).as_deref(), Some("NORMAL"));
        // Normal-mode letters edit through vim, not typing.
        vcx.simulate_keystrokes("d w");
        assert_eq!(text_of(&editor, &mut vcx), "two three\nsecond");
        // Insert mode types into the editor; Esc (which the editor binds too) comes back to vim.
        vcx.simulate_keystrokes("A");
        vcx.simulate_input("!");
        vcx.simulate_keystrokes("escape");
        assert_eq!(text_of(&editor, &mut vcx), "two three!\nsecond");
        assert_eq!(mode_of(&editor, &mut vcx).as_deref(), Some("NORMAL"));
        // dd, then undo through the editor's own history.
        vcx.simulate_keystrokes("d d");
        assert_eq!(text_of(&editor, &mut vcx), "second");
        vcx.simulate_keystrokes("u");
        vcx.run_until_parked();
        assert_eq!(text_of(&editor, &mut vcx), "two three!\nsecond");
        assert!(vcx.update(|_, cx| editor.read(cx).is_dirty()), "vim edits count as edits");
    }

    #[gpui::test]
    fn ex_commands_save_and_close(cx: &mut gpui::TestAppContext) {
        let (editor, mut vcx) = vim_editor(cx, "keep\ndrop");
        let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let sink = events.clone();
        vcx.update(|_, cx| {
            cx.subscribe(&editor, move |_, event: &FileEditorEvent, _| {
                if let FileEditorEvent::Close = event {
                    sink.borrow_mut().push("close");
                }
            })
            .detach();
        });
        vcx.simulate_keystrokes("j d d shift-;->: w enter");
        let path = vcx.update(|_, cx| editor.read(cx).abs.clone());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep", ":w wrote the file");
        assert!(!vcx.update(|_, cx| editor.read(cx).is_dirty()));
        vcx.simulate_keystrokes("shift-;->: q enter");
        assert_eq!(*events.borrow(), ["close"], ":q asks to close the tab");
    }

    #[gpui::test]
    fn grn_starts_a_rename(cx: &mut gpui::TestAppContext) {
        let (editor, mut vcx) = vim_editor(cx, "let x = 1;");
        let messages = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let sink = messages.clone();
        vcx.update(|_, cx| {
            cx.subscribe(&editor, move |_, event: &FileEditorEvent, _| {
                if let FileEditorEvent::Message(text, _) = event {
                    sink.borrow_mut().push(text.clone());
                }
            })
            .detach();
        });
        vcx.simulate_keystrokes("w g r n");
        // No server in this test: the rename path says so (and nothing was typed or changed).
        assert_eq!(*messages.borrow(), ["No language server for this file"]);
        assert_eq!(text_of(&editor, &mut vcx), "let x = 1;");
    }

    /// Opens the rename box directly (no server needed) and focuses it.
    fn open_rename_box(editor: &Entity<FileEditor>, vcx: &mut gpui::VisualTestContext) {
        vcx.update(|window, cx| {
            editor.update(cx, |e, cx| {
                let input = cx.new(|cx| TextInput::new("New name", cx));
                input.update(cx, |i, cx| {
                    i.set_text("x", cx);
                    i.focus(window, cx);
                });
                e.rename = Some((input, 4));
                cx.notify();
            });
        });
        vcx.run_until_parked();
    }

    #[gpui::test]
    fn escape_cancels_the_rename_box(cx: &mut gpui::TestAppContext) {
        let (editor, mut vcx) = vim_editor(cx, "let x = 1;");
        crate::text_input::bind_keys_for_test(&mut vcx);
        open_rename_box(&editor, &mut vcx);
        assert!(vcx.update(|_, cx| editor.read(cx).rename.is_some()));
        vcx.simulate_keystrokes("escape");
        assert!(vcx.update(|_, cx| editor.read(cx).rename.is_none()), "Esc closed the rename box");
        assert_eq!(text_of(&editor, &mut vcx), "let x = 1;");

        // A click somewhere else cancels it too.
        open_rename_box(&editor, &mut vcx);
        vcx.simulate_click(gpui::point(gpui::px(600.), gpui::px(400.)), gpui::Modifiers::none());
        assert!(vcx.update(|_, cx| editor.read(cx).rename.is_none()), "a click outside closed the rename box");
    }

    /// The completion list end to end, with words from the file (no language server needed).
    #[gpui::test]
    fn completion_list_opens_moves_closes_and_inserts(cx: &mut gpui::TestAppContext) {
        let dir = std::env::temp_dir().join(format!("scry-complete-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("notes.txt"), "tab_index tab_count other").unwrap();
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(crate::settings::Settings::defaults());
            crate::theme::Theme::dark_2026().install(cx);
            crate::actions::bind_keys(cx);
            crate::extensions::init(cx);
        });
        let manager = cx.new(|cx| crate::lsp::LspManager::new(crate::backend::test_backend(dir.clone(), cx), false));
        let weak = manager.downgrade();
        let root = dir.clone();
        let window = cx.add_window(move |window, cx| FileEditor::new(crate::backend::test_backend(&root, cx), "notes.txt".into(), Some(weak), window, cx));
        let editor = window.root(cx).unwrap();
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.update(|window, cx| editor.update(cx, |e, cx| e.focus(window, cx)));
        let shown = |vcx: &mut gpui::VisualTestContext| {
            vcx.run_until_parked();
            vcx.update(|_, cx| editor.read(cx).completion.as_ref().map(|m| (m.shown.iter().map(|i| i.label.clone()).collect::<Vec<_>>(), m.selected)))
        };

        vcx.simulate_keystrokes("o");
        vcx.simulate_input("ta");
        assert_eq!(shown(&mut vcx), Some((vec!["tab_count".to_string(), "tab_index".to_string()], 0)));
        vcx.simulate_keystrokes("down");
        assert_eq!(shown(&mut vcx).unwrap().1, 1, "down moves the selection (not the cursor)");
        vcx.simulate_keystrokes("up");
        assert_eq!(shown(&mut vcx).unwrap().1, 0);
        // Esc closes the list but stays in Insert mode; the next Esc is vim's.
        vcx.simulate_keystrokes("escape");
        assert_eq!(shown(&mut vcx), None);
        assert_eq!(mode_of(&editor, &mut vcx).as_deref(), Some("INSERT"));
        vcx.simulate_input("b_i");
        assert_eq!(shown(&mut vcx).map(|s| s.0), Some(vec!["tab_index".to_string()]), "fuzzy: b_i");
        vcx.simulate_keystrokes("enter");
        assert_eq!(text_of(&editor, &mut vcx), "tab_index tab_count other\ntab_index");
        assert_eq!(shown(&mut vcx), None);
        vcx.simulate_keystrokes("escape");
        assert_eq!(mode_of(&editor, &mut vcx).as_deref(), Some("NORMAL"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The disk check runs off the UI thread: a clean tab reloads, an edited one reports a
    /// conflict once per disk version, and a deleted file is marked.
    #[gpui::test]
    fn disk_changes_reload_or_raise_a_conflict(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let dir = std::env::temp_dir().join(format!("scry-disk-check-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(crate::settings::Settings::defaults());
            crate::theme::Theme::dark_2026().install(cx);
        });
        let root = dir.clone();
        let window = cx.add_window(move |window, cx| FileEditor::new(crate::backend::test_backend(&root, cx), "a.txt".into(), None, window, cx));
        let editor = window.root(cx).unwrap();
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let conflicts = std::rc::Rc::new(std::cell::Cell::new(0));
        let seen = conflicts.clone();
        vcx.update(|_, cx| {
            cx.subscribe(&editor, move |_, event, _| {
                if matches!(event, FileEditorEvent::DiskConflict) {
                    seen.set(seen.get() + 1);
                }
            })
            .detach()
        });
        let check = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, cx| editor.update(cx, |e, cx| e.check_disk(window, cx)));
            for _ in 0..10 {
                vcx.run_until_parked();
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };

        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        check(&mut vcx);
        assert_eq!(text_of(&editor, &mut vcx), "two\n", "a clean tab follows the disk");

        vcx.update(|window, cx| editor.update(cx, |e, cx| e.replace(0..0, "edit ".into(), window, cx)));
        std::fs::write(dir.join("a.txt"), "three\n").unwrap();
        check(&mut vcx);
        check(&mut vcx);
        assert_eq!(conflicts.get(), 1, "asked once for this disk version");
        assert_eq!(text_of(&editor, &mut vcx), "edit two\n", "unsaved edits are kept");

        std::fs::remove_file(dir.join("a.txt")).unwrap();
        check(&mut vcx);
        assert!(vcx.update(|_, cx| editor.read(cx).deleted));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The git gutter against the index: a modified line, then a deletion, then staging clears it.
    #[gpui::test]
    fn git_gutter_marks_changes_against_the_index(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let dir = std::env::temp_dir().join(format!("scry-gutter-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| scry_core::git::run(args, &dir).unwrap();
        git(&["init", "--quiet"]);
        std::fs::write(dir.join("a.txt"), "a\nb\nc\nd\n").unwrap();
        git(&["add", "a.txt"]);
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(crate::settings::Settings::defaults());
            crate::theme::Theme::dark_2026().install(cx);
        });
        let root = dir.clone();
        let window = cx.add_window(move |window, cx| FileEditor::new(crate::backend::test_backend(&root, cx), "a.txt".into(), None, window, cx));
        let editor = window.root(cx).unwrap();
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let settle = |vcx: &mut gpui::VisualTestContext| {
            for _ in 0..20 {
                vcx.executor().advance_clock(std::time::Duration::from_millis(150));
                vcx.run_until_parked();
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        };
        settle(&mut vcx);
        assert_eq!(vcx.update(|_, cx| editor.read(cx).git_base.clone()).as_deref(), Some("a\nb\nc\nd\n"));
        assert_eq!(vcx.update(|_, cx| editor.read(cx).gutter_marks(cx)), Vec::<std::ops::Range<usize>>::new());

        let replace = |vcx: &mut gpui::VisualTestContext, range: std::ops::Range<usize>, text: &str| {
            let text = text.to_string();
            vcx.update(|window, cx| {
                let state = editor.read(cx).state.clone().unwrap();
                state.update(cx, |s, cx| {
                    s.set_selected_range(range, cx);
                    s.replace(text, window, cx);
                });
            });
        };
        replace(&mut vcx, 2..3, "B"); // line 1 modified
        settle(&mut vcx);
        assert_eq!(vcx.update(|_, cx| editor.read(cx).gutter_marks(cx)), vec![2..4]);
        replace(&mut vcx, 6..8, ""); // "d\n" deleted at the end
        settle(&mut vcx);
        assert_eq!(text_of(&editor, &mut vcx), "a\nB\nc\n");
        assert_eq!(vcx.update(|_, cx| editor.read(cx).gutter_marks(cx)), vec![2..4, 6..6], "deletion marker below the last line");

        // Save and stage: the index matches, the marks go.
        vcx.update(|_, cx| editor.update(cx, |e, cx| e.save(cx))).unwrap();
        git(&["add", "a.txt"]);
        vcx.update(|window, cx| editor.update(cx, |e, cx| e.check_disk(window, cx)));
        settle(&mut vcx);
        assert_eq!(vcx.update(|_, cx| editor.read(cx).gutter_marks(cx)), Vec::<std::ops::Range<usize>>::new());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// ⌘K V and ⌘⇧V toggle the Markdown preview, before vim sees the `v`.
    #[gpui::test]
    fn markdown_preview_keys(cx: &mut gpui::TestAppContext) {
        let dir = std::env::temp_dir().join(format!("scry-preview-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("README.md"), "# Title\n\nSome `code`.\n").unwrap();
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(crate::settings::Settings::defaults());
            crate::theme::Theme::dark_2026().install(cx);
            crate::actions::bind_keys(cx);
            crate::extensions::init(cx);
        });
        let root = dir.clone();
        let window = cx.add_window(move |window, cx| FileEditor::new(crate::backend::test_backend(&root, cx), "README.md".into(), None, window, cx));
        let editor = window.root(cx).unwrap();
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.update(|window, cx| editor.update(cx, |e, cx| e.focus(window, cx)));
        let state = |vcx: &mut gpui::VisualTestContext| (vcx.update(|_, cx| editor.read(cx).preview), mode_of(&editor, vcx).unwrap_or_default());
        assert!(vcx.update(|_, cx| editor.read(cx).is_markdown()));

        vcx.simulate_keystrokes("cmd-k v");
        assert_eq!(state(&mut vcx), (Preview::Side, "NORMAL".to_string()), "side preview; `v` wasn't Visual mode");
        vcx.simulate_keystrokes("cmd-k v");
        assert_eq!(state(&mut vcx).0, Preview::Off, "again: back to the editor");
        vcx.simulate_keystrokes("cmd-shift-v");
        assert_eq!(state(&mut vcx).0, Preview::Only);
        // The preview alone still takes the keys (the tab holds focus).
        vcx.simulate_keystrokes("cmd-shift-v");
        assert_eq!(state(&mut vcx).0, Preview::Off);
        // A plain `v` is still Visual mode.
        vcx.simulate_keystrokes("v");
        assert_eq!(state(&mut vcx).1, "VISUAL");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The side preview follows the editor's scrolling, block by block.
    #[gpui::test]
    fn side_preview_follows_editor_scrolling(cx: &mut gpui::TestAppContext) {
        let dir = std::env::temp_dir().join(format!("scry-preview-sync-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut doc = String::new();
        for i in 0..60 {
            doc.push_str(&format!("## Section {i}\n\nParagraph {i} with `code`.\n\n"));
        }
        std::fs::write(dir.join("long.md"), &doc).unwrap();
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(crate::settings::Settings::defaults());
            crate::theme::Theme::dark_2026().install(cx);
            crate::actions::bind_keys(cx);
            crate::extensions::init(cx);
        });
        let root = dir.clone();
        let window = cx.add_window(move |window, cx| FileEditor::new(crate::backend::test_backend(&root, cx), "long.md".into(), None, window, cx));
        let editor = window.root(cx).unwrap();
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.update(|window, cx| editor.update(cx, |e, cx| e.focus(window, cx)));
        vcx.simulate_keystrokes("cmd-k v");
        vcx.run_until_parked();
        assert_eq!(vcx.update(|_, cx| editor.read(cx).md_preview.block_count()), 120, "a heading and a paragraph per section");

        // Scroll the editor so line 40 (`## Section 10`) is at the top.
        let line_height = vcx.update(|_, cx| editor.read(cx).state.as_ref().unwrap().read(cx).prepaint_caret_geometry().unwrap().line_height());
        vcx.update(|_, cx| {
            let state = editor.read(cx).state.clone().unwrap();
            state.update(cx, |s, cx| s.set_scroll_offset(gpui::point(px(0.), -line_height * 40.), cx));
        });
        for _ in 0..4 {
            vcx.run_until_parked();
            vcx.update(|window, _| window.refresh());
        }
        let top = vcx.update(|_, cx| editor.read(cx).md_preview.list.logical_scroll_top());
        assert_eq!(top.item_ix, 20, "the `## Section 10` block is at the top of the preview");

        // A wheel over the preview scrolls the editor with it, and the preview stays put.
        let bounds = vcx.update(|_, cx| editor.read(cx).split_bounds.get());
        let over_preview = gpui::point(bounds.origin.x + bounds.size.width * 0.75, bounds.origin.y + bounds.size.height * 0.5);
        vcx.simulate_event(gpui::ScrollEvent {
            position: over_preview,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-600.))),
            ..Default::default()
        });
        for _ in 0..4 {
            vcx.run_until_parked();
            vcx.update(|window, _| window.refresh());
        }
        let preview_line = vcx.update(|_, cx| editor.read(cx).md_preview.top_line()).unwrap();
        let editor_line = vcx.update(|_, cx| editor.read(cx).editor_top_line(cx)).unwrap();
        assert!(preview_line > 41.0, "the preview scrolled down: {preview_line}");
        assert!((editor_line - preview_line).abs() < 0.6, "the editor followed: editor {editor_line}, preview {preview_line}");
        for _ in 0..3 {
            vcx.run_until_parked();
            vcx.update(|window, _| window.refresh());
        }
        let settled = vcx.update(|_, cx| editor.read(cx).md_preview.top_line()).unwrap();
        assert!((settled - preview_line).abs() < 0.01, "no echo back to the preview: {preview_line} → {settled}");

        // Any other way the preview moves (its scrollbar sets the list's position) leads too.
        let settle = |vcx: &mut gpui::VisualTestContext| {
            for _ in 0..4 {
                vcx.run_until_parked();
                vcx.update(|window, _| window.refresh());
            }
        };
        vcx.update(|_, cx| editor.read(cx).md_preview.list.scroll_to(gpui::ListOffset { item_ix: 60, offset_in_item: px(0.) }));
        settle(&mut vcx);
        let editor_line = vcx.update(|_, cx| editor.read(cx).editor_top_line(cx)).unwrap();
        assert!((editor_line - 120.0).abs() < 0.6, "block 60 is `## Section 30` on line 120: editor at {editor_line}");

        // At the end both sides stop short (neither scrolls past its last line), each at its own
        // limit; the preview isn't pulled back to the editor's.
        vcx.update(|_, cx| editor.read(cx).md_preview.list.scroll_to(gpui::ListOffset { item_ix: 110, offset_in_item: px(0.) }));
        settle(&mut vcx);
        let preview_end = vcx.update(|_, cx| editor.read(cx).md_preview.list.logical_scroll_top());
        settle(&mut vcx);
        settle(&mut vcx);
        assert_eq!(vcx.update(|_, cx| editor.read(cx).md_preview.list.logical_scroll_top()), preview_end, "the preview stays at its end");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With sections folded, the preview still follows by file line (through the display map).
    #[gpui::test]
    fn side_preview_sync_counts_folded_lines(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let dir = std::env::temp_dir().join(format!("scry-preview-fold-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut doc = String::new();
        for i in 0..60 {
            doc.push_str(&format!("## Section {i}\n\nParagraph {i}.\n\n"));
        }
        std::fs::write(dir.join("long.md"), &doc).unwrap();
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(crate::settings::Settings::defaults());
            crate::theme::Theme::dark_2026().install(cx);
            crate::actions::bind_keys(cx);
            crate::extensions::init(cx);
        });
        let root = dir.clone();
        let window = cx.add_window(move |window, cx| FileEditor::new(crate::backend::test_backend(&root, cx), "long.md".into(), None, window, cx));
        let editor = window.root(cx).unwrap();
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.update(|window, cx| editor.update(cx, |e, cx| e.focus(window, cx)));
        vcx.simulate_keystrokes("cmd-k v");
        let frames = |vcx: &mut gpui::VisualTestContext| {
            for _ in 0..6 {
                vcx.executor().advance_clock(std::time::Duration::from_millis(200));
                vcx.run_until_parked();
                vcx.update(|window, _| window.refresh());
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        };
        frames(&mut vcx);
        // Fold sections 0–9: each then shows two rows (heading, blank line).
        let state = vcx.update(|_, cx| editor.read(cx).state.clone().unwrap());
        let folded = vcx.update(|_, cx| state.update(cx, |s, cx| (0..10).filter(|i| s.set_folded(i * 4, true, cx)).count()));
        assert_eq!(folded, 10, "section folds from the Markdown adapter");
        frames(&mut vcx);
        // Display row 20 is file line 40, `## Section 10`.
        let line_height = vcx.update(|_, cx| state.read(cx).prepaint_caret_geometry().unwrap().line_height());
        vcx.update(|_, cx| state.update(cx, |s, cx| s.set_scroll_offset(gpui::point(px(0.), -line_height * 20.), cx)));
        frames(&mut vcx);
        assert_eq!(vcx.update(|_, cx| editor.read(cx).editor_top_line(cx)), Some(40.0));
        assert_eq!(vcx.update(|_, cx| editor.read(cx).md_preview.list.logical_scroll_top().item_ix), 20, "`## Section 10` at the preview's top");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
