//! The MCP and CLI modes: short-lived processes that relay to the running app's automation API,
//! starting the app in the tray first when it isn't running. They never touch adb themselves.

pub mod cli;
pub mod mcp;

use std::time::Duration;

use tokio::time::Instant;

use crate::services::automation::api::{info_path, ApiInfo, Call, Reply, CALL_PATH};
use crate::util;

/// Starts the app in the tray without showing its window, even when it is already running.
pub const BACKGROUND_ARG: &str = "--background";

const START_TIMEOUT: Duration = Duration::from_secs(20);
const START_POLL: Duration = Duration::from_millis(250);

/// Relays calls, reconnecting once when the app restarted (a new port and token) in between.
#[derive(Default)]
pub struct Relay {
    client: tokio::sync::Mutex<Option<Client>>,
}

impl Relay {
    pub async fn call(&self, call: &Call) -> Result<Reply, String> {
        for _ in 0..2 {
            let client = self.client().await?;
            match client.call(call).await {
                Err(CallError::Unreachable) => *self.client.lock().await = None,
                Err(CallError::Failed(message)) => return Err(message),
                Ok(reply) => return Ok(reply),
            }
        }
        Err("Zesp Connect stopped answering".into())
    }

    async fn client(&self) -> Result<Client, String> {
        let mut client = self.client.lock().await;
        if client.is_none() {
            *client = Some(Client::connect().await?);
        }
        Ok(client.clone().expect("connected above"))
    }
}

#[derive(Clone)]
struct Client {
    http: reqwest::Client,
    info: ApiInfo,
}

enum CallError {
    /// Nothing listens on the port: the app quit or restarted. Safe to retry, the call never ran.
    Unreachable,
    Failed(String),
}

impl Client {
    async fn connect() -> Result<Self, String> {
        let info = match reachable().await {
            Some(info) => info,
            None => {
                launch_app()?;
                wait_until_reachable().await?
            }
        };
        Ok(Client {
            http: reqwest::Client::new(),
            info,
        })
    }

    async fn call(&self, call: &Call) -> Result<Reply, CallError> {
        let response = self
            .http
            .post(format!("http://127.0.0.1:{}{CALL_PATH}", self.info.port))
            .bearer_auth(&self.info.token)
            .json(call)
            .send()
            .await
            .map_err(|error| {
                if error.is_connect() {
                    CallError::Unreachable
                } else {
                    CallError::Failed(format!("Could not reach Zesp Connect: {error}"))
                }
            })?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|error| CallError::Failed(error.to_string()))?;
        serde_json::from_str(&body).map_err(|_| CallError::Failed(format!("{status}: {body}")))
    }
}

async fn reachable() -> Option<ApiInfo> {
    let info: ApiInfo = util::read_json(&info_path()?).ok()??;
    tokio::net::TcpStream::connect(("127.0.0.1", info.port))
        .await
        .ok()?;
    Some(info)
}

async fn wait_until_reachable() -> Result<ApiInfo, String> {
    let deadline = Instant::now() + START_TIMEOUT;
    while Instant::now() < deadline {
        tokio::time::sleep(START_POLL).await;
        if let Some(info) = reachable().await {
            return Ok(info);
        }
    }
    Err("Zesp Connect's automation API is off. Turn it on in Zesp Connect under Features > Automation API, then try again.".into())
}

/// Start the app detached and without our stdio, so an MCP client waiting on our pipes isn't
/// held open by it. A running app just ignores the second start.
fn launch_app() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let mut command = std::process::Command::new(exe);
    command
        .arg(BACKGROUND_ARG)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    command
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("Could not start Zesp Connect: {error}"))
}
