//! Script runs: starting one on a phone, its status and log, stopping it, and resuming a
//! resumable run when its phone comes back.

use std::cell::RefCell;
use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager};

use crate::error::{AppError, Result};
use crate::models::{RunInfo, RunLogLine, RunStatus, StartRun};
use crate::runtime::automation::ops;
use crate::runtime::automation::script::engine::{run_script, ScriptError, ScriptJob};
use crate::runtime::automation::script::files::{RotatingFile, Store};
use crate::runtime::automation::script::host::{AppScriptHost, HostParts, ScriptHost};
use crate::runtime::automation::script::library::{Library, ScriptPackage};
use crate::runtime::automation::script::stop::StopToken;
use crate::services::automation::action::ActError;
use crate::services::automation::script::manifest::{resolve_params, Manifest};
use crate::state::AppState;
use crate::util::time::unix_now_millis;
use crate::util::validation::validate_serial;
use crate::util::{read_json, write_json};

pub const EVENT_RUN_CHANGED: &str = "automation:run:changed";
pub const EVENT_RUN_LOG: &str = "automation:run:log";

const MAX_LOG_LINES: usize = 2000;
const KEPT_FINISHED_RUNS: usize = 20;
const RUNS_FOLDER: &str = "runs";
const ACTIVE_FILE: &str = "active.json";
const LOG_FILE: &str = "run.log";
const AUDIT_FILE: &str = "audit.jsonl";
const STATE_FILE: &str = "state.json";
const SCRIPT_STACK_BYTES: usize = 8 << 20;
const BYTES_PER_MB: usize = 1 << 20;
const SECONDS_PER_MINUTE: u64 = 60;
/// A fast script makes many actions a second; the UI only needs the count a few times a second.
const ACTION_EMIT_INTERVAL: Duration = Duration::from_millis(500);
const PHONE_BUSY: &str = "A script is already running on this phone";
const NOT_APPROVED: &str = "Approve this script's permissions first";

/// The runs of this app launch: the active ones and the most recent finished ones, plus the
/// resume records of resumable runs.
pub struct Runs {
    runs_dir: PathBuf,
    registry: Mutex<Registry>,
}

#[derive(Default)]
struct Registry {
    /// In the order the runs started.
    entries: Vec<RunEntry>,
    /// Requests of resumable runs that are active or ended because their phone went away,
    /// mirrored in `active.json`.
    records: Vec<StartRun>,
    /// Records waiting for their phone to connect.
    pending: Vec<StartRun>,
    /// Records already resumed in this launch, so each resumes at most once.
    resumed: HashSet<(String, String)>,
}

struct RunEntry {
    info: RunInfo,
    stop: StopToken,
    log: VecDeque<RunLogLine>,
    last_action_emit: Option<Instant>,
}

/// How a run ended, as its status and the error text for a failed run.
#[derive(Debug, PartialEq)]
struct RunEnd {
    status: RunStatus,
    error: Option<String>,
}

/// What the script thread needs to carry out one run.
struct RunJob {
    app: AppHandle,
    id: String,
    serial: String,
    package: ScriptPackage,
    params: Value,
    stop: StopToken,
}

pub fn init(app: &AppHandle) {
    let runs = runs(app);
    let records: Vec<StartRun> = match read_json(&runs.active_file()) {
        Ok(records) => records.unwrap_or_default(),
        Err(error) => {
            eprintln!("script resume records could not be read: {error}");
            Vec::new()
        }
    };
    let mut registry = runs.lock();
    registry.pending = records.clone();
    registry.records = records;
}

