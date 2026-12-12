//! The thread one script run lives on: it installs the run's watchers, runs the script on the
//! app's host, removes the watchers and reports how the run ended.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde_json::Value;
use tauri::{AppHandle, Emitter};

use crate::error::Result;
use crate::models::{RunLogLine, RunStatus};
use crate::runtime::automation::ops;
use crate::runtime::automation::script::engine::{run_script, ScriptError, ScriptJob};
use crate::runtime::automation::script::files::{RotatingFile, Store};
use crate::runtime::automation::script::host::{
    session_watcher_name, AppScriptHost, HostParts, ScriptHost,
};
use crate::runtime::automation::script::library::ScriptPackage;
use crate::runtime::automation::script::runs::{self, RunEnd, EVENT_RUN_LOG};
use crate::runtime::automation::script::stop::StopToken;
use crate::services::automation::action::ActError;
use crate::services::automation::script::log_batch::{LogBatch, LogBatchStep};
use crate::services::automation::watchers::Watcher;
use crate::util::time::unix_now_millis;

const LOG_FILE: &str = "run.log";
const STATE_FILE: &str = "state.json";
const SCRIPT_STACK_BYTES: usize = 8 << 20;
const BYTES_PER_MB: usize = 1 << 20;
const SECONDS_PER_MINUTE: u64 = 60;

/// What the script thread needs to carry out one run.
pub struct RunJob {
    pub app: AppHandle,
    pub id: String,
    pub serial: String,
    pub package: ScriptPackage,
    pub params: Value,
    pub stop: StopToken,
}

/// Starts the run on its own named thread, with room for the engine's stack.
pub fn spawn(job: RunJob) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name(format!("script-{}", job.package.manifest.name))
        .stack_size(SCRIPT_STACK_BYTES)
        .spawn(move || carry_out(job))
        .map(|_| ())
}

fn carry_out(job: RunJob) {
    let logger = Rc::new(RunLogger::open(&job));
    let manifest = &job.package.manifest;
    logger.write(&format!(
        "Started {} {} on {}",
        manifest.title, manifest.version, job.serial
    ));
    let mut watchers: Vec<String> = session_watchers(&manifest.watchers)
        .into_iter()
        .map(|watcher| watcher.name)
        .collect();
    let (end, keep_record) = match install_watchers(&job) {
        Ok(()) => run_on_host(&job, &logger, &mut watchers),
        Err(error) => (RunEnd::failed(&error.to_string()), false),
    };
    remove_watchers(&job, &watchers);
    logger.write(&end.describe());
    logger.flush();
    runs::end_run(&job.app, &job.id, end, keep_record);
}

/// Runs the script and says how it ended and whether to keep its resume record. Adds the
/// watchers the script left behind to `watchers`.
fn run_on_host(job: &RunJob, logger: &Rc<RunLogger>, watchers: &mut Vec<String>) -> (RunEnd, bool) {
    let manifest = &job.package.manifest;
    let host = match build_host(job, logger) {
        Ok(host) => Rc::new(host),
        Err(error) => return (RunEnd::failed(&error.to_string()), false),
    };
    let outcome = run_script(ScriptJob {
        source: &job.package.source,
        params: job.params.clone(),
        memory_bytes: manifest.limits.memory_mb as usize * BYTES_PER_MB,
        deadline: manifest.limits.max_run_minutes.map(|minutes| {
            Instant::now() + Duration::from_secs(u64::from(minutes) * SECONDS_PER_MINUTE)
        }),
        stop: job.stop.clone(),
        host: Rc::clone(&host) as Rc<dyn ScriptHost>,
    });
    watchers.extend(host.registered_watchers());
    let keep_record = keep_resume_record(manifest.resumable, &outcome, host.last_error().as_ref());
    (
        status_for_outcome(&outcome, manifest.limits.max_run_minutes),
        keep_record,
    )
}

fn build_host(job: &RunJob, logger: &Rc<RunLogger>) -> Result<AppScriptHost> {
    let manifest = &job.package.manifest;
    let script_runs = runs::runs(&job.app);
    let on_log = {
        let logger = Rc::clone(logger);
        Box::new(move |line: String| logger.write(&line))
    };
    let on_action = {
        let app = job.app.clone();
        let id = job.id.clone();
        Box::new(move || runs::count_action(&app, &id))
    };
    Ok(AppScriptHost::new(HostParts {
        app: job.app.clone(),
        serial: job.serial.clone(),
        permissions: manifest.permissions.clone(),
        actions_per_minute: manifest.limits.actions_per_minute,
        stop: job.stop.clone(),
        store: Store::open(
            script_runs
                .run_dir(&manifest.name, &job.serial)
                .join(STATE_FILE),
        )?,
        audit: RotatingFile::open(script_runs.audit_file(&manifest.name, &job.serial))?,
        on_log,
        on_action,
    }))
}

