//! One supervisor task per device runs its phone agent while something uses it. It starts the
//! agent on the first request, replaces it with backoff when the link drops (retrying the requests
//! that were in flight once), stops it after an idle period, and gives up after repeated failures
//! so callers fall back to slower tools. Nothing runs, and no timer ticks, for idle devices.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use crate::error::{AppError, Result};
use crate::runtime::automation::agent_link::{Connection, Launcher, Reader, StartError, Writer};
use crate::services::automation::conflict;
use crate::services::automation::protocol::{self, Frame, Kind, Request};

/// Repeated failures in this window mean the agent cannot run on this phone right now.
const MAX_FAILURES: usize = 5;
const FAILURE_WINDOW: Duration = Duration::from_secs(120);
/// The holder may be a short-lived tool such as `uiautomator dump`, so try again soon.
const BUSY_COOLDOWN: Duration = Duration::from_secs(10);
const FAILING_COOLDOWN: Duration = Duration::from_secs(120);
const BYE_WAIT: Duration = Duration::from_secs(1);
const FRAME_QUEUE: usize = 8;
const STOPPED: &str = "The phone agent was stopped";

#[derive(Debug, Clone)]
pub struct Timing {
    /// With no request for this long, the agent stops.
    pub idle: Duration,
    /// The agent sends a heartbeat every 2 s; silence for this long means it is stuck or gone.
    pub heartbeat_timeout: Duration,
    pub backoff_start: Duration,
    pub backoff_max: Duration,
    /// Covers a first start, which pushes the jar and connects UiAutomation.
    pub reply_timeout: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Timing {
            idle: Duration::from_secs(300),
            heartbeat_timeout: Duration::from_secs(6),
            backoff_start: Duration::from_millis(500),
            backoff_max: Duration::from_secs(30),
            reply_timeout: Duration::from_secs(20),
        }
    }
}

type Reply = oneshot::Sender<Result<Vec<u8>>>;

struct Call {
    request: Request,
    reply: Reply,
    retried: bool,
}

impl Call {
    fn fail(self, message: &str) {
        let _ = self.reply.send(Err(failed(message)));
    }
}

fn failed(message: &str) -> AppError {
    AppError::CommandFailed(message.to_string())
}

/// Why a device's agent is not tried again for a while.
#[derive(Debug, Clone, PartialEq)]
enum Unavailable {
    Busy(String),
    Unsupported(String),
    Failing(String),
}

impl Unavailable {
    /// `None` lasts until the device reconnects.
    fn cooldown(&self) -> Option<Duration> {
        match self {
            Unavailable::Busy(_) => Some(BUSY_COOLDOWN),
            Unavailable::Unsupported(_) => None,
            Unavailable::Failing(_) => Some(FAILING_COOLDOWN),
        }
    }

    fn error(&self) -> AppError {
        match self {
            Unavailable::Busy(message) => AppError::AutomationBusy(message.clone()),
            Unavailable::Unsupported(message) => AppError::CommandFailed(format!(
                "Fast screen reading is not available on this phone ({message})"
            )),
            Unavailable::Failing(message) => AppError::CommandFailed(message.clone()),
        }
    }
}

struct Handle {
    id: u64,
    calls: mpsc::UnboundedSender<Call>,
    stop: Option<oneshot::Sender<()>>,
}

#[derive(Default)]
struct Inner {
    next_id: u64,
    running: HashMap<String, Handle>,
    unavailable: HashMap<String, (Unavailable, Option<Instant>)>,
}

/// The registry of supervisors, one per device with a running (or starting) agent.
#[derive(Default)]
pub struct Agents {
    inner: Mutex<Inner>,
    timing: Timing,
}

