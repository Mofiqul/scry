//! Scry: a live Git diff viewer for you and your AI agents (see specs/scry.md).

mod actions;
mod diff_view;
mod file_list;
mod icons;
mod project;
mod settings;
mod tab_strip;
mod terminal;
mod theme;
mod workspace;

use std::path::PathBuf;

use gpui::{
    App, Application, Bounds, Focusable, Menu, MenuItem, SystemMenuType, TitlebarOptions, WindowBounds,
    WindowOptions, point, prelude::*, px, size,
};
use scry_core::Repository;

use crate::actions::*;
use crate::settings::Settings;
use crate::theme::Theme;
use crate::workspace::{TITLE_BAR_HEIGHT, Workspace};

fn main() {
    // `scry <path>...`: each path opens as a tab. With none, use the current folder if it's a repo.
    let mut paths: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).filter(|p| p.exists()).collect();
    if paths.is_empty()
        && let Ok(cwd) = std::env::current_dir()
        && Repository::discover(&cwd).is_ok()
    {
        paths.push(cwd);
    }

    Application::new().with_assets(icons::Assets).run(move |cx: &mut App| {
        cx.set_global(Theme::dark_modern());
        cx.set_global(Settings::load());
        actions::bind_keys(cx);
        cx.on_action(|_: &Quit, cx| cx.quit());
        set_menus(cx);

        let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
        let window = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("Scry".into()),
                        appears_transparent: true,
                        // Centre the traffic lights in the title bar.
                        traffic_light_position: Some(point(px(12.), px((TITLE_BAR_HEIGHT - 12.) / 2.))),
                    }),
                    window_min_size: Some(size(px(720.), px(420.))),
                    ..Default::default()
                },
                |window, cx| {
                    cx.set_global(Theme::for_appearance(window.appearance()));
                    cx.new(|cx| Workspace::new(window, cx))
                },
            )
            .expect("failed to open the Scry window");

        window
            .update(cx, |workspace, window, cx| {
                window.focus(&workspace.focus_handle(cx));
                workspace.open_paths(&paths, window, cx);
                if let Some(error) = cx.global::<Settings>().error.clone() {
                    let detail = format!("{error}\n\nUsing the default settings.");
                    let _ = window.prompt(gpui::PromptLevel::Warning, "Scry’s config file has a problem", Some(&detail), &["OK"], cx);
                }
                if workspace.is_empty() {
                    workspace.prompt_open(window, cx);
                }
            })
            .ok();

        // Single-window app for now: quit when it closes.
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        cx.activate(true);
    });
}

fn set_menus(cx: &mut App) {
    cx.set_menus(vec![
        Menu {
            name: "Scry".into(),
            items: vec![
                MenuItem::os_submenu("Services", SystemMenuType::Services),
                MenuItem::separator(),
                MenuItem::action("Quit Scry", Quit),
            ],
        },
        Menu {
            name: "File".into(),
            items: vec![
                MenuItem::action("New Tab", OpenProject),
                MenuItem::action("Open Folder…", OpenProject),
                MenuItem::separator(),
                MenuItem::action("Open in Editor", OpenInEditor),
                MenuItem::separator(),
                MenuItem::action("Close Tab", CloseTab),
            ],
        },
        Menu {
            name: "View".into(),
            items: vec![
                MenuItem::action("Toggle File List", ToggleFileList),
                MenuItem::action("Toggle Agent Panel", ToggleAgentPanel),
                MenuItem::action("Focus Agent Terminal", FocusTerminal),
                MenuItem::separator(),
                MenuItem::action("Side by Side", ShowSideBySide),
                MenuItem::action("Inline", ShowInline),
            ],
        },
        Menu {
            name: "Window".into(),
            items: vec![
                MenuItem::action("Show Next Tab", NextTab),
                MenuItem::action("Show Previous Tab", PreviousTab),
            ],
        },
    ]);
}
