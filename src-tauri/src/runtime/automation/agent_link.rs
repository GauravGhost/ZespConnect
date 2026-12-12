//! Starting the phone agent: push its jar (named by content hash, so it is pushed only when it
//! changed), start it through `app_process`, and accept its connection over an adb reverse tunnel.

use std::future::Future;
use std::path::PathBuf;
use std::time::Duration;

use once_cell::sync::Lazy;
use tauri::{AppHandle, Manager};
use tokio::io::{AsyncRead, AsyncWrite, BufReader};
use tokio::net::TcpListener;
use tokio::process::Child;

use crate::error::{AppError, Result};
use crate::runtime::{mirror, server_link};
use crate::services::adb;
use crate::services::automation::conflict::{self, Holder};
use crate::services::automation::protocol::{self, FailureReason, Hello, Kind, AGENT_CLASS};
use crate::state::AppState;
use crate::util::{self, process};

/// Rebuilt with `scripts/build-automation-agent.sh`.
const AGENT_JAR: &[u8] = include_bytes!("../../../resources/automation-agent.jar");
const LOCAL_JAR: &str = "automation-agent.jar";
const REMOTE_PREFIX: &str = "/data/local/tmp/zesp-agent-";
const MISSING: &str = "missing";
/// Connecting UiAutomation normally takes well under a second.
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
/// Time for the binder of a killed holder to die and free the connection.
const RELEASE_SETTLE: Duration = Duration::from_millis(300);

static JAR_HASH: Lazy<String> = Lazy::new(|| format!("{:016x}", fnv1a(AGENT_JAR)));

/// FNV-1a: stable across builds and toolchains, unlike `DefaultHasher`.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn remote_jar() -> String {
    format!("{REMOTE_PREFIX}{}.jar", *JAR_HASH)
}

pub type Reader = Box<dyn AsyncRead + Send + Unpin>;
pub type Writer = Box<dyn AsyncWrite + Send + Unpin>;

/// An agent that finished its handshake and holds UiAutomation.
pub struct Connection {
    pub reader: Reader,
    pub writer: Writer,
    /// `None` for agents that are not a local process (tests).
    pub process: Option<AgentProcess>,
}

/// The `adb shell` running the agent. Ending it hangs up the remote shell, which ends the agent.
pub struct AgentProcess {
    child: Child,
    log_path: PathBuf,
}

impl AgentProcess {
    /// Give the agent a moment to disconnect UiAutomation cleanly after a Bye.
    pub async fn wait(&mut self, timeout: Duration) {
        let _ = tokio::time::timeout(timeout, self.child.wait()).await;
    }
}

impl Drop for AgentProcess {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
        let _ = std::fs::remove_file(&self.log_path);
    }
}

#[derive(Debug)]
pub enum StartError {
    Busy(Vec<Holder>),
    Unsupported(String),
    Failed(AppError),
}

impl From<AppError> for StartError {
    fn from(error: AppError) -> Self {
        StartError::Failed(error)
    }
}

/// Starts an agent; a trait so the supervisor can be tested against an in-memory agent.
pub trait Launcher: Send + Sync + 'static {
    fn launch(&self) -> impl Future<Output = std::result::Result<Connection, StartError>> + Send;
}

/// Read the agent's Hello and check it is ours and speaks our protocol.
pub async fn handshake<R: AsyncRead + Unpin>(
    reader: &mut R,
    token: &str,
) -> std::result::Result<Hello, StartError> {
    let frame = tokio::time::timeout(HELLO_TIMEOUT, protocol::read_frame(reader))
        .await
        .map_err(|_| AppError::CommandFailed("The phone agent did not answer".into()))??;
    if frame.kind != Kind::Hello {
        return Err(AppError::Parse(format!("expected Hello, got {:?}", frame.kind)).into());
    }
    let hello: Hello = serde_json::from_slice(&frame.payload).map_err(AppError::from)?;
    if hello.token != token {
        return Err(AppError::CommandFailed("The phone agent sent the wrong token".into()).into());
    }
    if let Some(failure) = hello.failure {
        return Err(match failure.reason {
            FailureReason::Busy => StartError::Busy(Vec::new()),
            FailureReason::Unsupported => StartError::Unsupported(failure.message),
            FailureReason::Failed => StartError::Failed(AppError::CommandFailed(failure.message)),
        });
    }
    if hello.version != protocol::VERSION {
        return Err(AppError::CommandFailed(format!(
            "The phone agent speaks protocol {}, expected {}",
            hello.version,
            protocol::VERSION
        ))
        .into());
    }
    Ok(hello)
}

