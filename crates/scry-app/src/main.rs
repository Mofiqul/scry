//! Scry: a live Git diff viewer for you and your AI agents (see specs/scry.md).

mod actions;
mod agent_panel;
mod backend;
mod code_highlight;
mod completion;
mod connection;
mod diff_view;
mod editor_area;
mod editor_groups;
mod file_editor;
mod find_bar;
mod file_icons_table;
mod hosts;
mod link;
mod hover;
mod markdown_highlight;
mod markdown_preview;
mod menu_bar;
mod frame_counter;
mod lsp;
mod explorer;
mod extensions;
mod file_list;
mod card_tabs;
mod graph_view;
mod icons;
mod problems;
mod project;
mod native_menu;
mod quick_open;
mod server_picker;
mod search_view;
mod settings;
mod motion;
mod nerd_font;
mod nerd_font_table;
mod process_icons;
mod process_icons_table;
mod project_switcher;
mod tab_strip;
mod terminal;
mod terminal_agent;
mod text_input;
mod theme;
mod theme_picker;
mod workspace;

use std::path::PathBuf;

use gpui::{
    App, Bounds, Focusable, Menu, MenuItem, SystemMenuType, TitlebarOptions, WindowBounds,
    WindowOptions, point, prelude::*, px, size,
};
use scry_core::Session;

use crate::actions::*;
use crate::settings::Settings;
use crate::theme::Theme;
use crate::workspace::{TITLE_BAR_HEIGHT, Workspace};

