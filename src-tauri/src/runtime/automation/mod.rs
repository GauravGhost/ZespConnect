//! Phone automation: the phone agent and the supervisor that keeps it running while in use, the
//! input link, and the operations front ends share.

pub mod agent_link;
pub mod api;
pub mod api_server;
pub mod input_link;
pub mod ops;
pub mod script;
pub mod supervisor;

use std::time::Duration;

use tauri::{AppHandle, Manager};

use crate::error::{AppError, Result};
use crate::models::Device;
use crate::runtime::automation::agent_link::AdbLauncher;
use crate::services::adb;
use crate::services::automation::protocol::{
    ImageFormat, Mark, Request, ScreenshotOptions, SettleOptions, Settled, Tree, TreeOptions,
};
use crate::state::AppState;

/// How long a freed connection may take to show up as free after its holders are ended.
const RELEASE_TIMEOUT: Duration = Duration::from_secs(10);
const RELEASE_POLL: Duration = Duration::from_millis(500);

async fn request(app: &AppHandle, serial: &str, request: Request) -> Result<Vec<u8>> {
    let agents = app.state::<AppState>().automation();
    agents
        .request(serial, || AdbLauncher::new(app, serial), request)
        .await
}

pub fn is_running(app: &AppHandle, serial: &str) -> bool {
    app.state::<AppState>().automation().is_running(serial)
}

/// Every window's nodes, read through the device's agent.
pub async fn tree(app: &AppHandle, serial: &str) -> Result<Tree> {
    let payload = request(app, serial, Request::Tree(TreeOptions::default())).await?;
    Ok(serde_json::from_slice(&payload)?)
}

/// A full-size PNG, in the same pixel space as the tree's bounds.
pub async fn screenshot(app: &AppHandle, serial: &str) -> Result<Vec<u8>> {
    screenshot_as(
        app,
        serial,
        ScreenshotOptions {
            max_side: 0,
            format: ImageFormat::Png,
        },
    )
    .await
}

pub async fn screenshot_as(
    app: &AppHandle,
    serial: &str,
    options: ScreenshotOptions,
) -> Result<Vec<u8>> {
    request(app, serial, Request::Screenshot(options)).await
}

/// The agent's count of screen changes, to settle from after an action.
pub async fn mark(app: &AppHandle, serial: &str) -> Result<Mark> {
    let payload = request(app, serial, Request::Mark).await?;
    Ok(serde_json::from_slice(&payload)?)
}

/// Wait on the phone for the screen to change after `options.since` and then go quiet.
pub async fn settle(app: &AppHandle, serial: &str, options: SettleOptions) -> Result<Settled> {
    let payload = request(app, serial, Request::Settle(options)).await?;
    Ok(serde_json::from_slice(&payload)?)
}

/// End the shell processes holding the device's UiAutomation connection, at the user's request:
/// the holder may be their own test run, so this never happens on its own.
pub async fn release(app: &AppHandle, serial: &str) -> Result<()> {
    let adb_path = adb::adb_path(&app.state::<AppState>().tools())?;
    let holders = agent_link::holders(&adb_path, serial).await?;
    let pids: Vec<u32> = holders
        .iter()
        .filter(|holder| holder.killable())
        .map(|holder| holder.pid)
        .collect();
    if pids.is_empty() && !holders.is_empty() {
        return Err(AppError::CommandFailed(
            "The connection is held by an app on the phone. Stop that app, then try again.".into(),
        ));
    }

    if !pids.is_empty() {
        agent_link::kill(&adb_path, serial, &pids).await?;
        let deadline = tokio::time::Instant::now() + RELEASE_TIMEOUT;
        while tokio::time::Instant::now() < deadline {
            let remaining = agent_link::holders(&adb_path, serial).await?;
            if !remaining.iter().any(|holder| pids.contains(&holder.pid)) {
                break;
            }
            tokio::time::sleep(RELEASE_POLL).await;
        }
    }
    app.state::<AppState>()
        .automation()
        .clear_unavailable(serial);
    Ok(())
}

/// Stop the agents and input links of devices that disconnected, and resume scripts waiting for
/// devices that connected.
pub fn devices_changed(app: &AppHandle, devices: &[Device]) {
    let connected: Vec<&str> = devices
        .iter()
        .filter(|device| device.connected)
        .map(|device| device.serial.as_str())
        .collect();
    let state = app.state::<AppState>();
    state.automation().retain(&connected);
    state.automation_input().retain(&connected);
    state.automation_sessions().retain(&connected);
    script::runs::devices_changed(app, &connected);
}
