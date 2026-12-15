//! Extensions in the window (spec Article 13): the host, its config, the key bindings extensions
//! add, and the commands they run.
//!
//! Views that take keys from extensions (file tabs, diff views) implement [`scry_ext::Surface`]
//! and call the host through [`Extensions`]; the commands an extension asks for come back from
//! each call and the view runs them ([`global_action`] for the ones that aren't its own).

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{Action, App, KeyBinding, KeyBindingContextPredicate};
pub use scry_ext::{Command, CursorStyle, Host, KeyEvent, Position, Selection, SelectionCause, Status, StatusColor, SurfaceKind};

use crate::settings::Settings;

/// The app's extension host. Shared (not borrowed through GPUI) so a view can call it while it is
/// being updated itself; calls never nest (commands run after a call returns, spec 13.3).
#[derive(Clone)]
pub struct Extensions(pub Rc<RefCell<Host>>);

impl gpui::Global for Extensions {}

impl Extensions {
    pub fn get(cx: &App) -> Rc<RefCell<Host>> {
        cx.try_global::<Self>().map(|e| e.0.clone()).unwrap_or_else(|| Rc::new(RefCell::new(Host::new(None))))
    }

    /// The extension taking keys in this kind of surface, if any.
    pub fn owner(kind: SurfaceKind, cx: &App) -> Option<usize> {
        cx.try_global::<Self>()?.0.borrow().owner(kind)
    }

    /// The key-context identifiers of the extensions that are on, for the window's root (13.4).
    pub fn context_flags(cx: &App) -> Vec<String> {
        cx.try_global::<Self>().map(|e| e.0.borrow().context_flags()).unwrap_or_default()
    }

    /// Problems to show in the status bar (load errors, an extension that stopped).
    pub fn take_notes(cx: &App) -> Vec<String> {
        cx.try_global::<Self>().map(|e| e.0.borrow_mut().take_notes()).unwrap_or_default()
    }
}

/// Loads the built-in and user extensions, applies the config and binds their keys.
pub fn init(cx: &mut App) {
    // Tests leave the user's own cache and extensions alone.
    let cache = std::env::var_os("HOME")
        .filter(|_| !cfg!(test))
        .map(|home| std::path::PathBuf::from(home).join("Library/Caches/scry/extensions"));
    let mut host = Host::new(cache);
    host.load_builtins();
    if let Some(dir) = scry_core::config::Config::extensions_dir().filter(|_| !cfg!(test)) {
        host.load_dir(&dir);
    }
    let bindings: Vec<KeyBinding> = host
        .extensions()
        .iter()
        .flat_map(|e| e.manifest.keybindings.iter().map(move |b| (e.manifest.context_flag(), b.clone())))
        .filter_map(|(flag, binding)| {
            let action = global_action(&Command { id: binding.command.clone(), args: Vec::new() })?;
            // Only while the extension is on: its flag is on the window's root.
            let predicate = KeyBindingContextPredicate::parse(&format!("{flag} > ({})", binding.context)).ok()?;
            KeyBinding::load(&binding.key, action, Some(Rc::new(predicate)), false, None, cx).ok()
        })
        .collect();
    cx.bind_keys(bindings);
    cx.set_global(Extensions(Rc::new(RefCell::new(host))));
    configure(cx);
}

/// `[extensions]` (and `vim_mode`) in config.toml: each extension on or off, with its settings
/// (13.7). Returns whether anything changed.
pub fn configure(cx: &mut App) -> bool {
    let host = Extensions::get(cx);
    let config = cx.global::<Settings>().config.clone();
    let ids: Vec<String> = host.borrow().extensions().iter().map(|e| e.manifest.id.clone()).collect();
    let mut changed = false;
    for id in ids {
        changed |= host.borrow_mut().configure(&id, config.extension_enabled(&id), &config.extension_settings(&id));
    }
    changed
}

/// The app's own action for a command no surface handles (13.5).
pub fn global_action(command: &Command) -> Option<Box<dyn Action>> {
    use crate::actions::*;
    Some(match command.id.as_str() {
        "tab.next" => Box::new(NextTab),
        "tab.previous" => Box::new(PreviousTab),
        "pane.focus-other" => Box::new(FocusOtherPane),
        "focus.file-list" => Box::new(FocusFileList),
        "list.next" => Box::new(SelectNext),
        "list.previous" => Box::new(SelectPrevious),
        "list.first" => Box::new(SelectFirst),
        "list.last" => Box::new(SelectLast),
        "list.collapse" => Box::new(Collapse),
        "list.expand" => Box::new(Expand),
        "list.open" => Box::new(OpenSelected),
        "scm.discard" => Box::new(DiscardSelected),
        "diff.next-change" => Box::new(NextChange),
        "diff.previous-change" => Box::new(PreviousChange),
        _ => return None,
    })
}

/// A GPUI key press for an extension.
pub fn key_event(keystroke: &gpui::Keystroke) -> KeyEvent {
    let m = &keystroke.modifiers;
    KeyEvent {
        key: keystroke.key.clone(),
        key_char: keystroke.key_char.clone(),
        ctrl: m.control,
        alt: m.alt,
        shift: m.shift,
        cmd: m.platform,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::KeyContext;

    fn contexts(names: &[&str]) -> Vec<KeyContext> {
        names.iter().map(|n| KeyContext::parse(n).unwrap()).collect()
    }

    /// Vim's `j` in the file list is its manifest's binding, there only while vim is on (13.4).
    #[gpui::test]
    fn manifest_bindings_need_the_extension_on(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            cx.set_global(Settings::defaults());
            crate::actions::bind_keys(cx);
            init(cx);
            assert_eq!(Extensions::context_flags(cx), ["ext_vim"]);
            let keymap = cx.key_bindings();
            let keymap = keymap.borrow();
            let j = keymap
                .bindings()
                .find(|b| b.action().name() == "file_list::SelectNext" && b.keystrokes().len() == 1 && b.keystrokes()[0].inner().key == "j")
                .expect("vim binds j in the file list");
            let predicate = j.predicate().unwrap();
            assert!(predicate.eval(&contexts(&["Workspace ext_vim", "FileList"])));
            assert!(!predicate.eval(&contexts(&["Workspace", "FileList"])), "vim off");
            assert!(!predicate.eval(&contexts(&["Workspace ext_vim", "Terminal"])));
        });
    }

    /// `vim_mode = false` (or `[extensions] vim = false`) turns vim off without a restart.
    #[gpui::test]
    fn the_config_turns_extensions_off_and_on(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            cx.set_global(Settings::defaults());
            init(cx);
            assert!(Extensions::owner(SurfaceKind::FileEditor, cx).is_some());
            let mut settings = Settings::defaults();
            settings.config.vim_mode = false;
            cx.set_global(settings);
            assert!(configure(cx));
            assert_eq!(Extensions::owner(SurfaceKind::FileEditor, cx), None);
            assert!(Extensions::context_flags(cx).is_empty());
            cx.set_global(Settings::defaults());
            assert!(configure(cx));
            assert!(Extensions::owner(SurfaceKind::DiffView, cx).is_some());
        });
    }
}