fn main() {
    // `scry <path>...`: each path opens as a tab. `--new-instance` skips the single-instance
    // hand-off and keeps no session (a throwaway window). Debug builds are a separate instance
    // from the installed app anyway (their own socket and session file).
    // `--server-daemon [socket]` runs the local daemon instead (client-server.md 5.1), and
    // `--kill-server` stops it (5.2).
    // This build, before the executable can be replaced: a daemon from an older one is noticed.
    scry_server::build_id();
    let mut new_instance = false;
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--server-daemon" {
            let socket = args.next().map(PathBuf::from).or_else(scry_server::socket_path);
            let Some(socket) = socket else { std::process::exit(1) };
            std::process::exit(run_daemon(socket));
        } else if arg == "--kill-server" {
            std::process::exit(kill_server());
        } else if arg == "--new-instance" {
            new_instance = true;
        } else if hosts::Location::is_remote_arg(&arg) {
            paths.push(PathBuf::from(&arg)); // ssh://host/path (client-server.md 6.1)
        } else if let Ok(path) = PathBuf::from(&arg).canonicalize() {
            paths.push(path);
        }
    }

    // Single instance: hand the paths to a running Scry and exit.
    let mut listener = None;
    if !new_instance && let Some(socket) = scry_core::ipc::socket_path() {
        match scry_core::ipc::claim(&socket, &paths) {
            Ok(scry_core::ipc::Instance::Forwarded) => return,
            Ok(scry_core::ipc::Instance::Primary(l)) => listener = Some(l),
            Err(_) => {} // can't use the socket: just run as a separate instance
        }
    }

    let session = if new_instance { Session::default() } else { Session::load() };

    // The server that owns the projects (client-server.md 5.1). If it can't be started, the app
    // works in-process as before, without detach.
    let (server, outdated_server, server_error) = match scry_server::socket_path().map(hosts::connect_local) {
        Some(Ok((link, outdated))) => (Some(link), outdated, None),
        Some(Err(error)) => (None, None, Some(error)),
        None => (None, None, None),
    };
    // The layout lives on the server (5.4); the first time, it comes from the old session file.
    let layout = server.as_ref().and_then(|link| link.connection().welcome.layout.clone()).filter(|_| !new_instance);
    let session = match layout {
        Some(layout) => Session { window: session.window, ..Session::from_toml(&layout) },
        None => session,
    };

    // Folders dropped on the Dock icon or opened with Finder's "Open With" arrive as file URLs,
    // possibly before the window exists: queue them and open them once it does.
    let (url_tx, mut url_rx) = futures::channel::mpsc::unbounded::<Vec<PathBuf>>();
    let app = gpui_kit::application().with_assets(icons::Assets);
    app.on_open_urls(move |urls| {
        let paths: Vec<PathBuf> = urls.iter().filter_map(|url| scry_core::ipc::path_from_file_url(url)).collect();
        if !paths.is_empty() {
            let _ = url_tx.unbounded_send(paths);
        }
    });

    app.run(move |cx: &mut App| {
        // GPUI Kit's components (the code editor) need their globals before any window opens.
        gpui_kit::init(cx);
        Theme::dark_2026().install(cx);
        // Symbols Nerd Font, bundled for terminal icons (spec 4.2), before fonts are resolved.
        if let Err(error) = cx.text_system().add_fonts(vec![std::borrow::Cow::Borrowed(include_bytes!("../assets/fonts/SymbolsNerdFont-Regular.ttf"))]) {
            eprintln!("scry: couldn't load Symbols Nerd Font: {error}");
        }
        let settings = Settings::load(cx);
        apply_font_thicken(settings.config.font_thicken);
        motion::sync_reduce_motion(cx);
        cx.set_global(settings);
        cx.set_global(hosts::Hosts::new(server));
        actions::bind_keys(cx);
        text_input::bind_keys(cx);
        // Extensions after the app's own keys: theirs are added on top (spec 13.4).
        extensions::init(cx);
        cx.on_action(|_: &Quit, cx| cx.quit());
        set_menus(cx);

        let window = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(restored_bounds(&session, cx)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("Scry".into()),
                        appears_transparent: true,
                        // Centre the traffic lights in the title bar.
                        traffic_light_position: Some(point(px(12.), px((TITLE_BAR_HEIGHT - 12.) / 2.))),
                    }),
                    window_min_size: Some(size(px(720.), px(420.))),
                    // Scry moves the window from its title bar's empty space itself, so tabs
                    // there can be dragged (spec 4.4).
                    app_owns_titlebar_drag: true,
                    ..Default::default()
                },
                |window, cx| {
                    theme::install_chosen(window.appearance(), cx);
                    cx.new(|cx| Workspace::new(!new_instance, window, cx))
                },
            )
            .expect("failed to open the Scry window");

        window
            .update(cx, |workspace, window, cx| {
                let handle = workspace.focus_handle(cx);
                window.focus(&handle, cx);
                // Don't lose the last half-second of layout changes to the save debounce.
                let handle = cx.entity().downgrade();
                window.on_window_should_close(cx, move |_, cx| {
                    handle.update(cx, |workspace, cx| workspace.save_now(cx)).ok();
                    true
                });
                // Last session's tabs, then the ones asked for on the command line.
                workspace.restore(&session, window, cx);
                workspace.open_paths(&paths, window, cx);
                // Nothing to restore: the folder it was started in, or home from the Dock (3.1).
                if workspace.is_empty()
                    && let Some(folder) = launch_folder()
                {
                    workspace.open_path(&folder, window, cx);
                }
                if let Some(outdated) = outdated_server {
                    workspace.offer_server_restart(&outdated, window, cx);
                }
                if let Some(error) = server_error {
                    let detail = format!("{error}\n\nScry will run without it: closing the window stops terminals and language servers.");
                    let _ = window.prompt(gpui::PromptLevel::Warning, "Couldn’t connect to the Scry server", Some(&detail), &["OK"], cx);
                }
                if let Some(error) = cx.global::<Settings>().error.clone() {
                    let detail = format!("{error}\n\nUsing the default settings.");
                    let _ = window.prompt(gpui::PromptLevel::Warning, "Scry’s config file has a problem", Some(&detail), &["OK"], cx);
                }
                if let Some(warning) = cx.global::<Settings>().font_warning.clone() {
                    workspace.show_message(format!("config.toml: {warning}"), true, cx);
                }
                if let Some(problem) = theme::Themes::summary(cx) {
                    workspace.show_message(problem, true, cx);
                }
                // Folders opened from Finder or the Dock arrive just after launch; give them a moment
                // before asking for a folder.
                cx.spawn_in(window, async move |this, cx| {
                    cx.background_executor().timer(std::time::Duration::from_millis(400)).await;
                    this.update_in(cx, |workspace, window, cx| {
                        if workspace.is_empty() {
                            workspace.prompt_open(window, cx);
                        }
                    })
                    .ok();
                })
                .detach();
            })
            .ok();

        // Later `scry <path>` invocations: open their paths here.
        if let Some(listener) = listener {
            let (tx, mut rx) = futures::channel::mpsc::unbounded::<Vec<PathBuf>>();
            listener.serve(move |paths| {
                let _ = tx.unbounded_send(paths);
            });
            cx.spawn(async move |cx| {
                use futures::StreamExt as _;
                while let Some(paths) = rx.next().await {
                    let _ = window.update(cx, |workspace, window, cx| workspace.open_forwarded(&paths, window, cx));
                }
            })
            .detach();
        }

        cx.spawn(async move |cx| {
            use futures::StreamExt as _;
            while let Some(paths) = url_rx.next().await {
                let _ = window.update(cx, |workspace, window, cx| workspace.open_forwarded(&paths, window, cx));
            }
        })
        .detach();

        // config.toml changes apply without a restart.
        let (config_tx, mut config_rx) = futures::channel::mpsc::unbounded::<()>();
        let config_watcher = scry_core::ConfigWatcher::start(move || {
            let _ = config_tx.unbounded_send(());
        });
        cx.spawn(async move |cx| {
            use futures::StreamExt as _;
            let _keep_watching = config_watcher;
            while config_rx.next().await.is_some() {
                while config_rx.try_recv().is_ok() {}
                let _ = window.update(cx, |workspace, window, cx| {
                    // A broken save (e.g. half-edited) keeps the settings already in use.
                    let settings = Settings::load(cx);
                    let error = settings.error.clone();
                    if error.is_none() {
                        cx.set_global(settings);
                        // Extensions turned on or off (spec 13.7); views follow in `config_reloaded`.
                        extensions::configure(cx);
                    }
                    // A theme file may have changed too (spec 4.2).
                    cx.set_global(theme::Themes::load());
                    motion::sync_reduce_motion(cx);
                    workspace.config_reloaded(error, window, cx);
                });
            }
        })
        .detach();

        // Single-window app for now: quit when it closes.
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        cx.activate(true);
    });
}