pub fn start(app: &AppHandle, request: StartRun) -> Result<RunInfo> {
    validate_serial(&request.serial)?;
    let library = Library::new(&app.state::<AppState>().app_data_dir());
    let package = library.load(&request.script)?;
    if !library.is_approved(&package.manifest) {
        return Err(AppError::Invalid(NOT_APPROVED.into()));
    }
    let params = resolve_params(&package.manifest.params, &request.params)?;
    let (info, stop) = runs(app).begin(&package.manifest, request)?;
    on_status_changed(app, &info);

    let job = RunJob {
        app: app.clone(),
        id: info.id.clone(),
        serial: info.serial.clone(),
        package,
        params,
        stop,
    };
    let spawned = std::thread::Builder::new()
        .name(format!("script-{}", info.script))
        .stack_size(SCRIPT_STACK_BYTES)
        .spawn(move || carry_out(job));
    if let Err(error) = spawned {
        let reason = format!("Could not start the script: {error}");
        end_run(app, &info.id, RunEnd::failed(&reason), false);
        return Err(AppError::Other(reason));
    }
    Ok(info)
}

pub fn stop(app: &AppHandle, id: &str) -> Result<()> {
    if let Some(info) = runs(app).request_stop(id)? {
        on_status_changed(app, &info);
    }
    Ok(())
}

/// Stops every active run and forgets every resume record.
pub fn stop_all(app: &AppHandle) {
    for info in runs(app).stop_all() {
        on_status_changed(app, &info);
    }
}

/// Newest first.
pub fn list(app: &AppHandle) -> Vec<RunInfo> {
    runs(app)
        .lock()
        .entries
        .iter()
        .rev()
        .map(|entry| entry.info.clone())
        .collect()
}

pub fn logs(app: &AppHandle, id: &str) -> Result<Vec<RunLogLine>> {
    let runs = runs(app);
    let registry = runs.lock();
    let entry = registry.entry(id)?;
    Ok(entry.log.iter().cloned().collect())
}

/// Resumes the runs waiting for a phone that is now connected.
pub fn devices_changed(app: &AppHandle, connected: &[&str]) {
    for request in runs(app).take_pending(connected) {
        let script = request.script.clone();
        if let Err(error) = start(app, request) {
            eprintln!("script {script} did not resume: {error}");
        }
    }
}

/// Every run status change goes through here: the UI and the tray follow it.
fn on_status_changed(app: &AppHandle, info: &RunInfo) {
    let _ = app.emit(EVENT_RUN_CHANGED, info);
    crate::tray::sync(app);
}

fn runs(app: &AppHandle) -> &Runs {
    app.state::<AppState>().inner().runs()
}

/// Runs on the script thread from start to end.
fn carry_out(job: RunJob) {
    let logger = Rc::new(RunLogger::open(&job));
    let manifest = &job.package.manifest;
    logger.write(&format!(
        "Started {} {} on {}",
        manifest.title, manifest.version, job.serial
    ));
    let mut watchers: Vec<String> = manifest
        .watchers
        .iter()
        .map(|watcher| watcher.name.clone())
        .collect();
    let (end, keep_record) = match install_watchers(&job) {
        Ok(()) => run_on_host(&job, &logger, &mut watchers),
        Err(error) => (RunEnd::failed(&error.to_string()), false),
    };
    remove_watchers(&job, &watchers);
    logger.write(&end.describe());
    end_run(&job.app, &job.id, end, keep_record);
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
    let script_dir = runs(&job.app).script_dir(&manifest.name);
    let on_log = {
        let logger = Rc::clone(logger);
        Box::new(move |line: String| logger.write(&line))
    };
    let on_action = {
        let app = job.app.clone();
        let id = job.id.clone();
        Box::new(move || {
            if let Some(info) = runs(&app).count_action(&id, Instant::now()) {
                let _ = app.emit(EVENT_RUN_CHANGED, &info);
            }
        })
    };
    Ok(AppScriptHost::new(HostParts {
        app: job.app.clone(),
        serial: job.serial.clone(),
        permissions: manifest.permissions.clone(),
        actions_per_minute: manifest.limits.actions_per_minute,
        stop: job.stop.clone(),
        store: Store::open(script_dir.join(STATE_FILE))?,
        audit: RotatingFile::open(runs(&job.app).audit_file(&manifest.name))?,
        on_log,
        on_action,
    }))
}

