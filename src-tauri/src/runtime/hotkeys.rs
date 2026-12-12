//! Global hotkey routing. The launcher hotkey is always registered when enabled; the kill switch
//! is registered only while a script run is active.

use tauri::AppHandle;
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

use crate::runtime::automation::script::runs;
use crate::runtime::launcher;

pub const KILL_SWITCH: &str = "CommandOrControl+Alt+Shift+K";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HotkeyAction {
    StopAutomation,
    ToggleLauncher,
}

pub fn kill_switch_shortcut() -> Shortcut {
    KILL_SWITCH
        .parse()
        .expect("KILL_SWITCH is a valid shortcut, see the kill_switch_parses test")
}

/// Handles a global shortcut event from the plugin.
pub fn pressed(app: &AppHandle, shortcut: &Shortcut, state: ShortcutState) {
    if state != ShortcutState::Pressed {
        return;
    }
    // Building a window or touching run state inside the handler can deadlock on Windows.
    let app = app.clone();
    match route(shortcut) {
        HotkeyAction::StopAutomation => {
            tauri::async_runtime::spawn(async move { runs::stop_all(&app) });
        }
        HotkeyAction::ToggleLauncher => {
            tauri::async_runtime::spawn(async move { launcher::toggle(&app) });
        }
    }
}

fn route(shortcut: &Shortcut) -> HotkeyAction {
    if *shortcut == kill_switch_shortcut() {
        HotkeyAction::StopAutomation
    } else {
        HotkeyAction::ToggleLauncher
    }
}

/// Registers the kill switch while a run is active and releases it when none is. The work is
/// queued on the main thread and never waited for: registering blocks on the main thread, and
/// status changes come from sync commands that already run there. The main thread also runs the
/// queued updates one at a time, and each reads the run state afresh, so the last one wins.
pub fn sync_kill_switch(app: &AppHandle) {
    let handle = app.clone();
    if let Err(error) = app.run_on_main_thread(move || apply_kill_switch(&handle)) {
        eprintln!("kill switch hotkey {KILL_SWITCH} could not be updated: {error}");
    }
}

/// A failed registration only costs the hotkey: the page and the tray still stop runs.
fn apply_kill_switch(app: &AppHandle) {
    let run_active = runs::list(app).iter().any(|run| run.status.is_active());
    let shortcuts = app.global_shortcut();
    let shortcut = kill_switch_shortcut();
    if shortcuts.is_registered(shortcut) == run_active {
        return;
    }
    let result = if run_active {
        shortcuts.register(shortcut)
    } else {
        shortcuts.unregister(shortcut)
    };
    if let Err(error) = result {
        eprintln!("kill switch hotkey {KILL_SWITCH} could not be updated: {error}");
    }
}

/// What the launcher gives up when it replaces its hotkey: only its own previous one, never the
/// kill switch.
pub fn shortcuts_to_unregister(previous: Option<&str>, kill_switch_active: bool) -> Vec<String> {
    previous
        .filter(|shortcut| !(kill_switch_active && is_kill_switch(shortcut)))
        .map(str::to_string)
        .into_iter()
        .collect()
}

pub fn is_kill_switch(shortcut: &str) -> bool {
    shortcut
        .parse::<Shortcut>()
        .is_ok_and(|parsed| parsed == kill_switch_shortcut())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kill_switch_parses() {
        assert!(KILL_SWITCH.parse::<Shortcut>().is_ok());
    }

    #[test]
    fn routes_the_kill_switch_apart_from_other_shortcuts() {
        let launcher = crate::models::DEFAULT_SHORTCUT.parse::<Shortcut>().unwrap();
        assert_eq!(route(&kill_switch_shortcut()), HotkeyAction::StopAutomation);
        assert_eq!(route(&launcher), HotkeyAction::ToggleLauncher);
    }

    #[test]
    fn launcher_replaces_only_its_own_shortcut() {
        assert_eq!(
            shortcuts_to_unregister(Some("CommandOrControl+Shift+Space"), true),
            vec!["CommandOrControl+Shift+Space".to_string()]
        );
        assert!(shortcuts_to_unregister(None, true).is_empty());
    }

    #[test]
    fn never_unregisters_the_kill_switch_for_the_launcher() {
        assert!(shortcuts_to_unregister(Some(KILL_SWITCH), true).is_empty());
    }

    #[test]
    fn recognizes_the_kill_switch_combo_however_it_is_spelled() {
        assert!(is_kill_switch("CommandOrControl+Alt+Shift+K"));
        assert!(!is_kill_switch("CommandOrControl+Shift+Space"));
        assert!(!is_kill_switch("not a hotkey"));
    }
}