/// Processes on the phone that look like they hold UiAutomation.
pub async fn holders(adb_path: &str, serial: &str) -> Result<Vec<Holder>> {
    let output = adb::shell(adb_path, serial, conflict::PS_COMMAND, adb::DEFAULT_TIMEOUT).await?;
    Ok(conflict::parse_holders(&output.stdout))
}

pub async fn kill(adb_path: &str, serial: &str, pids: &[u32]) -> Result<()> {
    adb::shell(
        adb_path,
        serial,
        &conflict::kill_command(pids),
        adb::DEFAULT_TIMEOUT,
    )
    .await?;
    Ok(())
}

pub struct AdbLauncher {
    adb_path: String,
    serial: String,
    data_dir: PathBuf,
    log_dir: PathBuf,
}

impl AdbLauncher {
    pub fn new(app: &AppHandle, serial: &str) -> Result<Self> {
        let state = app.state::<AppState>();
        Ok(AdbLauncher {
            adb_path: adb::adb_path(&state.tools())?,
            serial: serial.to_string(),
            data_dir: state.app_data_dir().to_path_buf(),
            log_dir: mirror::log_dir(app)?,
        })
    }

    async fn attempt(&self) -> std::result::Result<Connection, StartError> {
        let remote = self.ensure_jar().await?;
        let id = uuid::Uuid::new_v4().simple().to_string();
        let socket = format!("zesp-agent-{}", &id[..8]);
        let token = uuid::Uuid::new_v4().simple().to_string();
        let tunnel = format!("localabstract:{socket}");

        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(AppError::from)?;
        let port = listener.local_addr().map_err(AppError::from)?.port();
        adb::reverse(
            &self.adb_path,
            &self.serial,
            &tunnel,
            port,
            adb::DEFAULT_TIMEOUT,
        )
        .await?;

        let log_path = self
            .log_dir
            .join(format!("agent-{}.log", util::safe_file_name(&self.serial)));
        let command = format!(
            "CLASSPATH={remote} app_process / {AGENT_CLASS} {socket} {token} {}",
            protocol::VERSION
        );
        let args = ["-s", &self.serial, "shell", &command].map(String::from);
        let spawned = process::spawn_captured(&self.adb_path, &args, &log_path, &[]);
        let mut agent = match spawned {
            Ok(child) => AgentProcess { child, log_path },
            Err(error) => {
                self.remove_tunnel(&tunnel).await;
                return Err(error.into());
            }
        };

        let accepted =
            server_link::accept(&listener, &mut agent.child, &agent.log_path, "phone agent").await;
        // The open connection outlives the tunnel rule.
        self.remove_tunnel(&tunnel).await;
        let stream = accepted?;
        let _ = stream.set_nodelay(true);
        let (reader, writer) = stream.into_split();
        let mut reader: Reader = Box::new(BufReader::new(reader));

        match handshake(&mut reader, &token).await {
            Ok(_) => Ok(Connection {
                reader,
                writer: Box::new(writer),
                process: Some(agent),
            }),
            Err(StartError::Busy(_)) => {
                drop(agent);
                Err(StartError::Busy(
                    holders(&self.adb_path, &self.serial)
                        .await
                        .unwrap_or_default(),
                ))
            }
            Err(error) => Err(error),
        }
    }