/// The saved window position, if it's still on a connected display; else centred.
/// `scry --server-daemon`: the local daemon (client-server.md 5.1). On macOS its main thread
/// shows the menu bar item while the server runs on others; the process ends with the server.
fn run_daemon(socket: PathBuf) -> i32 {
    let Ok(server) = scry_server::start_daemon(&socket) else { return 1 };
    let waiting = server.clone();
    let _ = std::thread::Builder::new().name("scry-daemon-wait".into()).spawn(move || {
        waiting.wait(scry_server::IDLE_EXIT);
        let _ = std::fs::remove_file(&socket);
        std::process::exit(0);
    });
    #[cfg(target_os = "macos")]
    menu_bar::run(server);
    // Without a menu bar (or if AppKit couldn't run), the waiting thread ends the process.
    loop {
        std::thread::park();
    }
}

/// `scry --kill-server`: asks a running daemon to stop (client-server.md 5.2).
fn kill_server() -> i32 {
    let Some(socket) = scry_server::socket_path() else { return 1 };
    match connection::Connection::connect_existing(&socket) {
        None => {
            eprintln!("No Scry server is running.");
            0
        }
        Some(Err(error)) => {
            eprintln!("{error}");
            1
        }
        Some(Ok(connection)) => match connection.request_blocking(scry_proto::Request::Shutdown) {
            Ok(_) => 0,
            Err(error) => {
                eprintln!("{error}");
                1
            }
        },
    }
}

fn restored_bounds(session: &Session, cx: &App) -> WindowBounds {
    let default = WindowBounds::Windowed(Bounds::centered(None, size(px(1280.), px(800.)), cx));
    let Some(w) = session.window.filter(|w| w.width >= 720. && w.height >= 420.) else { return default };
    let bounds = Bounds::new(point(px(w.x), px(w.y)), size(px(w.width), px(w.height)));
    let on_screen = cx.displays().iter().any(|display| display.bounds().intersects(&bounds));
    match (on_screen, w.maximized) {
        (false, _) => default,
        (true, true) => WindowBounds::Maximized(bounds),
        (true, false) => WindowBounds::Windowed(bounds),
    }
}

