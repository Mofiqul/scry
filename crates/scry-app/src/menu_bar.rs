//! The local daemon's menu bar item (macOS): while the Scry server runs, even with the app
//! closed, an icon in the menu bar shows what it's doing, which build it runs, and lets it be
//! opened or quit. The daemon's main thread runs AppKit for it; the server runs on others.

use scry_server::Summary;

/// The status line: what the server is doing.
pub fn status_line(summary: Summary) -> String {
    let count = |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let mut parts = vec![count(summary.terminals, "terminal", "terminals")];
    if summary.working > 0 {
        parts.push(format!("{} working", count(summary.working, "agent", "agents")));
    }
    parts.push(if summary.clients == 0 { "no window connected".to_string() } else { format!("{} connected", count(summary.clients, "window", "windows")) });
    parts.join(" · ")
}

/// The version line and whether the installed app is newer than the build this server runs.
pub fn version_lines(running: &str, installed: &str) -> (String, String) {
    let short = running.rsplit('-').next().filter(|_| running.contains('-')).map(|s| &s[s.len().saturating_sub(6)..]);
    let version = match short {
        Some(build) => format!("Version {} (build {build})", scry_proto::VERSION),
        None => format!("Version {}", scry_proto::VERSION),
    };
    let freshness = if running == installed {
        "Same build as the installed app".to_string()
    } else {
        "The installed app is newer: quit the server to update it".to_string()
    };
    (version, freshness)
}

/// What quitting ends, for the confirmation; `None` when nothing would be lost.
pub fn quit_consequences(summary: Summary) -> Option<String> {
    let count = |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let mut parts = Vec::new();
    if summary.terminals > 0 {
        parts.push(format!("{} {}", count(summary.terminals, "terminal", "terminals"), if summary.terminals == 1 { "stops" } else { "stop" }));
    }
    if summary.working > 0 {
        parts.push(format!("{} working now {}", count(summary.working, "agent", "agents"), if summary.working == 1 { "stops" } else { "stop" }));
    }
    if summary.clients > 0 {
        parts.push(format!("{} {}", count(summary.clients, "open window", "open windows"), if summary.clients == 1 { "disconnects" } else { "disconnect" }));
    }
    let text = match parts.len() {
        0 => return None,
        1 => parts.remove(0),
        _ => {
            let last = parts.pop().unwrap();
            format!("{}, and {last}", parts.join(", "))
        }
    };
    Some(format!("{}{}.", text[..1].to_uppercase(), &text[1..]))
}

/// Opens the app: its bundle (so it's one instance with the Dock's; the outer one, as the daemon
/// runs from a helper bundle inside it), else the executable.
fn open_app() {
    let result = match std::env::current_exe().ok().as_deref().and_then(scry_server::outermost_bundle) {
        Some(bundle) => std::process::Command::new("/usr/bin/open").arg(bundle).spawn().map(|_| ()),
        None => scry_server::app_executable().and_then(|exe| scry_server::start_detached(&exe, &[])),
    };
    if let Err(error) = result {
        eprintln!("Couldn't open Scry: {error}");
    }
}

#[cfg(target_os = "macos")]
pub use macos::run;

