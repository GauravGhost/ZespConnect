use tauri::ipc::Response;
use tauri::{AppHandle, State};

use crate::error::{AppError, Result};
use crate::runtime::automation;
use crate::services::{adb, layout};
use crate::state::AppState;
use crate::util::validation::validate_serial;

fn adb_path(serial: &str, state: &AppState) -> Result<String> {
    validate_serial(serial)?;
    adb::adb_path(&state.tools())
}

/// Read through the phone agent; fall back to `uiautomator dump` when the agent cannot run. While
/// the agent runs, or another tool holds the connection, uiautomator would fail too.
#[tauri::command]
pub async fn dump_layout(
    serial: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<String> {
    let adb_path = adb_path(&serial, &state)?;
    match automation::tree(&app, &serial).await {
        Ok(tree) => Ok(layout::tree_to_xml(&tree)),
        Err(error @ AppError::AutomationBusy(_)) => Err(error),
        Err(error) if automation::is_running(&app, &serial) => Err(error),
        Err(_) => layout::dump(&adb_path, &serial).await,
    }
}

/// Raw PNG bytes, which reach the page as an ArrayBuffer instead of a JSON number array.
#[tauri::command]
pub async fn capture_screen(
    serial: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Response> {
    let adb_path = adb_path(&serial, &state)?;
    let png = match automation::screenshot(&app, &serial).await {
        Ok(png) => png,
        Err(_) => layout::screenshot(&adb_path, &serial).await?,
    };
    Ok(Response::new(png))
}

/// End the other tool holding the phone's UI automation connection, after the user agreed.
#[tauri::command]
pub async fn release_automation(serial: String, app: AppHandle) -> Result<()> {
    validate_serial(&serial)?;
    automation::release(&app, &serial).await
}
