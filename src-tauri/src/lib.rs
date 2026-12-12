pub mod bridge;
pub mod commands;
pub mod error;
pub mod models;
pub mod platform;
pub mod runtime;
pub mod services;
pub mod state;
pub mod tray;
pub mod util;

use std::path::PathBuf;

use tauri::{AppHandle, Manager};
use tauri_plugin_global_shortcut::ShortcutState;

use crate::runtime::session_window;
use crate::state::AppState;

/// The label of the app's main window (see `tauri.conf.json`).
pub(crate) const MAIN_WINDOW: &str = "main";

/// Bring the main window to the front, restoring it if hidden or minimized.
pub(crate) fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(MAIN_WINDOW) {
        platform::unhide_app(app);
        platform::show_in_dock(app);
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

/// Drop the Dock icon once no window other than `closing` is visible, so the app lives only in the tray.
fn hide_from_dock_when_idle(app: &AppHandle, closing: &str) {
    let any_visible = app
        .webview_windows()
        .iter()
        .any(|(label, window)| label != closing && window.is_visible().unwrap_or(false));
    if !any_visible {
        platform::hide_from_dock(app);
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        // The MCP and CLI modes start the app in the background; that must not pop the window up.
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            if !args.iter().any(|arg| arg == bridge::BACKGROUND_ARG) {
                show_main_window(app)
            }
        }))
        .register_asynchronous_uri_scheme_protocol(
            services::file_stream::SCHEME,
            runtime::file_stream::handle,
        )
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ))
        // Only the launcher hotkey is ever registered, so any press toggles the launcher.
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _shortcut, event| {
                    if event.state() == ShortcutState::Pressed {
                        // Building a window inside an event handler deadlocks on Windows.
                        let app = app.clone();
                        tauri::async_runtime::spawn(async move { runtime::launcher::toggle(&app) });
                    }
                })
                .build(),
        )
        .setup(|app| {
            let data_dir = app
                .path()
                .app_data_dir()
                .unwrap_or_else(|_| PathBuf::from("."));
            let _ = std::fs::create_dir_all(&data_dir);
            app.manage(AppState::new(data_dir));

            // The main window starts hidden, so start without a Dock icon until it is shown.
            platform::hide_from_dock(app.handle());

            // The UI draws the main window's title bar. macOS keeps the native frame for its
            // traffic lights (an overlay title bar, set in tauri.conf.json); elsewhere it is dropped.
            #[cfg(not(target_os = "macos"))]
            if let Some(main) = app.get_webview_window(MAIN_WINDOW) {
                main.set_decorations(false)?;
            }

            // Resolve tools synchronously so the first paint shows the real status.
            let status =
                tauri::async_runtime::block_on(runtime::tools::resolve(&app.state::<AppState>()));
            app.state::<AppState>().set_tools(status);

            // Resume records must be loaded before the tracker reports the first device list.
            runtime::automation::script::runs::init(app.handle());
            let handle = app.handle().clone();
            let tracker = runtime::tracker::spawn(handle.clone());
            handle.state::<AppState>().set_tracker(tracker);
            runtime::reconnect::spawn(handle.clone());

            clear_preview_cache(app.handle());

            tray::build(app.handle())?;
            runtime::launcher::init(app.handle());
            runtime::automation::api_server::init(app.handle());

            // Check for newer adb/scrcpy in the background; the UI polls the
            // status, so it just fills in once the request returns.
            let updater = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let _ = runtime::tools::check_for_updates(&updater).await;
            });

            Ok(())
        })
        .on_window_event(|window, event| {
            match event {
                // A mirror window keeps its video's aspect ratio, or resizes a display that follows it.
                tauri::WindowEvent::Resized(size) => on_mirror_resized(window, *size),
                // The launcher behaves like Spotlight: clicking anywhere else dismisses it.
                tauri::WindowEvent::Focused(false)
                    if window.label() == runtime::launcher::WINDOW =>
                {
                    runtime::launcher::hide(window.app_handle());
                }
                // Closing main only hides it (quit via the tray); a mirror window closes for real, stopping its session.
                tauri::WindowEvent::CloseRequested { api, .. } => {
                    if window.label() == runtime::launcher::WINDOW {
                        api.prevent_close();
                        runtime::launcher::hide(window.app_handle());
                    } else if window.label() == MAIN_WINDOW {
                        api.prevent_close();
                        let _ = window.hide();
                        hide_from_dock_when_idle(window.app_handle(), MAIN_WINDOW);
                    } else if let Some(id) = session_window::session_id(window.label()) {
                        runtime::mirror_session::stop(window.app_handle(), id);
                        hide_from_dock_when_idle(window.app_handle(), window.label());
                    }
                }
                _ => {}
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::system::get_tools_status,
            commands::system::set_tool_path,
            commands::system::install_tool,
            commands::system::check_for_updates,
            commands::devices::list_devices,
            commands::devices::get_device_info,
            commands::devices::set_selected_device,
            commands::devices::get_selected_device,
            commands::apps::list_apps,
            commands::apps::launch_app,
            commands::apps::uninstall_app,
            commands::apps::clear_app_data,
            commands::apps::force_stop_app,
            commands::apps::install_apk,
            commands::apps::export_apk,
            commands::controls::set_toggle,
            commands::controls::set_brightness,
            commands::controls::set_volume,
            commands::controls::reboot,
            commands::controls::get_developer_state,
            commands::controls::set_developer_toggle,
            commands::controls::set_animation_scale,
            commands::mirror::start_mirror,
            commands::mirror::start_camera,
            commands::mirror::start_app_window,
            commands::mirror::start_app_on_screen,
            commands::mirror::start_desktop,
            commands::mirror::stop_mirror,
            commands::mirror::stop_all_mirrors,
            commands::mirror::list_mirrors,
            commands::mirror::open_mirror_window,
            commands::mirror::start_mirror_stream,
            commands::mirror::fit_mirror_window,
            commands::mirror::stop_mirror_session,
            commands::mirror::mirror_touch,
            commands::mirror::mirror_scroll,
            commands::mirror::mirror_key,
            commands::mirror::mirror_text,
            commands::mirror::mirror_action,
            commands::mirror::mirror_reset_video,
            commands::mirror::mirror_phone_screen,
            commands::mirror::list_mirror_sessions,
            commands::mirror::mirror_session_fallback,
            commands::wireless::get_qr_payload,
            commands::wireless::pair_wireless_qr,
            commands::wireless::cancel_wireless_qr,
            commands::wireless::pair_wireless_code,
            commands::wireless::connect_wireless,
            commands::wireless::disconnect_wireless,
            commands::wireless::enable_wireless_tcpip,
            commands::wireless::list_mdns_services,
            commands::wireless::set_reconnect_targets,
            commands::wireless::reconnect_wireless,
            commands::files::list_dir,
            commands::files::pull,
            commands::files::open_on_computer,
            commands::files::push,
            commands::files::send_to_phone,
            commands::files::mkdir,
            commands::files::delete,
            commands::console::open_shell,
            commands::console::write_shell,
            commands::console::close_shell,
            commands::console::open_logcat,
            commands::console::close_logcat,
            commands::console::save_log,
            commands::ports::list_port_rules,
            commands::ports::add_port_rule,
            commands::ports::remove_port_rule,
            commands::ports::clear_port_rules,
            commands::layout::dump_layout,
            commands::layout::capture_screen,
            commands::layout::release_automation,
            commands::automation::get_automation_api,
            commands::automation::set_automation_api,
            commands::automation::list_scripts,
            commands::automation::approve_script,
            commands::automation::start_script_run,
            commands::automation::stop_script_run,
            commands::automation::stop_all_script_runs,
            commands::automation::list_script_runs,
            commands::automation::script_run_logs,
            commands::automation::open_scripts_folder,
            commands::automation::reveal_script_audit,
            commands::crashes::list_crashes,
            commands::crashes::save_bug_report,
            commands::monitor::open_performance,
            commands::monitor::close_performance,
            commands::monitor::open_processes,
            commands::monitor::close_processes,
            commands::clipboard::list_clipboard_sync,
            commands::clipboard::set_clipboard_sync,
            commands::audio::list_phone_audio,
            commands::audio::set_phone_audio,
            commands::game::update_game_mode,
            commands::game::list_audio_outputs,
            commands::game::list_controllers,
            commands::game::list_controller_passthrough,
            commands::game::set_controller_passthrough,
            commands::media::watch_now_playing,
            commands::media::send_media_key,
            commands::launcher::get_launcher_status,
            commands::launcher::set_launcher_settings,
            commands::launcher::launcher_target,
            commands::launcher::launcher_apps,
            commands::launcher::hide_launcher,
            commands::capture::capture_default_dirs,
            commands::capture::capture_open_folder,
            commands::capture::save_screenshot,
            commands::capture::start_recording,
            commands::capture::stop_recording,
            commands::capture::recording_state,
            commands::avd::list_avds,
            commands::avd::start_avd,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| match event {
            tauri::RunEvent::ExitRequested { api, .. } => {
                // Recordings are saved (and rotation given back) before the app quits.
                if runtime::recording::hold_exit(app) {
                    api.prevent_exit();
                }
            }
            tauri::RunEvent::Exit => {
                clear_preview_cache(app);
                runtime::automation::api_server::stop(app);
            }
            _ => {}
        });
}

/// Drop the device files copied over for "open with default app".
fn clear_preview_cache(app: &AppHandle) {
    if let Ok(root) = commands::files::preview_cache_root(app) {
        services::files::clear_previews(&root);
    }
}

/// Sub-pixel slack allowed when correcting a window to its video's aspect ratio.
const RESIZE_TOLERANCE_PX: f64 = 2.0;

/// Nudge a resized mirror window back onto its video's aspect ratio, keeping the dragged width.
fn enforce_aspect<R: tauri::Runtime>(window: &tauri::Window<R>, width: u32, height: u32, id: u64) {
    let Some(aspect) = window.app_handle().state::<AppState>().aspect(id) else {
        return;
    };
    // A maximized or fullscreen window is not the user dragging an edge.
    if window.is_maximized().unwrap_or(false) || window.is_fullscreen().unwrap_or(false) {
        return;
    }

    let scale = window.scale_factor().unwrap_or(1.0);
    let logical_width = width as f64 / scale;
    let logical_height = height as f64 / scale;
    let inset = services::mirror_window::vertical_inset(
        window.app_handle().state::<AppState>().session_kind(id),
    );
    let (video_width, _) = services::mirror_window::unpad((logical_width, logical_height), inset);
    let (width, height) = services::mirror_window::pad(
        services::mirror_window::lock_size(video_width, aspect),
        inset,
    );

    if (width - logical_width).abs() > RESIZE_TOLERANCE_PX
        || (height - logical_height).abs() > RESIZE_TOLERANCE_PX
    {
        let _ = window.set_size(tauri::LogicalSize::new(width, height));
    }
}

/// Ask a flex display to take a resized window's new video area; the server debounces a drag.
fn resize_display<R: tauri::Runtime>(
    window: &tauri::Window<R>,
    session: &models::MirrorSession,
    size: tauri::PhysicalSize<u32>,
) {
    let scale = window.scale_factor().unwrap_or(1.0);
    let inset = services::mirror_window::vertical_inset(Some(session.kind));
    let Some((width, height)) = services::mirror_window::display_pixels(
        (size.width, size.height),
        scale,
        inset,
        session.display_scale,
    ) else {
        return;
    };
    let state = window.app_handle().state::<AppState>();
    if let Some(control) = state.session_control(session.id) {
        let _ = control.send(services::control::resize_display(width, height));
    }
}

/// After a mirror window resizes, resize its flex display or correct the window back onto its video's aspect ratio.
fn on_mirror_resized<R: tauri::Runtime>(window: &tauri::Window<R>, size: tauri::PhysicalSize<u32>) {
    let Some(id) = session_window::session_id(window.label()) else {
        return;
    };
    // A recording keeps its picture size; its window is not resizable meanwhile.
    if window
        .app_handle()
        .state::<AppState>()
        .recordings()
        .contains(id)
    {
        return;
    }
    match window.app_handle().state::<AppState>().session(id) {
        Some(session) if session.flex_display => {
            // A minimized window reports a meaningless size.
            if !window.is_minimized().unwrap_or(false) {
                resize_display(window, &session, size);
            }
        }
        _ => enforce_aspect(window, size.width, size.height, id),
    }
}