#[cfg(target_os = "macos")]
mod macos {
    use std::cell::RefCell;

    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, ProtocolObject};
    use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
    use objc2_app_kit::{
        NSAlert, NSAlertFirstButtonReturn, NSApplication, NSApplicationActivationPolicy, NSImage, NSMenu, NSMenuDelegate, NSMenuItem,
        NSStatusBar, NSVariableStatusItemLength,
    };
    use objc2_foundation::{NSObject, NSObjectProtocol, NSString};
    use scry_server::Server;

    struct Ivars {
        server: Server,
        /// The rows rewritten each time the menu opens: status, its detail, version, freshness.
        rows: RefCell<Vec<Retained<NSMenuItem>>>,
    }

    define_class!(
        // The menu's delegate (fresh rows on open) and its items' target.
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "ScryServerMenuTarget"]
        #[ivars = Ivars]
        struct Target;

        unsafe impl NSObjectProtocol for Target {}

        unsafe impl NSMenuDelegate for Target {
            #[unsafe(method(menuNeedsUpdate:))]
            fn menu_needs_update(&self, _menu: &NSMenu) {
                self.refresh();
            }
        }

        impl Target {
            #[unsafe(method(openScry:))]
            fn open_scry(&self, _sender: &NSMenuItem) {
                super::open_app();
            }

            #[unsafe(method(quitServer:))]
            fn quit_server(&self, _sender: &NSMenuItem) {
                let server = &self.ivars().server;
                if let Some(consequences) = super::quit_consequences(server.summary()) {
                    let mtm = self.mtm();
                    NSApplication::sharedApplication(mtm).activate();
                    let alert = NSAlert::new(mtm);
                    alert.setMessageText(&NSString::from_str("Quit the Scry server?"));
                    alert.setInformativeText(&NSString::from_str(&format!("{consequences} Unsaved changes kept on the server are lost.")));
                    alert.addButtonWithTitle(&NSString::from_str("Quit Server"));
                    alert.addButtonWithTitle(&NSString::from_str("Cancel"));
                    if alert.runModal() != NSAlertFirstButtonReturn {
                        return;
                    }
                }
                // The daemon's waiting thread then ends the process.
                server.request_shutdown();
            }
        }
    );

    impl Target {
        fn new(server: Server, mtm: MainThreadMarker) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(Ivars { server, rows: RefCell::new(Vec::new()) });
            unsafe { msg_send![super(this), init] }
        }

        fn refresh(&self) {
            let summary = self.ivars().server.summary();
            let (version, freshness) = super::version_lines(scry_server::build_id(), &scry_server::installed_build_id());
            let texts = ["Scry server: running".to_string(), super::status_line(summary), version, freshness];
            for (row, text) in self.ivars().rows.borrow().iter().zip(texts) {
                row.setTitle(&NSString::from_str(&text));
            }
        }
    }

    /// Runs the menu bar item on this (the main) thread until the process exits; the server is
    /// already running on other threads. Returns at once if AppKit isn't available here.
    pub fn run(server: Server) {
        let Some(mtm) = MainThreadMarker::new() else { return };
        let app = NSApplication::sharedApplication(mtm);
        // No Dock icon or menu of its own: just the menu bar item.
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

        let target = Target::new(server, mtm);
        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);
        menu.setDelegate(Some(ProtocolObject::from_ref(&*target)));
        let info = |mtm| {
            let item = NSMenuItem::new(mtm);
            item.setEnabled(false);
            item
        };
        let mut rows = Vec::new();
        for (index, _) in [(); 4].iter().enumerate() {
            if index == 2 {
                menu.addItem(&NSMenuItem::separatorItem(mtm));
            }
            let row = info(mtm);
            menu.addItem(&row);
            rows.push(row);
        }
        *target.ivars().rows.borrow_mut() = rows;
        target.refresh();
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        for (title, action) in [("Open Scry", sel!(openScry:)), ("Quit Server", sel!(quitServer:))] {
            let item = NSMenuItem::new(mtm);
            item.setTitle(&NSString::from_str(title));
            unsafe {
                item.setTarget(Some(&target as &AnyObject));
                item.setAction(Some(action));
            }
            menu.addItem(&item);
        }

        let status_item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        if let Some(button) = status_item.button(mtm) {
            let label = NSString::from_str("Scry server");
            match NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str("apple.terminal"), Some(&label)) {
                Some(image) => {
                    image.setTemplate(true);
                    button.setImage(Some(&image));
                }
                None => button.setTitle(&NSString::from_str("Scry")),
            }
            button.setToolTip(Some(&label));
        }
        status_item.setMenu(Some(&menu));
        app.run();
        // Kept alive by this frame while `run` runs (it doesn't return in practice).
        drop((status_item, menu, target));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_and_quit_texts() {
        let idle = Summary { terminals: 0, working: 0, clients: 0 };
        assert_eq!(status_line(idle), "0 terminals · no window connected");
        assert_eq!(quit_consequences(idle), None);
        let busy = Summary { terminals: 3, working: 1, clients: 1 };
        assert_eq!(status_line(busy), "3 terminals · 1 agent working · 1 window connected");
        assert_eq!(quit_consequences(busy).as_deref(), Some("3 terminals stop, 1 agent working now stops, and 1 open window disconnects."));
    }

    #[test]
    fn version_says_when_the_installed_app_is_newer() {
        let (version, same) = version_lines("0.1.0-46a1b2c-187a9f3e2d1c4b5a", "0.1.0-46a1b2c-187a9f3e2d1c4b5a");
        assert_eq!(version, format!("Version {} (build 1c4b5a)", scry_proto::VERSION));
        assert_eq!(same, "Same build as the installed app");
        let (_, newer) = version_lines("0.1.0-1-2", "0.1.0-1-3");
        assert!(newer.starts_with("The installed app is newer"), "{newer}");
    }
}