fn set_menus(cx: &mut App) {
    cx.set_menus(vec![
        Menu {
            name: "Scry".into(),
            disabled: false,
            items: vec![
                MenuItem::submenu(Menu { name: "Settings".into(), disabled: false, items: vec![MenuItem::action("Color Theme…", SelectColorTheme)] }),
                MenuItem::separator(),
                MenuItem::os_submenu("Services", SystemMenuType::Services),
                MenuItem::separator(),
                MenuItem::action("Quit Server", QuitServer),
                MenuItem::action("Quit Scry", Quit),
            ],
        },
        Menu {
            name: "File".into(),
            disabled: false,
            items: vec![
                MenuItem::action("New Tab", NewTab),
                MenuItem::action("Open Folder…", OpenProject),
                MenuItem::action("Open Remote…", OpenRemote),
                MenuItem::separator(),
                MenuItem::action("Open File", OpenFile),
                MenuItem::separator(),
                MenuItem::action("Close Pane", CloseTab),
            ],
        },
        Menu {
            name: "View".into(),
            disabled: false,
            items: vec![
                MenuItem::action("Toggle File List", ToggleFileList),
                MenuItem::action("Toggle Panel", TogglePanel),
                MenuItem::action("Search", ShowSearch),
                MenuItem::action("Problems", ShowProblems),
                MenuItem::action("Focus Agent Terminal", FocusTerminal),
                MenuItem::action("Clear Terminal", ClearTerminal),
                MenuItem::action("Toggle Full Pane", ToggleZoomPane),
                MenuItem::separator(),
                MenuItem::action("Side by Side", ShowSideBySide),
                MenuItem::action("Inline", ShowInline),
            ],
        },
        Menu {
            name: "Window".into(),
            disabled: false,
            items: vec![
                MenuItem::action("Show Next Tab", NextTab),
                MenuItem::action("Show Previous Tab", PreviousTab),
                MenuItem::separator(),
                MenuItem::action("Show Next Project", NextProject),
                MenuItem::action("Show Previous Project", PreviousProject),
            ],
        },
    ]);
}

/// `font_thicken` (spec 3.5): off, Scry's own `AppleFontSmoothing` preference is 0, which GPUI
/// reads (once, before drawing text) to skip CoreGraphics' stroke thickening, so text is drawn
/// as Ghostty and iTerm2 draw it; on, the preference is removed and the system's applies.
#[cfg(target_os = "macos")]
fn apply_font_thicken(thicken: bool) {
    use objc2::rc::Retained;
    use objc2_foundation::{NSNumber, NSString};
    use std::ffi::c_void;
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFPreferencesCurrentApplication: *const c_void;
        fn CFPreferencesSetAppValue(key: *const c_void, value: *const c_void, application: *const c_void);
    }
    let key = NSString::from_str("AppleFontSmoothing");
    let zero = NSNumber::new_i32(0);
    let value: *const c_void = if thicken { std::ptr::null() } else { Retained::as_ptr(&zero).cast() };
    // SAFETY: NSString and NSNumber are toll-free bridged to CFString and CFNumber; both live
    // across the call, which copies what it keeps.
    unsafe { CFPreferencesSetAppValue(Retained::as_ptr(&key).cast(), value, kCFPreferencesCurrentApplication) };
}

#[cfg(not(target_os = "macos"))]
fn apply_font_thicken(_: bool) {}

/// Where a launch with nothing to restore opens (spec 3.1): the current folder, or home when
/// started from the Dock or Finder (whose current folder is `/`).
fn launch_folder() -> Option<std::path::PathBuf> {
    let cwd = std::env::current_dir().ok().filter(|dir| dir.parent().is_some());
    cwd.or_else(|| std::env::var_os("HOME").map(std::path::PathBuf::from)).filter(|dir| dir.is_dir())
}
