//! Scry's extension host (spec Article 13): WebAssembly components on wasmtime, against the API
//! in `wit/scry-ext.wit`.
//!
//! The app loads extensions into a [`Host`], then calls them for its surfaces (a file tab's editor,
//! a diff view) with a [`Surface`] that reads and changes the view. Each call runs with an
//! instruction budget; an extension that traps or runs out is turned off. Commands an extension
//! asks for are returned for the app to run after the call (spec 13.3).

pub mod builtin;
pub mod manifest;

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::{Arc, Mutex, OnceLock};

use wasmtime::component::{Component, HasSelf, Linker, ResourceTable};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};

pub use manifest::{KeyBinding, Manifest};

mod bindings {
    wasmtime::component::bindgen!({
        path: "../../wit",
        world: "client",
        imports: { default: trappable },
    });
}

use bindings::scry::ext::types as wit;

/// About a second's work: enough for any key on a large file, not enough to hang the window.
const FUEL_PER_CALL: u64 = 2_000_000_000;

pub type SurfaceId = u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SurfaceKind {
    FileEditor,
    DiffView,
}

impl SurfaceKind {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "file-editor" => Some(Self::FileEditor),
            "diff-view" => Some(Self::DiffView),
            _ => None,
        }
    }
}

/// A row and a byte column in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Hash)]
pub struct Position {
    pub row: usize,
    pub col: usize,
}

impl Position {
    pub fn new(row: usize, col: usize) -> Self {
        Self { row, col }
    }
}

/// From `start` to `end` (exclusive); `reversed` puts the caret at the start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    pub start: Position,
    pub end: Position,
    pub reversed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorStyle {
    /// The character under the caret.
    Block,
    Bar,
    Underline,
}

/// The theme's mode colours (spec 4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusColor {
    Normal,
    Visual,
    Search,
    Command,
}

/// A surface's status-bar badge and command line (spec 13.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub label: String,
    pub color: StatusColor,
    pub line: Option<String>,
}

/// A key press as GPUI names it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KeyEvent {
    pub key: String,
    pub key_char: Option<String>,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub cmd: bool,
}

/// Why a surface's selection changed without the extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionCause {
    Mouse { clicks: u32, released: bool },
    Moved,
    Reset,
}

/// A Scry command an extension asked for (spec 13.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    pub id: String,
    pub args: Vec<String>,
}

impl Command {
    /// The first argument as a count (`editor.undo 3`), 1 when missing.
    pub fn count(&self) -> usize {
        self.args.first().and_then(|a| a.parse().ok()).unwrap_or(1).max(1)
    }
}

/// The view a call is about, as the app gives it to an extension (spec 13.3).
pub trait Surface {
    fn kind(&self) -> SurfaceKind;
    fn line_count(&mut self) -> usize;
    /// `None` for rows without text (a diff's filler and fold rows).
    fn line(&mut self, row: usize) -> Option<String>;
    /// All the text, lines joined with `\n`.
    fn text(&mut self) -> String;
    fn page_rows(&mut self) -> usize;
    fn selections(&mut self) -> Vec<Selection>;
    fn caret(&mut self) -> Position;
    fn set_selections(&mut self, selections: Vec<Selection>, caret: Position, style: CursorStyle);
    /// Replaces a range as one undo step.
    fn edit(&mut self, start: Position, end: Position, text: String);
    fn set_typing(&mut self, on: bool);
    fn typing(&mut self) -> bool;
    fn clipboard_read(&mut self) -> Option<String>;
    fn clipboard_write(&mut self, text: String);
    fn set_status(&mut self, status: Status);
    fn message(&mut self, text: String, error: bool);
}

/// A call's result and the commands it asked for, to run in order.
#[derive(Debug)]
pub struct Outcome<T> {
    pub value: T,
    pub commands: Vec<Command>,
}

// MARK: Engine and compiled components

fn engine() -> &'static Engine {
    static ENGINE: OnceLock<Engine> = OnceLock::new();
    ENGINE.get_or_init(|| {
        let mut config = Config::new();
        config.consume_fuel(true);
        Engine::new(&config).expect("wasmtime engine")
    })
}

