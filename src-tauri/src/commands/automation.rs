use tauri::AppHandle;

use crate::error::Result;
use crate::models::AutomationApiStatus;
use crate::runtime::automation::api_server;

#[tauri::command]
pub fn get_automation_api(app: AppHandle) -> AutomationApiStatus {
    api_server::status(&app)
}

#[tauri::command]
pub fn set_automation_api(enabled: bool, app: AppHandle) -> Result<AutomationApiStatus> {
    api_server::set_enabled(&app, enabled)
}