    /// Push the agent unless this exact build is already there; older builds are removed.
    async fn ensure_jar(&self) -> Result<String> {
        let remote = remote_jar();
        let check = format!("[ -f {remote} ] || {{ rm -f {REMOTE_PREFIX}*.jar; echo {MISSING}; }}");
        let output = adb::shell(&self.adb_path, &self.serial, &check, adb::DEFAULT_TIMEOUT).await?;
        if !output.stdout.contains(MISSING) {
            return Ok(remote);
        }

        let local = self.data_dir.join(LOCAL_JAR);
        std::fs::write(&local, AGENT_JAR)?;
        let pushed = adb::push(
            &self.adb_path,
            &self.serial,
            &local.to_string_lossy(),
            &remote,
            adb::DEFAULT_TIMEOUT,
        )
        .await?;
        if !pushed.success {
            return Err(AppError::CommandFailed(pushed.text()));
        }
        Ok(remote)
    }

    async fn remove_tunnel(&self, tunnel: &str) {
        let _ =
            adb::reverse_remove(&self.adb_path, &self.serial, tunnel, adb::DEFAULT_TIMEOUT).await;
    }
}

impl Launcher for AdbLauncher {
    async fn launch(&self) -> std::result::Result<Connection, StartError> {
        match self.attempt().await {
            // Agents left by an earlier run of the app are ours to end without asking.
            Err(StartError::Busy(holders))
                if !holders.is_empty()
                    && holders.iter().all(|h| h.is_our_agent() && h.killable()) =>
            {
                let pids: Vec<u32> = holders.iter().map(|h| h.pid).collect();
                kill(&self.adb_path, &self.serial, &pids).await?;
                tokio::time::sleep(RELEASE_SETTLE).await;
                self.attempt().await
            }
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::automation::protocol::{Failure, Frame};

    fn hello_bytes(hello: &Hello) -> Vec<u8> {
        Frame::json(Kind::Hello, 0, hello).encode()
    }

    fn hello(token: &str, version: u32, failure: Option<Failure>) -> Hello {
        Hello {
            token: token.into(),
            version,
            sdk: 34,
            failure,
        }
    }

    #[tokio::test]
    async fn accepts_a_matching_hello() {
        let bytes = hello_bytes(&hello("abc", protocol::VERSION, None));
        let hello = handshake(&mut bytes.as_slice(), "abc").await.unwrap();
        assert_eq!(hello.sdk, 34);
    }

    #[tokio::test]
    async fn rejects_a_wrong_token_or_version() {
        let bytes = hello_bytes(&hello("other", protocol::VERSION, None));
        assert!(matches!(
            handshake(&mut bytes.as_slice(), "abc").await,
            Err(StartError::Failed(_))
        ));

        let bytes = hello_bytes(&hello("abc", protocol::VERSION + 1, None));
        assert!(matches!(
            handshake(&mut bytes.as_slice(), "abc").await,
            Err(StartError::Failed(_))
        ));
    }

    #[tokio::test]
    async fn maps_agent_failures() {
        let failure = |reason| {
            Some(Failure {
                reason,
                message: "why".into(),
            })
        };
        let busy = hello_bytes(&hello("abc", 1, failure(FailureReason::Busy)));
        assert!(matches!(
            handshake(&mut busy.as_slice(), "abc").await,
            Err(StartError::Busy(_))
        ));
        let unsupported = hello_bytes(&hello("abc", 1, failure(FailureReason::Unsupported)));
        assert!(matches!(
            handshake(&mut unsupported.as_slice(), "abc").await,
            Err(StartError::Unsupported(message)) if message == "why"
        ));
    }

    #[test]
    fn the_remote_jar_is_named_by_content() {
        assert_eq!(fnv1a(b""), 0xcbf2_9ce4_8422_2325);
        assert_ne!(fnv1a(b"a"), fnv1a(b"b"));
        assert!(remote_jar().starts_with(REMOTE_PREFIX));
        assert!(remote_jar().ends_with(".jar"));
    }
}