/// Compiles a component, or takes it from the process's or the disk cache (spec 13.2).
fn compile(wasm: &[u8], cache_dir: Option<&Path>) -> anyhow::Result<Component> {
    static COMPILED: OnceLock<Mutex<HashMap<u64, Component>>> = OnceLock::new();
    let engine = engine();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    wasm.hash(&mut hasher);
    engine.precompile_compatibility_hash().hash(&mut hasher);
    let key = hasher.finish();
    let compiled = COMPILED.get_or_init(Default::default);
    let cached = cache_dir.map(|dir| dir.join(format!("{key:016x}.cwasm")));
    let in_memory = compiled.lock().unwrap().get(&key).cloned();
    // SAFETY: the file is one this host wrote (`serialize`) for this engine's configuration, which
    // is part of its name.
    let from_disk = || cached.as_ref().filter(|p| p.is_file()).and_then(|p| unsafe { Component::deserialize_file(engine, p) }.ok());
    let component = match in_memory.or_else(from_disk) {
        Some(component) => component,
        None => Component::new(engine, wasm).map_err(|e| anyhow::anyhow!("{e:#}"))?,
    };
    if let Some(path) = cached.as_ref().filter(|p| !p.is_file())
        && let (Some(dir), Ok(bytes)) = (path.parent(), component.serialize())
    {
        let _ = std::fs::create_dir_all(dir);
        let tmp = path.with_extension("tmp");
        if std::fs::write(&tmp, bytes).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
    compiled.lock().unwrap().insert(key, component.clone());
    Ok(component)
}

// MARK: Store data and imports

/// The surface of the call in progress. Only set for the length of a call made on the main
/// thread (`Host::call`), which is also the only place it's used.
struct SurfacePtr(NonNull<dyn Surface + 'static>);

// SAFETY: see `SurfacePtr`: never used outside the call that set it, on the thread making it.
unsafe impl Send for SurfacePtr {}

struct Data {
    wasi: WasiCtx,
    table: ResourceTable,
    surface: Option<SurfacePtr>,
    commands: Vec<Command>,
    config: Arc<str>,
    id: String,
}

impl WasiView for Data {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView { ctx: &mut self.wasi, table: &mut self.table }
    }
}

impl Data {
    fn surface(&mut self) -> wasmtime::Result<&mut dyn Surface> {
        match &mut self.surface {
            // SAFETY: the pointer is live for the whole call (`Host::call`), and the store is only
            // reached through `&mut`, so this is the only reference to the surface meanwhile.
            Some(ptr) => Ok(unsafe { ptr.0.as_mut() }),
            None => Err(wasmtime::Error::msg("no surface in this call")),
        }
    }
}

fn to_wit_position(p: Position) -> wit::Position {
    wit::Position { row: p.row as u32, col: p.col as u32 }
}

fn from_wit_position(p: wit::Position) -> Position {
    Position { row: p.row as usize, col: p.col as usize }
}

impl bindings::scry::ext::types::Host for Data {}

impl bindings::scry::ext::surface::Host for Data {
    fn kind(&mut self) -> wasmtime::Result<wit::SurfaceKind> {
        Ok(match self.surface()?.kind() {
            SurfaceKind::FileEditor => wit::SurfaceKind::FileEditor,
            SurfaceKind::DiffView => wit::SurfaceKind::DiffView,
        })
    }

    fn line_count(&mut self) -> wasmtime::Result<u32> {
        Ok(self.surface()?.line_count() as u32)
    }

    fn line(&mut self, row: u32) -> wasmtime::Result<Option<String>> {
        Ok(self.surface()?.line(row as usize))
    }

    fn text(&mut self) -> wasmtime::Result<String> {
        Ok(self.surface()?.text())
    }

    fn page_rows(&mut self) -> wasmtime::Result<u32> {
        Ok(self.surface()?.page_rows() as u32)
    }

    fn selections(&mut self) -> wasmtime::Result<Vec<wit::Selection>> {
        Ok(self
            .surface()?
            .selections()
            .into_iter()
            .map(|s| wit::Selection { start: to_wit_position(s.start), end: to_wit_position(s.end), reversed: s.reversed })
            .collect())
    }

    fn caret(&mut self) -> wasmtime::Result<wit::Position> {
        Ok(to_wit_position(self.surface()?.caret()))
    }

    fn set_selections(&mut self, selections: Vec<wit::Selection>, caret: wit::Position, style: wit::CursorStyle) -> wasmtime::Result<()> {
        let selections = selections
            .into_iter()
            .map(|s| Selection { start: from_wit_position(s.start), end: from_wit_position(s.end), reversed: s.reversed })
            .collect();
        let style = match style {
            wit::CursorStyle::Block => CursorStyle::Block,
            wit::CursorStyle::Bar => CursorStyle::Bar,
            wit::CursorStyle::Underline => CursorStyle::Underline,
        };
        self.surface()?.set_selections(selections, from_wit_position(caret), style);
        Ok(())
    }

    fn edit(&mut self, start: wit::Position, end: wit::Position, text: String) -> wasmtime::Result<()> {
        self.surface()?.edit(from_wit_position(start), from_wit_position(end), text);
        Ok(())
    }

    fn set_typing(&mut self, on: bool) -> wasmtime::Result<()> {
        self.surface()?.set_typing(on);
        Ok(())
    }

    fn typing(&mut self) -> wasmtime::Result<bool> {
        Ok(self.surface()?.typing())
    }
}

impl bindings::scry::ext::host::Host for Data {
    fn clipboard_read(&mut self) -> wasmtime::Result<Option<String>> {
        Ok(self.surface()?.clipboard_read())
    }

    fn clipboard_write(&mut self, text: String) -> wasmtime::Result<()> {
        self.surface()?.clipboard_write(text);
        Ok(())
    }

    fn set_status(&mut self, label: String, color: wit::StatusColor, line: Option<String>) -> wasmtime::Result<()> {
        let color = match color {
            wit::StatusColor::Normal => StatusColor::Normal,
            wit::StatusColor::Visual => StatusColor::Visual,
            wit::StatusColor::Search => StatusColor::Search,
            wit::StatusColor::Command => StatusColor::Command,
        };
        self.surface()?.set_status(Status { label, color, line });
        Ok(())
    }

    fn message(&mut self, text: String, error: bool) -> wasmtime::Result<()> {
        self.surface()?.message(text, error);
        Ok(())
    }

    fn execute(&mut self, id: String, args: Vec<String>) -> wasmtime::Result<()> {
        self.commands.push(Command { id, args });
        Ok(())
    }

    fn config(&mut self) -> wasmtime::Result<String> {
        Ok(self.config.to_string())
    }

    fn log(&mut self, text: String) -> wasmtime::Result<()> {
        eprintln!("[{}] {text}", self.id);
        Ok(())
    }
}

// MARK: Extensions

struct Client {
    store: Store<Data>,
    exports: bindings::Client,
}

impl Client {
    fn instantiate(id: &str, component: &Component, config: Arc<str>) -> anyhow::Result<Self> {
        let engine = engine();
        let mut linker: Linker<Data> = Linker::new(engine);
        wasmtime_wasi::p2::add_to_linker_sync(&mut linker).map_err(|e| anyhow::anyhow!("{e:#}"))?;
        bindings::Client::add_to_linker::<Data, HasSelf<Data>>(&mut linker, |data| data).map_err(|e| anyhow::anyhow!("{e:#}"))?;
        // No files, network, environment or arguments: only stderr, for panics (spec 13.2).
        let wasi = WasiCtx::builder().inherit_stderr().build();
        let data = Data { wasi, table: ResourceTable::new(), surface: None, commands: Vec::new(), config, id: id.to_string() };
        let mut store = Store::new(engine, data);
        store.set_fuel(FUEL_PER_CALL).map_err(|e| anyhow::anyhow!("{e:#}"))?;
        let exports = bindings::Client::instantiate(&mut store, component, &linker).map_err(|e| anyhow::anyhow!("{e:#}"))?;
        Ok(Self { store, exports })
    }
}

pub struct Extension {
    pub manifest: Manifest,
    pub builtin: bool,
    /// Off in the config, or turned off after a failure.
    enabled: bool,
    /// Why it isn't running (a load error, a trap, the budget ran out).
    pub error: Option<String>,
    client: Option<Client>,
    config: Arc<str>,
}

impl Extension {
    /// On and running.
    pub fn is_active(&self) -> bool {
        self.enabled && self.error.is_none() && self.client.is_some()
    }

    pub fn takes_keys_in(&self, kind: SurfaceKind) -> bool {
        self.is_active() && self.manifest.surface_kinds().any(|k| k == kind)
    }
}

/// The extensions loaded into the app.
#[derive(Default)]
pub struct Host {
    extensions: Vec<Extension>,
    cache_dir: Option<PathBuf>,
    /// Problems not yet shown (load errors, traps), for the status bar.
    notes: Vec<String>,
    /// Instructions per call (fuel).
    budget: u64,
}

impl Host {
    /// `cache_dir`: where compiled components are kept between launches (none in tests).
    pub fn new(cache_dir: Option<PathBuf>) -> Self {
        Self { extensions: Vec::new(), cache_dir, notes: Vec::new(), budget: FUEL_PER_CALL }
    }

    /// Loads the extensions compiled into the app (spec 13.1).
    pub fn load_builtins(&mut self) {
        for builtin in builtin::BUILTINS {
            match Manifest::parse(builtin.manifest) {
                Ok(manifest) => self.load(manifest, Some(builtin.client), true),
                Err(error) => self.notes.push(format!("Built-in extension: {error:#}")),
            }
        }
    }

    /// A smaller budget, to test running out.
    #[doc(hidden)]
    pub fn set_budget(&mut self, fuel: u64) {
        self.budget = fuel;
    }

    pub fn extensions(&self) -> &[Extension] {
        &self.extensions
    }

    pub fn extension(&self, id: &str) -> Option<&Extension> {
        self.extensions.iter().find(|e| e.manifest.id == id)
    }

    /// Takes the problems to show in the status bar.
    pub fn take_notes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notes)
    }

    /// Adds an extension from its manifest and client component. One with the same id is replaced
    /// (a user extension over a built-in, spec 13.1). Failures are kept on the extension and noted.
    pub fn load(&mut self, manifest: Manifest, client: Option<&[u8]>, builtin: bool) {
        let id = manifest.id.clone();
        if let Some(old) = self.extensions.iter().position(|e| e.manifest.id == id) {
            self.extensions.remove(old);
        }
        let config: Arc<str> = Arc::from("{}");
        let mut extension = Extension { manifest, builtin, enabled: true, error: None, client: None, config: config.clone() };
        if let Some(wasm) = client {
            match compile(wasm, self.cache_dir.as_deref()).and_then(|c| Client::instantiate(&id, &c, config)) {
                Ok(client) => extension.client = Some(client),
                Err(error) => extension.error = Some(format!("{error:#}")),
            }
        }
        self.extensions.push(extension);
        let index = self.extensions.len() - 1;
        if self.extensions[index].client.is_some() {
            self.call(index, None, |exports, store| exports.call_init(store));
        }
        if let Some(error) = &self.extensions[index].error {
            self.notes.push(format!("Extension {id}: {error}"));
        }
    }

    /// Loads every `<dir>/<id>/extension.toml` with its client component (user extensions,
    /// spec 13.1). A broken one is noted and skipped.
    pub fn load_dir(&mut self, dir: &Path) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.join("extension.toml").is_file()).collect();
        dirs.sort();
        for dir in dirs {
            let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let loaded = std::fs::read_to_string(dir.join("extension.toml"))
                .map_err(anyhow::Error::from)
                .and_then(|text| Manifest::parse(&text))
                .and_then(|manifest| {
                    let wasm = match &manifest.client {
                        Some(file) => Some(std::fs::read(dir.join(file)).map_err(|e| anyhow::anyhow!("{file}: {e}"))?),
                        None => None,
                    };
                    Ok((manifest, wasm))
                });
            match loaded {
                Ok((manifest, wasm)) => self.load(manifest, wasm.as_deref(), false),
                Err(error) => self.notes.push(format!("Extension {name}: {error:#}")),
            }
        }
    }

    /// Turns an extension on or off and gives it its settings (JSON, spec 13.7). Returns whether
    /// anything changed. Turning one back on clears a failure, so a config reload retries it.
    pub fn configure(&mut self, id: &str, enabled: bool, config: &str) -> bool {
        let Some(index) = self.extensions.iter().position(|e| e.manifest.id == id) else { return false };
        let extension = &mut self.extensions[index];
        let changed = extension.enabled != enabled || &*extension.config != config;
        extension.enabled = enabled;
        if enabled && extension.error.is_some() && extension.client.is_some() {
            extension.error = None;
        }
        if &*extension.config != config {
            extension.config = Arc::from(config);
            if let Some(client) = &mut extension.client {
                client.store.data_mut().config = extension.config.clone();
            }
            if extension.is_active() {
                self.call(index, None, |exports, store| exports.call_config_changed(store));
            }
        }
        changed
    }

    /// The extension that takes keys in this kind of surface: the first active one listing it.
    pub fn owner(&self, kind: SurfaceKind) -> Option<usize> {
        self.extensions.iter().position(|e| e.takes_keys_in(kind))
    }

    /// The key-context flags of the active extensions (their bindings require them, spec 13.4).
    pub fn context_flags(&self) -> Vec<String> {
        self.extensions.iter().filter(|e| e.is_active()).map(|e| e.manifest.context_flag()).collect()
    }

    /// Runs one export with `surface` reachable from the imports. A trap or an exhausted budget
    /// turns the extension off and returns `None`.
    fn call<R>(
        &mut self,
        index: usize,
        surface: Option<&mut dyn Surface>,
        f: impl FnOnce(&bindings::Client, &mut Store<Data>) -> wasmtime::Result<R>,
    ) -> Option<Outcome<R>> {
        let extension = self.extensions.get_mut(index)?;
        let client = extension.client.as_mut()?;
        let store = &mut client.store;
        // SAFETY: only the lifetime is erased; the pointer is cleared below, before `surface`'s
        // borrow ends, and nothing else keeps it.
        let ptr = surface.map(|s| SurfacePtr(unsafe {
            std::mem::transmute::<NonNull<dyn Surface + '_>, NonNull<dyn Surface + 'static>>(NonNull::from(s))
        }));
        store.data_mut().surface = ptr;
        store.data_mut().commands.clear();
        let fueled = store.set_fuel(self.budget);
        let result = fueled.and_then(|()| f(&client.exports, store));
        store.data_mut().surface = None;
        let commands = std::mem::take(&mut store.data_mut().commands);
        match result {
            Ok(value) => Some(Outcome { value, commands }),
            Err(error) => {
                let out_of_fuel = store.get_fuel().is_ok_and(|fuel| fuel == 0);
                let why = if out_of_fuel { "took too long".to_string() } else { format!("{error:#}") };
                let id = extension.manifest.id.clone();
                extension.error = Some(why.clone());
                // A trapped instance can't be called again: drop it, and reload to retry.
                extension.client = None;
                self.notes.push(format!("Extension {id} stopped: {why}"));
                None
            }
        }
    }

    // MARK: Surface calls (spec 13.3)

    pub fn surface_opened(&mut self, owner: usize, id: SurfaceId, surface: &mut dyn Surface) -> Option<Outcome<()>> {
        let kind = to_wit_kind(surface.kind());
        self.call(owner, Some(surface), |exports, store| exports.call_surface_opened(store, id, kind))
    }

    pub fn surface_closed(&mut self, owner: usize, id: SurfaceId) {
        self.call(owner, None, |exports, store| exports.call_surface_closed(store, id));
    }

    /// Whether the extension used the key.
    pub fn key(&mut self, owner: usize, id: SurfaceId, surface: &mut dyn Surface, event: &KeyEvent) -> Option<Outcome<bool>> {
        let event = wit::KeyEvent {
            key: event.key.clone(),
            key_char: event.key_char.clone(),
            ctrl: event.ctrl,
            alt: event.alt,
            shift: event.shift,
            cmd: event.cmd,
        };
        self.call(owner, Some(surface), |exports, store| exports.call_key(store, id, &event))
    }

    pub fn selection_changed(&mut self, owner: usize, id: SurfaceId, surface: &mut dyn Surface, cause: SelectionCause) -> Option<Outcome<()>> {
        let cause = match cause {
            SelectionCause::Mouse { clicks, released } => wit::SelectionCause::Mouse(wit::Mouse { clicks, released }),
            SelectionCause::Moved => wit::SelectionCause::Moved,
            SelectionCause::Reset => wit::SelectionCause::Reset,
        };
        self.call(owner, Some(surface), |exports, store| exports.call_selection_changed(store, id, cause))
    }

    /// The extension's state for a surface, to give back with [`Self::restore_state`] (no surface
    /// is reachable meanwhile).
    pub fn save_state(&mut self, owner: usize, id: SurfaceId) -> Option<Vec<u8>> {
        self.call(owner, None, |exports, store| exports.call_save_state(store, id)).map(|o| o.value)
    }

    pub fn restore_state(&mut self, owner: usize, id: SurfaceId, surface: &mut dyn Surface, state: &[u8]) -> Option<Outcome<()>> {
        self.call(owner, Some(surface), |exports, store| exports.call_restore_state(store, id, state))
    }
}

fn to_wit_kind(kind: SurfaceKind) -> wit::SurfaceKind {
    match kind {
        SurfaceKind::FileEditor => wit::SurfaceKind::FileEditor,
        SurfaceKind::DiffView => wit::SurfaceKind::DiffView,
    }
}

#[cfg(test)]
mod tests;
