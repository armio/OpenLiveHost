//! The menu bar, as a Mac app has it: the application menu (About,
//! Services, Hide, Quit), the session's menu, an Edit menu for the text
//! fields, and the Window menu with full screen. macOS shows it at the top
//! of the screen, and in full screen when the pointer reaches the top.
//!
//! The same actions and shortcuts work where there is no menu bar: the
//! session's take Ctrl there instead of ⌘.

use gpui_kit::component::input;
use gpui_kit::{
    actions, App as Gpui, Global, KeyBinding, Menu, MenuItem, OsAction, SystemMenuType, Window,
};

use crate::ui::act::Act;
use crate::ui::Action;

actions!(
    openlivehost,
    [
        About,
        CheckForUpdates,
        HideApp,
        HideOthers,
        ShowAll,
        Quit,
        NewSession,
        OpenSession,
        SaveSession,
        SaveSessionAs,
        Minimize,
        Zoom,
        ToggleFullScreen,
    ]
);

/// The app the session's items act on, set once it exists.
pub struct Target(pub Act);

impl Global for Target {}

/// Bind the shortcuts, handle the actions, and put up the menu bar.
pub fn init(cx: &mut Gpui) {
    cx.bind_keys(bindings(cfg!(target_os = "macos")));

    cx.on_action(|_: &About, _| about());
    cx.on_action(|_: &CheckForUpdates, cx| {
        if let Some(target) = cx.try_global::<Target>() {
            let act = target.0.clone();
            act.with_app(cx, |app| app.check_for_updates());
        }
    });
    cx.on_action(|_: &HideApp, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    // As closing the window does: the app closes its plugins' editors,
    // stops the audio and keeps its settings, then quits.
    cx.on_action(|_: &Quit, cx| {
        let windows = cx.windows();
        if windows.is_empty() {
            cx.quit();
        }
        for window in windows {
            let _ = window.update(cx, |_, window, _| window.remove_window());
        }
    });
    cx.on_action(|_: &NewSession, cx| send(cx, Action::NewSession));
    cx.on_action(|_: &OpenSession, cx| send(cx, Action::OpenSession));
    cx.on_action(|_: &SaveSession, cx| send(cx, Action::SaveSession));
    cx.on_action(|_: &SaveSessionAs, cx| send(cx, Action::SaveSessionAs));
    cx.on_action(|_: &Minimize, cx| with_window(cx, Window::minimize_window));
    cx.on_action(|_: &Zoom, cx| with_window(cx, Window::zoom_window));
    cx.on_action(|_: &ToggleFullScreen, cx| with_window(cx, Window::toggle_fullscreen));

    cx.set_menus(menus(false, false));
}

/// The shortcuts, on macOS (`mac`) or elsewhere: ⌘ there is Ctrl here, and
/// hiding, minimizing and full screen are the Mac's own. (GPUI's
/// `secondary-` is understood only in keymap files, which know the system.)
fn bindings(mac: bool) -> Vec<KeyBinding> {
    if mac {
        vec![
            KeyBinding::new("cmd-n", NewSession, None),
            KeyBinding::new("cmd-o", OpenSession, None),
            KeyBinding::new("cmd-s", SaveSession, None),
            KeyBinding::new("cmd-shift-s", SaveSessionAs, None),
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("cmd-h", HideApp, None),
            KeyBinding::new("alt-cmd-h", HideOthers, None),
            KeyBinding::new("cmd-m", Minimize, None),
            KeyBinding::new("ctrl-cmd-f", ToggleFullScreen, None),
        ]
    } else {
        vec![
            KeyBinding::new("ctrl-n", NewSession, None),
            KeyBinding::new("ctrl-o", OpenSession, None),
            KeyBinding::new("ctrl-s", SaveSession, None),
            KeyBinding::new("ctrl-shift-s", SaveSessionAs, None),
        ]
    }
}

/// Put the menu bar up again: its full-screen item says what it does now,
/// and *Check for Updates…* is there where the app can update itself.
pub fn set(cx: &mut Gpui, full_screen: bool, updates: bool) {
    cx.set_menus(menus(full_screen, updates));
}

/// The menus, top to bottom.
pub fn menus(full_screen: bool, updates: bool) -> Vec<Menu> {
    let mut app = vec![MenuItem::action("About OpenLiveHost", About)];
    if updates {
        app.push(MenuItem::action("Check for Updates…", CheckForUpdates));
    }
    vec![
        Menu::new("OpenLiveHost").items(app.into_iter().chain([
            MenuItem::separator(),
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Hide OpenLiveHost", HideApp),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::action("Show All", ShowAll),
            MenuItem::separator(),
            MenuItem::action("Quit OpenLiveHost", Quit),
        ])),
        Menu::new("Session").items([
            MenuItem::action("New", NewSession),
            MenuItem::action("Open…", OpenSession),
            MenuItem::separator(),
            MenuItem::action("Save", SaveSession),
            MenuItem::action("Save as…", SaveSessionAs),
        ]),
        // For the text fields; greyed while none is being typed in.
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", input::Undo, OsAction::Undo),
            MenuItem::os_action("Redo", input::Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", input::Cut, OsAction::Cut),
            MenuItem::os_action("Copy", input::Copy, OsAction::Copy),
            MenuItem::os_action("Paste", input::Paste, OsAction::Paste),
            MenuItem::os_action("Select All", input::SelectAll, OsAction::SelectAll),
        ]),
        // Named "Window", macOS adds the list of windows to it.
        Menu::new("Window").items([
            MenuItem::action("Minimize", Minimize),
            MenuItem::action("Zoom", Zoom),
            MenuItem::separator(),
            MenuItem::action(
                if full_screen {
                    "Exit Full Screen"
                } else {
                    "Enter Full Screen"
                },
                ToggleFullScreen,
            ),
        ]),
    ]
}