impl Agents {
    pub fn new(timing: Timing) -> Self {
        Agents {
            inner: Mutex::default(),
            timing,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        // The guarded maps stay consistent even if a holder panicked.
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn is_running(&self, serial: &str) -> bool {
        self.lock().running.contains_key(serial)
    }

    /// Send `request` to the device's agent, starting one through `launcher` if none runs.
    pub async fn request<L: Launcher>(
        self: &Arc<Self>,
        serial: &str,
        launcher: impl Fn() -> Result<L>,
        request: Request,
    ) -> Result<Vec<u8>> {
        // A second try covers a supervisor that was ending (idle) just as the request arrived.
        for _ in 0..2 {
            let (reply, answer) = oneshot::channel();
            let call = Call {
                request: request.clone(),
                reply,
                retried: false,
            };
            self.dispatch(serial, &launcher, call)?;
            match tokio::time::timeout(self.timing.reply_timeout, answer).await {
                Ok(Ok(result)) => return result,
                Ok(Err(_)) => continue,
                Err(_) => {
                    return Err(AppError::CommandFailed(
                        "The phone agent did not answer in time".into(),
                    ))
                }
            }
        }
        Err(failed(STOPPED))
    }

    fn dispatch<L: Launcher>(
        self: &Arc<Self>,
        serial: &str,
        launcher: &impl Fn() -> Result<L>,
        call: Call,
    ) -> Result<()> {
        let mut inner = self.lock();
        if let Some((reason, until)) = inner.unavailable.get(serial) {
            if until.is_none_or(|until| Instant::now() < until) {
                return Err(reason.error());
            }
            inner.unavailable.remove(serial);
        }

        let call = match inner.running.get(serial) {
            Some(handle) => match handle.calls.send(call) {
                Ok(()) => return Ok(()),
                // The supervisor ended but has not unregistered yet.
                Err(mpsc::error::SendError(call)) => call,
            },
            None => call,
        };

        let launcher = launcher()?;
        let (calls_tx, calls_rx) = mpsc::unbounded_channel();
        let (stop_tx, stop_rx) = oneshot::channel();
        let _ = calls_tx.send(call);
        inner.next_id += 1;
        let id = inner.next_id;
        inner.running.insert(
            serial.to_string(),
            Handle {
                id,
                calls: calls_tx,
                stop: Some(stop_tx),
            },
        );

        let agents = Arc::clone(self);
        let serial = serial.to_string();
        let timing = self.timing.clone();
        tauri::async_runtime::spawn(async move {
            let outcome = supervise(launcher, calls_rx, stop_rx, &timing).await;
            agents.finished(&serial, id, outcome);
        });
        Ok(())
    }

    fn finished(&self, serial: &str, id: u64, outcome: Outcome) {
        let mut inner = self.lock();
        if inner.running.get(serial).is_some_and(|h| h.id == id) {
            inner.running.remove(serial);
        }
        if let Outcome::Unavailable(reason) = outcome {
            let until = reason.cooldown().map(|cooldown| Instant::now() + cooldown);
            inner
                .unavailable
                .insert(serial.to_string(), (reason, until));
        }
    }

    /// Ask a device's agent to stop; its supervisor unregisters once the agent is gone.
    pub fn stop(&self, serial: &str) {
        if let Some(stop) = self
            .lock()
            .running
            .get_mut(serial)
            .and_then(|handle| handle.stop.take())
        {
            let _ = stop.send(());
        }
    }

    /// Stop agents of devices that went away and forget why they were unavailable, so a
    /// reconnected phone gets a fresh try.
    pub fn retain(&self, connected: &[&str]) {
        let gone: Vec<String> = {
            let mut inner = self.lock();
            inner
                .unavailable
                .retain(|serial, _| connected.contains(&serial.as_str()));
            inner
                .running
                .keys()
                .filter(|serial| !connected.contains(&serial.as_str()))
                .cloned()
                .collect()
        };
        for serial in gone {
            self.stop(&serial);
        }
    }

    /// Try the device's agent again on the next request, after the user freed the connection.
    pub fn clear_unavailable(&self, serial: &str) {
        self.lock().unavailable.remove(serial);
    }
}

#[derive(Debug, PartialEq)]
enum Outcome {
    Idle,
    Stopped,
    Unavailable(Unavailable),
}

/// Recent failures, which set the backoff and decide when to give up.
#[derive(Default)]
struct Failures(VecDeque<Instant>);

impl Failures {
    fn record(&mut self) {
        let now = Instant::now();
        self.0.push_back(now);
        while self
            .0
            .front()
            .is_some_and(|first| now.duration_since(*first) > FAILURE_WINDOW)
        {
            self.0.pop_front();
        }
    }

    fn exhausted(&self) -> bool {
        self.0.len() >= MAX_FAILURES
    }

    fn backoff(&self, timing: &Timing) -> Duration {
        match self.0.len() {
            0 => Duration::ZERO,
            n => timing
                .backoff_start
                .saturating_mul(1 << (n - 1).min(16))
                .min(timing.backoff_max),
        }
    }
}

/// Answer every waiting and queued request with `error()`.
fn fail_all(
    calls: &mut mpsc::UnboundedReceiver<Call>,
    waiting: &mut Vec<Call>,
    error: impl Fn() -> AppError,
) {
    for call in waiting.drain(..) {
        let _ = call.reply.send(Err(error()));
    }
    while let Ok(call) = calls.try_recv() {
        let _ = call.reply.send(Err(error()));
    }
}

/// Runs only while there is demand: it waits for a request before every (re)start.
async fn supervise<L: Launcher>(
    launcher: L,
    mut calls: mpsc::UnboundedReceiver<Call>,
    mut stop: oneshot::Receiver<()>,
    timing: &Timing,
) -> Outcome {
    let mut failures = Failures::default();
    let mut waiting: Vec<Call> = Vec::new();
    loop {
        if waiting.is_empty() {
            tokio::select! {
                _ = &mut stop => return Outcome::Stopped,
                call = calls.recv() => match call {
                    Some(call) => waiting.push(call),
                    None => return Outcome::Stopped,
                },
                _ = tokio::time::sleep(timing.idle) => return Outcome::Idle,
            }
        }

        let launched = tokio::select! {
            _ = &mut stop => {
                fail_all(&mut calls, &mut waiting, || failed(STOPPED));
                return Outcome::Stopped;
            }
            launched = async {
                tokio::time::sleep(failures.backoff(timing)).await;
                launcher.launch().await
            } => launched,
        };

        let connection = match launched {
            Ok(connection) => connection,
            Err(error) => {
                let (message, give_up) = match error {
                    StartError::Busy(holders) => {
                        let message = conflict::describe(&holders);
                        (message.clone(), Some(Unavailable::Busy(message)))
                    }
                    StartError::Unsupported(message) => {
                        (message.clone(), Some(Unavailable::Unsupported(message)))
                    }
                    StartError::Failed(error) => {
                        failures.record();
                        let message = error.to_string();
                        let give_up = failures
                            .exhausted()
                            .then(|| Unavailable::Failing(message.clone()));
                        (message, give_up)
                    }
                };
                if let Some(reason) = give_up {
                    fail_all(&mut calls, &mut waiting, || reason.error());
                    return Outcome::Unavailable(reason);
                }
                fail_all(&mut calls, &mut waiting, || failed(&message));
                continue;
            }
        };

        match serve(
            connection,
            &mut calls,
            &mut stop,
            std::mem::take(&mut waiting),
            timing,
        )
        .await
        {
            Ended::Idle => return Outcome::Idle,
            Ended::Stopped => {
                fail_all(&mut calls, &mut waiting, || failed(STOPPED));
                return Outcome::Stopped;
            }
            Ended::Lost(in_flight) => {
                failures.record();
                for mut call in in_flight {
                    if call.retried {
                        call.fail("The phone agent stopped twice during this request");
                    } else {
                        call.retried = true;
                        waiting.push(call);
                    }
                }
                if failures.exhausted() {
                    let reason = Unavailable::Failing("The phone agent keeps stopping".into());
                    fail_all(&mut calls, &mut waiting, || reason.error());
                    return Outcome::Unavailable(reason);
                }
            }
        }
    }
}

enum Ended {
    Idle,
    Stopped,
    /// The link dropped or went silent; carries the requests that got no reply.
    Lost(Vec<Call>),
}

/// Reads frames on their own task, since a frame read cannot be cancelled halfway.
fn read_frames(mut reader: Reader) -> mpsc::Receiver<Frame> {
    let (frames_tx, frames_rx) = mpsc::channel(FRAME_QUEUE);
    tauri::async_runtime::spawn(async move {
        while let Ok(frame) = protocol::read_frame(&mut reader).await {
            if frames_tx.send(frame).await.is_err() {
                break;
            }
        }
    });
    frames_rx
}

async fn send(
    writer: &mut Writer,
    seq: &mut u32,
    call: Call,
    pending: &mut HashMap<u32, Call>,
    timing: &Timing,
) -> bool {
    // 0 is reserved for frames nobody asked for.
    *seq = seq.wrapping_add(1).max(1);
    let bytes = call.request.frame(*seq).encode();
    pending.insert(*seq, call);
    matches!(
        tokio::time::timeout(timing.heartbeat_timeout, writer.write_all(&bytes)).await,
        Ok(Ok(()))
    )
}

async fn serve(
    connection: Connection,
    calls: &mut mpsc::UnboundedReceiver<Call>,
    stop: &mut oneshot::Receiver<()>,
    waiting: Vec<Call>,
    timing: &Timing,
) -> Ended {
    let Connection {
        reader,
        mut writer,
        mut process,
    } = connection;
    let mut frames = read_frames(reader);
    let mut pending: HashMap<u32, Call> = HashMap::new();
    let mut seq = 0u32;
    let mut last_heard = Instant::now();
    let mut last_used = Instant::now();

    for call in waiting {
        if !send(&mut writer, &mut seq, call, &mut pending, timing).await {
            return Ended::Lost(pending.into_values().collect());
        }
    }

    let ended = loop {
        let silent_at = last_heard + timing.heartbeat_timeout;
        let wake_at = if pending.is_empty() {
            silent_at.min(last_used + timing.idle)
        } else {
            silent_at
        };
        tokio::select! {
            _ = &mut *stop => break Ended::Stopped,
            call = calls.recv() => match call {
                Some(call) => {
                    last_used = Instant::now();
                    if !send(&mut writer, &mut seq, call, &mut pending, timing).await {
                        return Ended::Lost(pending.into_values().collect());
                    }
                }
                None => break Ended::Stopped,
            },
            frame = frames.recv() => match frame {
                Some(frame) => {
                    last_heard = Instant::now();
                    if frame.kind != Kind::Heartbeat {
                        if let Some(call) = pending.remove(&frame.seq) {
                            let _ = call.reply.send(protocol::reply_payload(frame));
                        }
                    }
                }
                None => return Ended::Lost(pending.into_values().collect()),
            },
            _ = tokio::time::sleep_until(wake_at) => {
                if Instant::now() >= silent_at {
                    return Ended::Lost(pending.into_values().collect());
                }
                break Ended::Idle;
            }
        }
    };

    for (_, call) in pending.drain() {
        call.fail(STOPPED);
    }
    let bye = Frame::new(Kind::Bye, 0, Vec::new()).encode();
    let _ = tokio::time::timeout(BYE_WAIT, writer.write_all(&bye)).await;
    if let Some(process) = process.as_mut() {
        process.wait(BYE_WAIT).await;
    }
    ended
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::automation::protocol::{Tree, TreeOptions};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::DuplexStream;

    const SERIAL: &str = "phone";
    const EMPTY_TREE: &[u8] = br#"{"windows":[],"truncated":false,"hidden":0}"#;

    #[derive(Clone, Copy, PartialEq)]
    enum Mode {
        Healthy,
        /// Closes the link on the first request.
        DropOnRequest,
        /// Never answers or sends heartbeats.
        Silent,
    }

    enum Step {
        Agent(Mode),
        Fail,
        Busy,
    }

    /// Plays its steps in order, then starts healthy agents.
    #[derive(Clone, Default)]
    struct FakeLauncher {
        steps: Arc<Mutex<VecDeque<Step>>>,
        launches: Arc<AtomicUsize>,
        received: Arc<Mutex<Vec<Kind>>>,
    }

    impl FakeLauncher {
        fn with(steps: Vec<Step>) -> Self {
            FakeLauncher {
                steps: Arc::new(Mutex::new(steps.into())),
                ..FakeLauncher::default()
            }
        }

        fn launches(&self) -> usize {
            self.launches.load(Ordering::SeqCst)
        }

        fn received(&self, kind: Kind) -> bool {
            self.received.lock().unwrap().contains(&kind)
        }
    }

    impl Launcher for FakeLauncher {
        async fn launch(&self) -> std::result::Result<Connection, StartError> {
            self.launches.fetch_add(1, Ordering::SeqCst);
            let step = self.steps.lock().unwrap().pop_front();
            let mode = match step.unwrap_or(Step::Agent(Mode::Healthy)) {
                Step::Agent(mode) => mode,
                Step::Fail => return Err(StartError::Failed(failed("no agent"))),
                Step::Busy => return Err(StartError::Busy(Vec::new())),
            };
            let (ours, theirs) = tokio::io::duplex(64 * 1024);
            tokio::spawn(fake_agent(theirs, mode, Arc::clone(&self.received)));
            let (reader, writer) = tokio::io::split(ours);
            Ok(Connection {
                reader: Box::new(reader),
                writer: Box::new(writer),
                process: None,
            })
        }
    }

    async fn fake_agent(stream: DuplexStream, mode: Mode, received: Arc<Mutex<Vec<Kind>>>) {
        let (mut reader, mut writer) = tokio::io::split(stream);
        let (frames_tx, mut frames) = mpsc::channel(8);
        tokio::spawn(async move {
            while let Ok(frame) = protocol::read_frame(&mut reader).await {
                if frames_tx.send(frame).await.is_err() {
                    break;
                }
            }
        });
        let mut beat = tokio::time::interval(Duration::from_millis(20));
        loop {
            tokio::select! {
                _ = beat.tick(), if mode != Mode::Silent => {
                    let heartbeat = Frame::new(Kind::Heartbeat, 0, Vec::new()).encode();
                    if writer.write_all(&heartbeat).await.is_err() {
                        return;
                    }
                }
                frame = frames.recv() => {
                    let Some(frame) = frame else { return };
                    received.lock().unwrap().push(frame.kind);
                    match (frame.kind, mode) {
                        (Kind::Bye, _) | (_, Mode::DropOnRequest) => return,
                        (_, Mode::Silent) => {}
                        (_, Mode::Healthy) => {
                            let reply = Frame::new(Kind::Result, frame.seq, EMPTY_TREE.to_vec());
                            let _ = writer.write_all(&reply.encode()).await;
                        }
                    }
                }
            }
        }
    }

    fn agents() -> Arc<Agents> {
        Arc::new(Agents::new(Timing {
            idle: Duration::from_millis(200),
            heartbeat_timeout: Duration::from_millis(150),
            backoff_start: Duration::from_millis(5),
            backoff_max: Duration::from_millis(20),
            reply_timeout: Duration::from_secs(3),
        }))
    }

    async fn tree(agents: &Arc<Agents>, launcher: &FakeLauncher) -> Result<Tree> {
        let payload = agents
            .request(
                SERIAL,
                || Ok(launcher.clone()),
                Request::Tree(TreeOptions::default()),
            )
            .await?;
        Ok(serde_json::from_slice(&payload)?)
    }

    async fn wait_until(condition: impl Fn() -> bool) -> bool {
        for _ in 0..100 {
            if condition() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        false
    }

    #[tokio::test]
    async fn starts_on_demand_and_reuses_the_agent() {
        let (agents, launcher) = (agents(), FakeLauncher::default());
        assert!(!agents.is_running(SERIAL));

        tree(&agents, &launcher).await.unwrap();
        tree(&agents, &launcher).await.unwrap();

        assert!(agents.is_running(SERIAL));
        assert_eq!(launcher.launches(), 1);
    }

    #[tokio::test]
    async fn stops_when_idle_and_starts_again_on_the_next_request() {
        let (agents, launcher) = (agents(), FakeLauncher::default());
        tree(&agents, &launcher).await.unwrap();

        assert!(wait_until(|| !agents.is_running(SERIAL)).await);
        assert!(launcher.received(Kind::Bye), "a clean stop says goodbye");

        tree(&agents, &launcher).await.unwrap();
        assert_eq!(launcher.launches(), 2);
    }

    #[tokio::test]
    async fn retries_a_request_once_when_the_link_drops() {
        let agents = agents();
        let launcher = FakeLauncher::with(vec![Step::Agent(Mode::DropOnRequest)]);

        tree(&agents, &launcher).await.unwrap();
        assert_eq!(launcher.launches(), 2);
    }

    #[tokio::test]
    async fn fails_a_request_whose_retry_also_drops() {
        let agents = agents();
        let launcher = FakeLauncher::with(vec![
            Step::Agent(Mode::DropOnRequest),
            Step::Agent(Mode::DropOnRequest),
        ]);

        assert!(tree(&agents, &launcher).await.is_err());
        tree(&agents, &launcher).await.unwrap();
    }

    #[tokio::test]
    async fn replaces_an_agent_that_goes_silent() {
        let agents = agents();
        let launcher = FakeLauncher::with(vec![Step::Agent(Mode::Silent)]);

        tree(&agents, &launcher).await.unwrap();
        assert_eq!(launcher.launches(), 2);
    }

    #[tokio::test]
    async fn gives_up_after_repeated_start_failures() {
        let agents = agents();
        let launcher = FakeLauncher::with((0..MAX_FAILURES).map(|_| Step::Fail).collect());

        for _ in 0..MAX_FAILURES {
            assert!(tree(&agents, &launcher).await.is_err());
        }
        assert!(wait_until(|| !agents.is_running(SERIAL)).await);

        assert!(tree(&agents, &launcher).await.is_err());
        assert_eq!(
            launcher.launches(),
            MAX_FAILURES,
            "no start while unavailable"
        );

        agents.retain(&[]);
        tree(&agents, &launcher).await.unwrap();
    }

    #[tokio::test]
    async fn reports_a_busy_connection_until_released() {
        let agents = agents();
        let launcher = FakeLauncher::with(vec![Step::Busy]);

        let busy = |result: Result<Tree>| matches!(result, Err(AppError::AutomationBusy(_)));
        assert!(busy(tree(&agents, &launcher).await));
        assert!(wait_until(|| !agents.is_running(SERIAL)).await);
        assert!(busy(tree(&agents, &launcher).await));
        assert_eq!(launcher.launches(), 1);

        agents.clear_unavailable(SERIAL);
        tree(&agents, &launcher).await.unwrap();
    }

    #[tokio::test]
    async fn stops_the_agent_of_a_device_that_went_away() {
        let (agents, launcher) = (agents(), FakeLauncher::default());
        tree(&agents, &launcher).await.unwrap();

        agents.retain(&[SERIAL]);
        assert!(agents.is_running(SERIAL));

        agents.retain(&[]);
        assert!(wait_until(|| !agents.is_running(SERIAL)).await);
        assert!(launcher.received(Kind::Bye));
    }

    #[test]
    fn backoff_doubles_up_to_the_cap() {
        let timing = Timing::default();
        let mut failures = Failures::default();
        assert_eq!(failures.backoff(&timing), Duration::ZERO);
        let mut seen = Vec::new();
        for _ in 0..8 {
            failures.record();
            seen.push(failures.backoff(&timing).as_millis());
        }
        assert_eq!(seen, vec![500, 1000, 2000, 4000, 8000, 16000, 30000, 30000]);
    }
}
