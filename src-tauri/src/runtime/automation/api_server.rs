//! The local automation API: off by default, on 127.0.0.1 only, on a random port, behind a bearer
//! token. While it runs, the info file (`services::automation::api::info_path`) says how to reach
//! it, which is how the MCP and CLI modes find it. Idle, it is one listening socket and no timers.

use std::sync::Mutex;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

use crate::error::{AppError, Result};
use crate::models::AutomationApiStatus;
use crate::runtime::automation::api;
use crate::services::automation::api::{info_path, ApiInfo, Call, Reply, CALL_PATH};
use crate::state::AppState;
use crate::util;

const SETTINGS_FILE: &str = "automation.json";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Settings {
    api_enabled: bool,
}

#[derive(Default)]
pub struct ApiServer(Mutex<Option<Running>>);

struct Running {
    port: u16,
    stop: tokio::sync::oneshot::Sender<()>,
}

#[derive(Clone)]
struct Shared {
    app: AppHandle,
    token: String,
    port: u16,
}

/// Start the API at launch when the user turned it on.
pub fn init(app: &AppHandle) {
    let enabled = util::read_json::<Settings>(&settings_file(app))
        .ok()
        .flatten()
        .is_some_and(|settings| settings.api_enabled);
    if enabled {
        if let Err(error) = start(app) {
            eprintln!("automation API did not start: {error}");
        }
    }
}

pub fn status(app: &AppHandle) -> AutomationApiStatus {
    let port = server(app)
        .0
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
        .map(|r| r.port);
    AutomationApiStatus {
        enabled: port.is_some(),
        port,
        mcp_command: mcp_command(),
    }
}

pub fn set_enabled(app: &AppHandle, enabled: bool) -> Result<AutomationApiStatus> {
    if enabled {
        start(app)?;
    } else {
        stop(app);
    }
    util::write_json(
        &settings_file(app),
        &Settings {
            api_enabled: enabled,
        },
    )?;
    Ok(status(app))
}

/// Stop serving and remove the info file, so callers don't reach for a dead port.
pub fn stop(app: &AppHandle) {
    if let Some(running) = server(app)
        .0
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .take()
    {
        let _ = running.stop.send(());
    }
    if let Some(path) = info_path() {
        let _ = std::fs::remove_file(path);
    }
}

fn start(app: &AppHandle) -> Result<()> {
    let mut running = server(app).0.lock().unwrap_or_else(|p| p.into_inner());
    if running.is_some() {
        return Ok(());
    }
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let token = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    write_info(&ApiInfo {
        port,
        token: token.clone(),
    })?;

    let router = Router::new()
        .route(CALL_PATH, post(call))
        .with_state(Shared {
            app: app.clone(),
            token,
            port,
        });
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    tauri::async_runtime::spawn(async move {
        let listener = match tokio::net::TcpListener::from_std(listener) {
            Ok(listener) => listener,
            Err(error) => {
                eprintln!("automation API listener failed: {error}");
                return;
            }
        };
        let shutdown = async {
            let _ = stopped.await;
        };
        if let Err(error) = axum::serve(listener, router)
            .with_graceful_shutdown(shutdown)
            .await
        {
            eprintln!("automation API stopped: {error}");
        }
    });
    *running = Some(Running { port, stop });
    Ok(())
}

async fn call(State(shared): State<Shared>, headers: HeaderMap, body: Bytes) -> Response {
    // A web page can reach localhost too: browsers always send Origin on such requests, and a
    // rebinding attack still shows its own host name.
    if headers.contains_key(header::ORIGIN) || !local_host(&headers, shared.port) {
        return (
            StatusCode::FORBIDDEN,
            "Only local programs may call this API",
        )
            .into_response();
    }
    let authorized = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .is_some_and(|token| same(token.as_bytes(), shared.token.as_bytes()));
    if !authorized {
        return (StatusCode::UNAUTHORIZED, "Missing or wrong token").into_response();
    }
    let call: Call = match serde_json::from_slice(&body) {
        Ok(call) => call,
        Err(error) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(Reply::invalid(error.to_string())),
            )
                .into_response()
        }
    };
    Json(api::dispatch(&shared.app, call).await).into_response()
}

fn local_host(headers: &HeaderMap, port: u16) -> bool {
    let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    [format!("127.0.0.1:{port}"), format!("localhost:{port}")].contains(&host.to_string())
}

/// Compares in constant time, so the token can't be guessed byte by byte from response times.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |diff, (x, y)| diff | (x ^ y)) == 0
}

fn write_info(info: &ApiInfo) -> Result<()> {
    let path = info_path()
        .ok_or_else(|| AppError::Io("No data folder to write the API info to".into()))?;
    util::write_json(&path, info)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// What to register with an MCP client: this executable in MCP mode.
fn mcp_command() -> String {
    let exe = std::env::current_exe()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|_| "zesp-connect".into());
    format!("\"{exe}\" --mcp")
}

fn server(app: &AppHandle) -> &ApiServer {
    app.state::<AppState>().inner().automation_api()
}

fn settings_file(app: &AppHandle) -> std::path::PathBuf {
    app.state::<AppState>().app_data_dir().join(SETTINGS_FILE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_comparison_needs_an_exact_match() {
        assert!(same(b"abc", b"abc"));
        assert!(!same(b"abc", b"abd"));
        assert!(!same(b"abc", b"abcd"));
    }

    #[test]
    fn only_loopback_host_names_on_our_port_pass() {
        let mut headers = HeaderMap::new();
        assert!(!local_host(&headers, 4000), "a request needs a host");
        headers.insert(header::HOST, "127.0.0.1:4000".parse().unwrap());
        assert!(local_host(&headers, 4000));
        headers.insert(header::HOST, "localhost:4000".parse().unwrap());
        assert!(local_host(&headers, 4000));
        headers.insert(header::HOST, "evil.example:4000".parse().unwrap());
        assert!(!local_host(&headers, 4000));
    }
}