/// Ask the app for an action, once it exists.
fn send(cx: &mut Gpui, action: Action) {
    if let Some(target) = cx.try_global::<Target>() {
        let act = target.0.clone();
        act.send(cx, action);
    }
}

/// Do something to the app's window: the one in front, or the only one
/// when a plugin's editor is in front.
fn with_window(cx: &mut Gpui, f: fn(&Window)) {
    let window = cx
        .active_window()
        .or_else(|| cx.windows().into_iter().next());
    if let Some(window) = window {
        let _ = window.update(cx, |_, window, _| f(window));
    }
}

/// The standard About panel: the app's name, icon and version.
#[cfg(target_os = "macos")]
fn about() {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;
    if let Some(mtm) = MainThreadMarker::new() {
        let app = NSApplication::sharedApplication(mtm);
        app.activate();
        app.orderFrontStandardAboutPanel(None);
    }
}

#[cfg(not(target_os = "macos"))]
fn about() {}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(full_screen: bool, updates: bool) -> Vec<(String, Vec<String>)> {
        menus(full_screen, updates)
            .into_iter()
            .map(|menu| {
                let items = menu
                    .items
                    .iter()
                    .map(|item| match item {
                        MenuItem::Separator => "—".to_string(),
                        MenuItem::Submenu(menu) => menu.name.to_string(),
                        MenuItem::SystemMenu(menu) => menu.name.to_string(),
                        MenuItem::Action { name, .. } => name.to_string(),
                    })
                    .collect();
                (menu.name.to_string(), items)
            })
            .collect()
    }

    /// A shortcut GPUI cannot read stops the app as it opens: build both
    /// systems' here, where the Mac's are otherwise never read.
    #[test]
    fn every_shortcut_can_be_read() {
        assert_eq!(bindings(true).len(), 9);
        assert_eq!(bindings(false).len(), 4);
    }

    #[test]
    fn the_menu_bar_has_what_a_mac_app_has() {
        let menus = names(false, false);
        let titles: Vec<&str> = menus.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(titles, ["OpenLiveHost", "Session", "Edit", "Window"]);
        let app = &menus[0].1;
        for item in [
            "About OpenLiveHost",
            "Services",
            "Hide OpenLiveHost",
            "Quit OpenLiveHost",
        ] {
            assert!(app.iter().any(|name| name == item), "{item}");
        }
        assert_eq!(app.last().map(String::as_str), Some("Quit OpenLiveHost"));
        assert!(menus[3].1.iter().any(|name| name == "Enter Full Screen"));
        assert!(names(true, false)[3]
            .1
            .iter()
            .any(|name| name == "Exit Full Screen"));
        // Check for Updates… only where the app can update itself.
        let updates = |on| {
            names(false, on)[0]
                .1
                .iter()
                .any(|name| name == "Check for Updates…")
        };
        assert!(!updates(false));
        assert!(updates(true));
    }
}