/// The manifest's watchers under the names that keep them apart from API clients' watchers.
fn session_watchers(watchers: &[Watcher]) -> Vec<Watcher> {
    watchers
        .iter()
        .map(|watcher| Watcher {
            name: session_watcher_name(&watcher.name),
            ..watcher.clone()
        })
        .collect()
}

fn install_watchers(job: &RunJob) -> Result<()> {
    tauri::async_runtime::handle().block_on(async {
        for watcher in session_watchers(&job.package.manifest.watchers) {
            ops::watch(&job.app, &job.serial, watcher).await?;
        }
        Ok(())
    })
}

/// Watchers are shared per phone, so a run's watchers would keep acting after it ended.
fn remove_watchers(job: &RunJob, names: &[String]) {
    tauri::async_runtime::handle().block_on(async {
        for name in names {
            ops::unwatch(&job.app, &job.serial, name).await;
        }
    });
}

/// Writes a run's log lines to its ring buffer, the script's log file and the UI. The UI gets
/// them in batches, so a script that logs in a tight loop cannot flood it.
struct RunLogger {
    app: AppHandle,
    id: String,
    file: RefCell<Option<RotatingFile>>,
    batch: Arc<Mutex<LogBatch<RunLogLine>>>,
}

impl RunLogger {
    fn open(job: &RunJob) -> Self {
        let path = runs::runs(&job.app)
            .run_dir(&job.package.manifest.name, &job.serial)
            .join(LOG_FILE);
        let logger = Self {
            app: job.app.clone(),
            id: job.id.clone(),
            file: RefCell::new(None),
            batch: Arc::default(),
        };
        match RotatingFile::open(path) {
            Ok(file) => *logger.file.borrow_mut() = Some(file),
            Err(error) => logger.write(&format!("Could not open the log file: {error}")),
        }
        logger
    }

    fn write(&self, text: &str) {
        let line = RunLogLine {
            id: self.id.clone(),
            at: unix_now_millis(),
            text: text.to_string(),
        };
        self.write_to_file(&line);
        runs::record_line(&self.app, &line);
        self.send(line);
    }

    /// Batches are emitted while the batch lock is held, so they reach the UI in order.
    fn send(&self, line: RunLogLine) {
        let mut batch = lock_batch(&self.batch);
        match batch.push(line, Instant::now()) {
            LogBatchStep::Send(lines) => emit_lines(&self.app, &lines),
            LogBatchStep::FlushAfter(delay) => {
                let app = self.app.clone();
                let pending = Arc::clone(&self.batch);
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(delay).await;
                    flush_lines(&app, &pending);
                });
            }
            LogBatchStep::Wait => {}
        }
    }

    /// Sends the lines still held, once the run has ended.
    fn flush(&self) {
        flush_lines(&self.app, &self.batch);
    }

    fn write_to_file(&self, line: &RunLogLine) {
        let mut file = self.file.borrow_mut();
        let Some(writer) = file.as_mut() else {
            return;
        };
        let text = format!("{} {} {}", line.at, line.id, line.text);
        if writer.append_line(&text).is_err() {
            // One failure is enough to report; the ring buffer and the UI still get every line.
            *file = None;
            drop(file);
            self.write("Could not write the log file; later lines are not saved");
        }
    }
}

fn flush_lines(app: &AppHandle, batch: &Mutex<LogBatch<RunLogLine>>) {
    let mut batch = lock_batch(batch);
    let lines = batch.flush(Instant::now());
    if !lines.is_empty() {
        emit_lines(app, &lines);
    }
}

fn emit_lines(app: &AppHandle, lines: &[RunLogLine]) {
    let _ = app.emit(EVENT_RUN_LOG, lines);
}

/// The batch only holds plain data, so a panic elsewhere cannot leave it inconsistent.
fn lock_batch(batch: &Mutex<LogBatch<RunLogLine>>) -> MutexGuard<'_, LogBatch<RunLogLine>> {
    batch.lock().unwrap_or_else(PoisonError::into_inner)
}

