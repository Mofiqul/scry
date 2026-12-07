//! The editor's right-click menu as a native macOS menu (spec 9.2): AppKit's `NSMenu`, which has
//! the system's glass material, with each item's shortcut set as its key equivalent (GPUI Kit's
//! native menu leaves those out). Adapted from GPUI Kit's `native_menu/macos.rs` (Apache-2.0).
//!
//! Elsewhere the editor shows GPUI Kit's drawn `PopupMenu` instead.

use gpui::{Action, Keystroke};

/// One menu row.
pub enum Item {
    Action { label: &'static str, action: Box<dyn Action>, disabled: bool, shortcut: Option<Keystroke> },
    Separator,
}

/// A context menu row: label, action, disabled; `None` is a separator.
pub type MenuEntry = Option<(&'static str, Box<dyn Action>, bool)>;

/// The native menu's items, each with the shortcut bound to its action in `focus`'s context
/// (single keystrokes only: a native menu can't show a chord).
#[cfg(target_os = "macos")]
pub fn menu_items(entries: Vec<MenuEntry>, focus: &gpui::FocusHandle, window: &gpui::Window) -> Vec<Item> {
    entries
        .into_iter()
        .map(|entry| match entry {
            None => Item::Separator,
            Some((label, action, disabled)) => {
                let shortcut = window
                    .bindings_for_action_in(action.as_ref(), focus)
                    .into_iter()
                    .find(|b| b.keystrokes().len() == 1)
                    .map(|b| b.keystrokes()[0].inner().clone());
                Item::Action { label, action, disabled, shortcut }
            }
        })
        .collect()
}

/// AppKit's key equivalent for a keystroke: the key's character (lowercase; function keys are
/// AppKit's private-use characters) and the modifiers. `None` for keys a menu can't show.
pub fn key_equivalent(keystroke: &Keystroke) -> Option<(String, Modifiers)> {
    let key = keystroke.key.as_str();
    let character = match key {
        "enter" => "\r".to_string(),
        "tab" => "\t".to_string(),
        "escape" => "\u{1b}".to_string(),
        "backspace" => "\u{8}".to_string(),
        "delete" => "\u{7f}".to_string(),
        "space" => " ".to_string(),
        "up" => '\u{F700}'.to_string(),
        "down" => '\u{F701}'.to_string(),
        "left" => '\u{F702}'.to_string(),
        "right" => '\u{F703}'.to_string(),
        // NSF1FunctionKey is U+F704, then one per key.
        f if f.len() > 1 && f.starts_with('f') && f[1..].chars().all(|c| c.is_ascii_digit()) => {
            let n: u32 = f[1..].parse().ok()?;
            if !(1..=20).contains(&n) {
                return None;
            }
            char::from_u32(0xF704 + n - 1)?.to_string()
        }
        k if k.chars().count() == 1 => k.to_lowercase(),
        _ => return None,
    };
    let m = &keystroke.modifiers;
    Some((character, Modifiers { command: m.platform, option: m.alt, control: m.control, shift: m.shift }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers {
    pub command: bool,
    pub option: bool,
    pub control: bool,
    pub shift: bool,
}

#[cfg(target_os = "macos")]
pub use macos::show;

#[cfg(target_os = "macos")]
mod macos {
    use std::cell::Cell;

    use gpui::{Action, App, FocusHandle, Pixels, Point, Window};
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, NSObject};
    use objc2::{AnyThread, DefinedClass, MainThreadMarker, define_class, msg_send, sel};
    use objc2_app_kit::{NSEventModifierFlags, NSMenu, NSMenuItem, NSView};
    use objc2_foundation::{NSPoint, NSString};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    use super::{Item, key_equivalent};

    struct TargetIvars {
        selected: Cell<isize>,
    }

    define_class!(
        // Receives the menu item's action and records which item (its tag) was picked.
        #[unsafe(super(NSObject))]
        #[name = "ScryContextMenuTarget"]
        #[ivars = TargetIvars]
        struct Target;

        impl Target {
            #[unsafe(method(menuItemClicked:))]
            fn menu_item_clicked(&self, sender: &NSMenuItem) {
                self.ivars().selected.set(sender.tag());
            }
        }
    );

    impl Target {
        fn new() -> Retained<Self> {
            let this = Self::alloc().set_ivars(TargetIvars { selected: Cell::new(-1) });
            unsafe { msg_send![super(this), init] }
        }
    }

    /// Shows the menu at `position` (window coordinates); the picked item's action is dispatched
    /// with `focus` focused. AppKit's tracking loop runs from a foreground task so GPUI isn't
    /// borrowed while the menu is open.
    pub fn show(items: Vec<Item>, focus: FocusHandle, position: Point<Pixels>, window: &mut Window, cx: &mut App) {
        let Some(view) = ns_view(window) else { return };
        let handle = Window::window_handle(window);
        cx.spawn(async move |cx| {
            let action = run(view, &items, position);
            cx.update(move |app| {
                let _ = handle.update(app, move |_, window, app| {
                    focus.focus(window, app);
                    if let Some(action) = action {
                        window.dispatch_action(action, app);
                    }
                    // Wake GPUI after AppKit's loop so the window repaints and takes clicks again.
                    window.refresh();
                });
            });
        })
        .detach();
    }

    fn run(view: usize, items: &[Item], position: Point<Pixels>) -> Option<Box<dyn Action>> {
        let mtm = MainThreadMarker::new()?;
        // SAFETY: the pointer came from the window's AppKit handle, and the window outlives this
        // synchronous call.
        let view: &NSView = unsafe { &*(view as *const NSView) };
        let target = Target::new();
        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);
        let mut actions: Vec<&Box<dyn Action>> = Vec::new();
        for item in items {
            match item {
                Item::Separator => menu.addItem(&NSMenuItem::separatorItem(mtm)),
                Item::Action { label, action, disabled, shortcut } => {
                    let ns_item = NSMenuItem::new(mtm);
                    unsafe {
                        ns_item.setTitle(&NSString::from_str(label));
                        ns_item.setEnabled(!*disabled);
                        if let Some((key, mods)) = shortcut.as_ref().and_then(key_equivalent) {
                            ns_item.setKeyEquivalent(&NSString::from_str(&key));
                            let mut mask = NSEventModifierFlags::empty();
                            for (on, flag) in [
                                (mods.command, NSEventModifierFlags::Command),
                                (mods.option, NSEventModifierFlags::Option),
                                (mods.control, NSEventModifierFlags::Control),
                                (mods.shift, NSEventModifierFlags::Shift),
                            ] {
                                if on {
                                    mask |= flag;
                                }
                            }
                            ns_item.setKeyEquivalentModifierMask(mask);
                        }
                        if !*disabled {
                            ns_item.setTag(actions.len() as isize);
                            actions.push(action);
                            ns_item.setTarget(Some(&target as &AnyObject));
                            ns_item.setAction(Some(sel!(menuItemClicked:)));
                        }
                    }
                    menu.addItem(&ns_item);
                }
            }
        }
        // GPUI's origin is the top-left; AppKit views count from the bottom-left.
        let height = view.bounds().size.height;
        let location = NSPoint::new(f32::from(position.x) as f64, height - f32::from(position.y) as f64);
        menu.popUpMenuPositioningItem_atLocation_inView(None, location, Some(view));
        let tag = target.ivars().selected.get();
        (tag >= 0).then(|| actions.get(tag as usize).map(|a| a.boxed_clone())).flatten()
    }

    fn ns_view(window: &Window) -> Option<usize> {
        let handle = HasWindowHandle::window_handle(window).ok()?;
        let RawWindowHandle::AppKit(handle) = handle.as_raw() else { return None };
        Some(handle.ns_view.as_ptr() as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eq(text: &'static str) -> Option<(String, Modifiers)> {
        key_equivalent(&Keystroke::parse(text).ok().expect("a keystroke"))
    }

    #[test]
    fn key_equivalents() {
        assert_eq!(eq("cmd-x"), Some(("x".into(), Modifiers { command: true, ..Default::default() })));
        assert_eq!(eq("cmd-alt-c"), Some(("c".into(), Modifiers { command: true, option: true, ..Default::default() })));
        assert_eq!(eq("cmd-."), Some((".".into(), Modifiers { command: true, ..Default::default() })));
        assert_eq!(eq("f2"), Some(('\u{F705}'.to_string(), Modifiers::default())), "NSF2FunctionKey");
        assert_eq!(eq("f12").map(|e| e.0), Some('\u{F70F}'.to_string()));
        assert_eq!(eq("cmd-shift-v"), Some(("v".into(), Modifiers { command: true, shift: true, ..Default::default() })));
        assert_eq!(eq("pagedown"), None, "not something a menu shows");
    }
}