fn install_watchers(job: &RunJob) -> Result<()> {
    tauri::async_runtime::handle().block_on(async {
        for watcher in &job.package.manifest.watchers {
            ops::watch(&job.app, &job.serial, watcher.clone()).await?;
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

fn end_run(app: &AppHandle, id: &str, end: RunEnd, keep_record: bool) {
    if let Some(info) = runs(app).finish(id, end, keep_record) {
        on_status_changed(app, &info);
    }
}

/// Writes a run's log lines to its ring buffer, the script's log file and the UI.
struct RunLogger {
    app: AppHandle,
    id: String,
    file: RefCell<Option<RotatingFile>>,
}

impl RunLogger {
    fn open(job: &RunJob) -> Self {
        let path = runs(&job.app)
            .script_dir(&job.package.manifest.name)
            .join(LOG_FILE);
        let logger = Self {
            app: job.app.clone(),
            id: job.id.clone(),
            file: RefCell::new(None),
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
        runs(&self.app).push_log(&line);
        let _ = self.app.emit(EVENT_RUN_LOG, &line);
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

impl Runs {
    pub fn new(app_data: &Path) -> Self {
        Self {
            runs_dir: app_data.join(RUNS_FOLDER),
            registry: Mutex::new(Registry::default()),
        }
    }

    /// Where a script's log, audit and store live.
    fn script_dir(&self, script: &str) -> PathBuf {
        self.runs_dir.join(script)
    }

    /// Every call a script makes, one JSON object per line.
    pub fn audit_file(&self, script: &str) -> PathBuf {
        self.script_dir(script).join(AUDIT_FILE)
    }

    fn active_file(&self) -> PathBuf {
        self.runs_dir.join(ACTIVE_FILE)
    }

    /// The registry only holds plain data, so a panic elsewhere cannot leave it inconsistent.
    fn lock(&self) -> MutexGuard<'_, Registry> {
        self.registry.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn begin(&self, manifest: &Manifest, request: StartRun) -> Result<(RunInfo, StopToken)> {
        let mut registry = self.lock();
        let infos: Vec<RunInfo> = registry
            .entries
            .iter()
            .map(|entry| entry.info.clone())
            .collect();
        check_free(&infos, &request.serial)?;
        let info = RunInfo {
            id: uuid::Uuid::new_v4().to_string(),
            script: manifest.name.clone(),
            title: manifest.title.clone(),
            serial: request.serial.clone(),
            status: RunStatus::Running,
            started_at: unix_now_millis(),
            ended_at: None,
            actions: 0,
            error: None,
        };
        if manifest.resumable {
            registry.forget_record(&request.serial);
            registry.records.push(request);
            // Resuming is a convenience; a run whose record could not be saved still runs.
            if let Err(error) = self.save_records(&registry.records) {
                eprintln!("script resume record could not be saved: {error}");
            }
        }
        let entry = RunEntry::new(info.clone());
        let stop = entry.stop.clone();
        registry.entries.push(entry);
        Ok((info, stop))
    }

    fn request_stop(&self, id: &str) -> Result<Option<RunInfo>> {
        let mut registry = self.lock();
        let entry = registry.entry_mut(id)?;
        Ok(entry.request_stop())
    }

    fn stop_all(&self) -> Vec<RunInfo> {
        let mut registry = self.lock();
        registry.pending.clear();
        registry.records.clear();
        if let Err(error) = self.save_records(&registry.records) {
            eprintln!("script resume records could not be cleared: {error}");
        }
        registry
            .entries
            .iter_mut()
            .filter_map(RunEntry::request_stop)
            .collect()
    }

    fn finish(&self, id: &str, end: RunEnd, keep_record: bool) -> Option<RunInfo> {
        let mut registry = self.lock();
        let entry = registry.entry_mut(id).ok()?;
        entry.info.status = end.status;
        entry.info.error = end.error;
        entry.info.ended_at = Some(unix_now_millis());
        let info = entry.info.clone();
        if keep_record {
            registry.queue_resume(&info.serial);
        } else if registry.forget_record(&info.serial) {
            if let Err(error) = self.save_records(&registry.records) {
                eprintln!("script resume records could not be saved: {error}");
            }
        }
        prune_finished(&mut registry.entries);
        Some(info)
    }

    fn push_log(&self, line: &RunLogLine) {
        if let Ok(entry) = self.lock().entry_mut(&line.id) {
            push_line(&mut entry.log, line.clone());
        }
    }

    /// Counts an action. Returns the run to show when enough time passed since the last update.
    fn count_action(&self, id: &str, now: Instant) -> Option<RunInfo> {
        let mut registry = self.lock();
        let entry = registry.entry_mut(id).ok()?;
        entry.info.actions += 1;
        let due = entry
            .last_action_emit
            .is_none_or(|last| now.duration_since(last) >= ACTION_EMIT_INTERVAL);
        if !due {
            return None;
        }
        entry.last_action_emit = Some(now);
        Some(entry.info.clone())
    }

    fn take_pending(&self, connected: &[&str]) -> Vec<StartRun> {
        let mut registry = self.lock();
        let (ready, waiting) = std::mem::take(&mut registry.pending)
            .into_iter()
            .partition(|request| connected.contains(&request.serial.as_str()));
        registry.pending = waiting;
        for request in &ready {
            registry
                .resumed
                .insert((request.script.clone(), request.serial.clone()));
        }
        ready
    }

    fn save_records(&self, records: &[StartRun]) -> Result<()> {
        write_json(&self.active_file(), &records)
    }
}

impl Registry {
    fn entry(&self, id: &str) -> Result<&RunEntry> {
        self.entries
            .iter()
            .find(|entry| entry.info.id == id)
            .ok_or_else(|| unknown_run(id))
    }

    fn entry_mut(&mut self, id: &str) -> Result<&mut RunEntry> {
        self.entries
            .iter_mut()
            .find(|entry| entry.info.id == id)
            .ok_or_else(|| unknown_run(id))
    }

    /// Removes the phone's resume record. Returns whether there was one.
    fn forget_record(&mut self, serial: &str) -> bool {
        let before = self.records.len();
        self.records.retain(|record| record.serial != serial);
        self.records.len() != before
    }

    /// Lets the phone's record resume when the phone connects again, unless it already resumed
    /// in this launch; then it waits for the next launch.
    fn queue_resume(&mut self, serial: &str) {
        let Some(record) = self.records.iter().find(|record| record.serial == serial) else {
            return;
        };
        let key = (record.script.clone(), record.serial.clone());
        if !self.resumed.contains(&key) && !self.pending.contains(record) {
            self.pending.push(record.clone());
        }
    }
}

impl RunEntry {
    fn new(info: RunInfo) -> Self {
        Self {
            info,
            stop: StopToken::default(),
            log: VecDeque::new(),
            last_action_emit: None,
        }
    }

    /// Returns the changed run, or `None` if it was not running.
    fn request_stop(&mut self) -> Option<RunInfo> {
        if self.info.status != RunStatus::Running {
            return None;
        }
        self.stop.stop();
        self.info.status = RunStatus::Stopping;
        Some(self.info.clone())
    }
}

impl RunEnd {
    fn failed(reason: &str) -> Self {
        Self {
            status: RunStatus::Failed,
            error: Some(reason.to_string()),
        }
    }

    /// The run's last log line.
    fn describe(&self) -> String {
        match (&self.status, &self.error) {
            (RunStatus::Failed, Some(error)) => format!("Failed: {error}"),
            (RunStatus::Stopped, _) => "Stopped".into(),
            _ => "Finished".into(),
        }
    }
}

fn unknown_run(id: &str) -> AppError {
    AppError::Invalid(format!("No script run with id {id}"))
}

fn push_line(log: &mut VecDeque<RunLogLine>, line: RunLogLine) {
    if log.len() == MAX_LOG_LINES {
        log.pop_front();
    }
    log.push_back(line);
}

/// Keeps every active run and the most recent finished ones.
fn prune_finished(entries: &mut Vec<RunEntry>) {
    let finished = entries
        .iter()
        .filter(|entry| !entry.info.status.is_active())
        .count();
    // Entries are in start order, so the oldest finished runs come first.
    let mut excess = finished.saturating_sub(KEPT_FINISHED_RUNS);
    entries.retain(|entry| {
        if excess == 0 || entry.info.status.is_active() {
            return true;
        }
        excess -= 1;
        false
    });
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

fn check_free(active: &[RunInfo], serial: &str) -> Result<()> {
    let busy = active
        .iter()
        .any(|run| run.serial == serial && run.status.is_active());
    if busy {
        return Err(AppError::Invalid(PHONE_BUSY.into()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use serde_json::json;

    use super::*;
    use crate::runtime::automation::script::engine::{run_script, ScriptJob};
    use crate::runtime::automation::script::host::fake::FakeHost;

    fn run_info(id: &str, serial: &str, status: RunStatus) -> RunInfo {
        RunInfo {
            id: id.into(),
            script: "auto-clicker".into(),
            title: "Auto clicker".into(),
            serial: serial.into(),
            status,
            started_at: 0,
            ended_at: None,
            actions: 0,
            error: None,
        }
    }

    fn device_gone() -> ActError {
        ActError::DeviceGone {
            reason: "The phone disconnected".into(),
        }
    }

    #[test]
    fn ring_buffer_keeps_the_last_2000_lines() {
        let mut log = VecDeque::new();
        for index in 0..2500 {
            push_line(
                &mut log,
                RunLogLine {
                    id: "run".into(),
                    at: index,
                    text: format!("line {index}"),
                },
            );
        }

        assert_eq!(log.len(), 2000);
        assert_eq!(log.front().map(|line| line.at), Some(500));
        assert_eq!(log.back().map(|line| line.at), Some(2499));
    }

    #[test]
    fn keeps_only_twenty_finished_runs() {
        let mut entries: Vec<RunEntry> = (0..30)
            .map(|index| run_info(&format!("done-{index}"), "phone", RunStatus::Finished))
            .chain([run_info("active", "phone", RunStatus::Running)])
            .map(RunEntry::new)
            .collect();

        prune_finished(&mut entries);

        let ids: Vec<&str> = entries.iter().map(|entry| entry.info.id.as_str()).collect();
        assert_eq!(ids.len(), 21);
        assert!(ids.contains(&"active"));
        assert!(ids.contains(&"done-29"));
        assert!(ids.contains(&"done-10"));
        assert!(!ids.contains(&"done-9"));
    }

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
        let host = Rc::new(FakeHost::replying(Err(device_gone())));
        let outcome = run_script(ScriptJob {
            source: r#"tap({ text: "Like" });"#,
            params: json!({}),
            memory_bytes: 64 << 20,
            deadline: None,
            stop: StopToken::default(),
            host,
        });
        assert!(outcome.is_err());

        assert!(keep_resume_record(true, &outcome, Some(&device_gone())));
        assert!(!keep_resume_record(false, &outcome, Some(&device_gone())));
        assert!(!keep_resume_record(
            true,
            &outcome,
            Some(&ActError::failed("no button"))
        ));
        assert!(!keep_resume_record(true, &outcome, None));
        // The script caught the error and finished on its own.
        assert!(!keep_resume_record(true, &Ok(()), Some(&device_gone())));
    }

    #[test]
    fn second_run_on_a_phone_is_refused() {
        let active = [
            run_info("one", "phone-a", RunStatus::Running),
            run_info("two", "phone-b", RunStatus::Finished),
        ];

        let error = check_free(&active, "phone-a").unwrap_err();
        assert_eq!(
            error.to_string(),
            "A script is already running on this phone"
        );
        assert!(check_free(&active, "phone-b").is_ok());
        assert!(check_free(&active, "phone-c").is_ok());
    }
}
