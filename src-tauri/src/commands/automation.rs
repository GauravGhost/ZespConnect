use tauri::{AppHandle, Manager};
use tauri_plugin_opener::OpenerExt;

use crate::error::{AppError, Result};
use crate::models::{AutomationApiStatus, RunInfo, RunLogLine, ScriptSummary, StartRun};
use crate::runtime::automation::api_server;
use crate::runtime::automation::script::library::Library;
use crate::runtime::automation::script::runs;
use crate::services::automation::script::manifest;
use crate::state::AppState;
use crate::util::ensure_dir;
use crate::util::validation::validate_serial;

#[tauri::command]
pub fn get_automation_api(app: AppHandle) -> AutomationApiStatus {
    api_server::status(&app)
}

#[tauri::command]
pub fn set_automation_api(enabled: bool, app: AppHandle) -> Result<AutomationApiStatus> {
    api_server::set_enabled(&app, enabled)
}

#[tauri::command]
pub fn list_scripts(app: AppHandle) -> Vec<ScriptSummary> {
    library(&app).summaries()
}

#[tauri::command]
pub fn approve_script(name: String, app: AppHandle) -> Result<()> {
    let library = library(&app);
    let package = library.load(&name)?;
    library.approve(&package.manifest)
}

#[tauri::command]
pub fn start_script_run(request: StartRun, app: AppHandle) -> Result<RunInfo> {
    runs::start(&app, request)
}

#[tauri::command]
pub fn stop_script_run(id: String, app: AppHandle) -> Result<()> {
    runs::stop(&app, &id)
}

#[tauri::command]
pub fn stop_all_script_runs(app: AppHandle) {
    runs::stop_all(&app);
}

#[tauri::command]
pub fn list_script_runs(app: AppHandle) -> Vec<RunInfo> {
    runs::list(&app)
}

#[tauri::command]
pub fn script_run_logs(id: String, app: AppHandle) -> Result<Vec<RunLogLine>> {
    runs::logs(&app, &id)
}

#[tauri::command]
pub fn open_scripts_folder(app: AppHandle) -> Result<()> {
    let folder = ensure_dir(library(&app).folder().to_path_buf())?;
    app.opener()
        .open_path(folder.to_string_lossy(), None::<&str>)
        .map_err(|error| AppError::Other(error.to_string()))
}

#[tauri::command]
pub fn reveal_script_audit(name: String, serial: String, app: AppHandle) -> Result<()> {
    manifest::validate_name(&name)?;
    validate_serial(&serial)?;
    let audit = app.state::<AppState>().runs().audit_file(&name, &serial);
    if !audit.exists() {
        return Err(AppError::Invalid(format!(
            "{name} has no audit log for this phone yet"
        )));
    }
    app.opener()
        .reveal_item_in_dir(audit)
        .map_err(|error| AppError::Other(error.to_string()))
}

fn library(app: &AppHandle) -> Library {
    Library::new(&app.state::<AppState>().app_data_dir())
}