fn status_for_outcome(
    outcome: &std::result::Result<(), ScriptError>,
    max_run_minutes: Option<u32>,
) -> RunEnd {
    match (outcome, max_run_minutes) {
        (Ok(()), _) => RunEnd {
            status: RunStatus::Finished,
            error: None,
        },
        (Err(ScriptError::Stopped), _) => RunEnd {
            status: RunStatus::Stopped,
            error: None,
        },
        (Err(ScriptError::TimedOut), Some(minutes)) => {
            RunEnd::failed(&format!("Reached the {minutes} minute limit"))
        }
        (Err(error), _) => RunEnd::failed(&error.to_string()),
    }
}

/// A resumable run that ended because its phone went away starts again when the phone returns.
fn keep_resume_record(
    resumable: bool,
    outcome: &std::result::Result<(), ScriptError>,
    last_error: Option<&ActError>,
) -> bool {
    let ended_on_error = matches!(outcome, Err(error) if *error != ScriptError::Stopped);
    resumable && ended_on_error && matches!(last_error, Some(ActError::DeviceGone { .. }))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::runtime::automation::script::host::fake::FakeHost;

    /// Runs a script whose first call gets `reply`, and returns the outcome with the error the
    /// host kept.
    fn run_against(source: &str, reply: std::result::Result<String, ActError>) -> RunResult {
        let host = Rc::new(FakeHost::replying(reply));
        let outcome = run_script(ScriptJob {
            source,
            params: json!({}),
            memory_bytes: 64 << 20,
            deadline: None,
            stop: StopToken::default(),
            host: Rc::clone(&host) as Rc<dyn ScriptHost>,
        });
        let last_error = host.last_error.borrow().clone();
        (outcome, last_error)
    }

    type RunResult = (std::result::Result<(), ScriptError>, Option<ActError>);

    fn device_gone() -> ActError {
        ActError::DeviceGone {
            reason: "The phone disconnected".into(),
        }
    }

    const TAP_LIKE: &str = r#"tap({ text: "Like" });"#;

    #[test]
    fn status_for_outcome_names_how_the_run_ended() {
        assert_eq!(
            status_for_outcome(&Ok(()), Some(30)),
            RunEnd {
                status: RunStatus::Finished,
                error: None
            }
        );
        assert_eq!(
            status_for_outcome(&Err(ScriptError::Stopped), Some(30)),
            RunEnd {
                status: RunStatus::Stopped,
                error: None
            }
        );
        assert_eq!(
            status_for_outcome(&Err(ScriptError::TimedOut), Some(30)),
            RunEnd::failed("Reached the 30 minute limit")
        );
        let thrown = ScriptError::Thrown {
            message: "Error: no button".into(),
            stack: None,
        };
        assert_eq!(
            status_for_outcome(&Err(thrown), None),
            RunEnd::failed("Error: no button")
        );
    }

    #[test]
    fn keeps_resume_record_after_device_gone() {
        let (outcome, last_error) = run_against(TAP_LIKE, Err(device_gone()));
        assert!(outcome.is_err());
        assert_eq!(last_error, Some(device_gone()));

        assert!(keep_resume_record(true, &outcome, last_error.as_ref()));
        assert!(!keep_resume_record(false, &outcome, last_error.as_ref()));
    }

    #[test]
    fn other_failures_drop_the_resume_record() {
        let (outcome, last_error) = run_against(TAP_LIKE, Err(ActError::failed("no button")));
        assert!(outcome.is_err());
        assert!(!keep_resume_record(true, &outcome, last_error.as_ref()));

        let (outcome, last_error) = run_against("throw new Error('bad');", Ok("ok".into()));
        assert!(outcome.is_err());
        assert!(!keep_resume_record(true, &outcome, last_error.as_ref()));
    }

    #[test]
    fn a_script_that_catches_device_gone_finishes_without_a_record() {
        let source = r#"try { tap({ text: "Like" }); } catch (error) { log(String(error)); }"#;
        let (outcome, last_error) = run_against(source, Err(device_gone()));
        assert_eq!(outcome, Ok(()));
        assert_eq!(last_error, Some(device_gone()));

        assert!(!keep_resume_record(true, &outcome, last_error.as_ref()));
    }

    #[test]
    fn manifest_watchers_get_script_session_names() {
        let watcher: Watcher =
            serde_json::from_value(json!({"name": "popup", "when": {"text": "OK"}})).unwrap();

        let named = session_watchers(&[watcher]);

        assert_eq!(named.len(), 1);
        assert_eq!(named[0].name, "script:popup");
    }
}
