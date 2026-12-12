//! Script runs: starting one on a phone, its status and log, stopping it, and resuming a
//! resumable run when its phone comes back.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager};

use crate::error::{AppError, Result};
use crate::models::{RunInfo, RunLogLine, RunStatus, StartRun};
use crate::runtime::automation::script::library::{Library, ScriptPackage};
use crate::runtime::automation::script::run_thread::{self, RunJob};
use crate::runtime::automation::script::stop::StopToken;
use crate::runtime::hotkeys;
use crate::services::automation::script::manifest::{resolve_params, Manifest};
use crate::state::AppState;
use crate::util::time::unix_now_millis;
use crate::util::validation::validate_serial;
use crate::util::{read_json, safe_file_name, write_json};

pub const EVENT_RUN_CHANGED: &str = "automation:run:changed";
pub const EVENT_RUN_LOG: &str = "automation:run:log";

const MAX_LOG_LINES: usize = 2000;
const KEPT_FINISHED_RUNS: usize = 20;
const RUNS_FOLDER: &str = "runs";
const ACTIVE_FILE: &str = "active.json";
const AUDIT_FILE: &str = "audit.jsonl";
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
    /// The app is quitting: runs end because of that, so their records stay for the next launch.
    exiting: bool,
}

struct RunEntry {
    info: RunInfo,
    stop: StopToken,
    log: VecDeque<RunLogLine>,
    last_action_emit: Option<Instant>,
}

/// How a run ended, as its status and the error text for a failed run.
#[derive(Debug, PartialEq)]
pub struct RunEnd {
    pub status: RunStatus,
    pub error: Option<String>,
}

/// A request checked against its script: what a run needs before it can take the phone.
struct PreparedRun {
    package: ScriptPackage,
    params: Value,
}

pub fn init(app: &AppHandle) {
    runs(app).load_records();
}

pub fn start(app: &AppHandle, request: StartRun) -> Result<RunInfo> {
    let prepared = prepare(app, &request)?;
    launch(app, request, prepared)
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

/// Stops every run as the app quits, keeping the resume records for the next launch.
pub fn exit(app: &AppHandle) {
    runs(app).begin_exit();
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

/// Resumes the runs waiting for a phone that is now connected. A record that no longer fits
/// its script (approval revoked, script deleted, params now invalid) is dropped for good.
pub fn devices_changed(app: &AppHandle, connected: &[&str]) {
    let runs = runs(app);
    for request in runs.take_pending(connected) {
        let script = request.script.clone();
        match prepare(app, &request) {
            Err(error) => {
                eprintln!("script {script} can no longer resume, dropping it: {error}");
                runs.forget(&request.serial);
            }
            Ok(prepared) => {
                if let Err(error) = launch(app, request, prepared) {
                    eprintln!("script {script} did not resume: {error}");
                }
            }
        }
    }
}

pub(super) fn runs(app: &AppHandle) -> &Runs {
    app.state::<AppState>().inner().runs()
}

pub(super) fn end_run(app: &AppHandle, id: &str, end: RunEnd, keep_record: bool) {
    if let Some(info) = runs(app).finish(id, end, keep_record) {
        on_status_changed(app, &info);
    }
}

pub(super) fn record_line(app: &AppHandle, line: &RunLogLine) {
    if let Ok(entry) = runs(app).lock().entry_mut(&line.id) {
        push_line(&mut entry.log, line.clone());
    }
}

pub(super) fn count_action(app: &AppHandle, id: &str) {
    if let Some(info) = runs(app).count_action(id, Instant::now()) {
        let _ = app.emit(EVENT_RUN_CHANGED, &info);
    }
}

fn prepare(app: &AppHandle, request: &StartRun) -> Result<PreparedRun> {
    validate_serial(&request.serial)?;
    let library = Library::new(&app.state::<AppState>().app_data_dir());
    let package = library.load(&request.script)?;
    if !library.is_approved(&package.manifest) {
        return Err(AppError::Invalid(NOT_APPROVED.into()));
    }
    let params = resolve_params(&package.manifest.params, &request.params)?;
    Ok(PreparedRun { package, params })
}

fn launch(app: &AppHandle, request: StartRun, prepared: PreparedRun) -> Result<RunInfo> {
    let (info, stop) = runs(app).begin(&prepared.package.manifest, request)?;
    on_status_changed(app, &info);
    let job = RunJob {
        app: app.clone(),
        id: info.id.clone(),
        serial: info.serial.clone(),
        package: prepared.package,
        params: prepared.params,
        stop,
    };
    if let Err(error) = run_thread::spawn(job) {
        let reason = format!("Could not start the script: {error}");
        end_run(app, &info.id, RunEnd::failed(&reason), false);
        return Err(AppError::Other(reason));
    }
    Ok(info)
}

/// Every run status change goes through here: the UI and the tray follow it.
fn on_status_changed(app: &AppHandle, info: &RunInfo) {
    let _ = app.emit(EVENT_RUN_CHANGED, info);
    hotkeys::sync_kill_switch(app);
    // Rebuilding the tray menu blocks on the main thread, and status changes also come from
    // tokio workers and script threads; queued there, nothing waits on it.
    let handle = app.clone();
    if let Err(error) = app.run_on_main_thread(move || crate::tray::sync(&handle)) {
        eprintln!("tray menu could not be updated: {error}");
    }
}

impl Runs {
    pub fn new(app_data: &Path) -> Self {
        Self {
            runs_dir: app_data.join(RUNS_FOLDER),
            registry: Mutex::new(Registry::default()),
        }
    }

    /// Where a script's log, audit and store live for one phone, so runs of the same script on
    /// two phones never share them.
    pub fn run_dir(&self, script: &str, serial: &str) -> PathBuf {
        self.runs_dir.join(script).join(serial_folder(serial))
    }

    /// Every call a script makes on the phone, one JSON object per line.
    pub fn audit_file(&self, script: &str, serial: &str) -> PathBuf {
        self.run_dir(script, serial).join(AUDIT_FILE)
    }

    fn active_file(&self) -> PathBuf {
        self.runs_dir.join(ACTIVE_FILE)
    }

    /// The registry only holds plain data, so a panic elsewhere cannot leave it inconsistent.
    fn lock(&self) -> MutexGuard<'_, Registry> {
        self.registry.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reads the resume records the last launch left, all waiting for their phones.
    fn load_records(&self) {
        let records: Vec<StartRun> = match read_json(&self.active_file()) {
            Ok(records) => records.unwrap_or_default(),
            Err(error) => {
                eprintln!("script resume records could not be read: {error}");
                Vec::new()
            }
        };
        let mut registry = self.lock();
        registry.pending = records.clone();
        registry.records = records;
    }

    /// A new run supersedes whatever was recorded or waiting for the phone.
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
        registry
            .pending
            .retain(|pending| pending.serial != request.serial);
        let had_record = registry.forget_record(&request.serial);
        if manifest.resumable {
            registry.records.push(request);
        }
        if had_record || manifest.resumable {
            // Resuming is a convenience; a run whose record could not be saved still runs.
            self.save_records(&registry.records);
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
        self.save_records(&registry.records);
        registry
            .entries
            .iter_mut()
            .filter_map(RunEntry::request_stop)
            .collect()
    }

    fn begin_exit(&self) -> Vec<RunInfo> {
        let mut registry = self.lock();
        registry.exiting = true;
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
        self.settle_record(&mut registry, &info.serial, keep_record);
        prune_finished(&mut registry.entries);
        Some(info)
    }

    /// Queues or drops the phone's resume record once its run ended. While the app quits, the
    /// record and `active.json` stay as they are for the next launch.
    fn settle_record(&self, registry: &mut Registry, serial: &str, keep_record: bool) {
        if registry.exiting {
            return;
        }
        if keep_record {
            registry.queue_resume(serial);
        } else if registry.forget_record(serial) {
            self.save_records(&registry.records);
        }
    }

    /// Drops the phone's resume record, waiting or not.
    fn forget(&self, serial: &str) {
        let mut registry = self.lock();
        registry.pending.retain(|pending| pending.serial != serial);
        if registry.forget_record(serial) {
            self.save_records(&registry.records);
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

    /// A failed save only costs a resume, so it is reported rather than returned.
    fn save_records(&self, records: &[StartRun]) {
        if let Err(error) = write_json(&self.active_file(), &records) {
            eprintln!("script resume records could not be saved: {error}");
        }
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
    pub fn failed(reason: &str) -> Self {
        Self {
            status: RunStatus::Failed,
            error: Some(reason.to_string()),
        }
    }

    /// The run's last log line.
    pub fn describe(&self) -> String {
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

/// A serial as a folder name. Wireless serials hold ':', and a serial of only dots would point
/// at a parent folder.
fn serial_folder(serial: &str) -> String {
    let name = safe_file_name(serial);
    if name.chars().all(|c| c == '.') {
        return name.replace('.', "_");
    }
    name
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
    use serde_json::json;

    use super::*;
    use crate::services::automation::script::manifest;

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

    fn temp_runs() -> Runs {
        Runs::new(&std::env::temp_dir().join(format!("zesp-script-runs-{}", uuid::Uuid::new_v4())))
    }

    fn manifest(name: &str, resumable: bool) -> Manifest {
        manifest::parse(&format!(
            r#"{{"name":"{name}","title":"T","description":"D","version":"1.0.0",
                "permissions":[],"params":[],"resumable":{resumable}}}"#
        ))
        .unwrap()
    }

    fn request(script: &str, serial: &str) -> StartRun {
        StartRun {
            script: script.into(),
            serial: serial.into(),
            params: json!({}),
        }
    }

    fn saved_records(runs: &Runs) -> Vec<StartRun> {
        read_json(&runs.active_file()).unwrap().unwrap_or_default()
    }

    fn save_previous_launch(runs: &Runs, records: &[StartRun]) {
        std::fs::create_dir_all(&runs.runs_dir).unwrap();
        write_json(&runs.active_file(), &records).unwrap();
        runs.load_records();
    }

    fn device_gone_end() -> RunEnd {
        RunEnd::failed("The phone disconnected")
    }

    fn begin_resumable(runs: &Runs, serial: &str) -> String {
        let (info, _) = runs
            .begin(&manifest("farm", true), request("farm", serial))
            .unwrap();
        info.id
    }

    #[test]
    fn run_files_are_kept_apart_per_phone() {
        let runs = Runs::new(Path::new("data"));

        assert_eq!(
            runs.run_dir("auto-clicker", "192.168.1.5:5555"),
            Path::new("data/runs/auto-clicker/192.168.1.5_5555")
        );
        assert_eq!(
            runs.audit_file("auto-clicker", "R58M"),
            Path::new("data/runs/auto-clicker/R58M/audit.jsonl")
        );
        assert_eq!(
            runs.run_dir("auto-clicker", ".."),
            Path::new("data/runs/auto-clicker/__")
        );
        assert_eq!(
            runs.run_dir("auto-clicker", "a/../b"),
            Path::new("data/runs/auto-clicker/a_.._b")
        );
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

    #[test]
    fn a_resumable_run_is_recorded_while_it_runs() {
        let runs = temp_runs();

        begin_resumable(&runs, "phone");

        assert_eq!(saved_records(&runs), [request("farm", "phone")]);
        assert!(runs
            .begin(&manifest("farm", true), request("farm", "phone"))
            .is_err());
    }

    #[test]
    fn finishing_with_the_record_kept_queues_a_resume() {
        let runs = temp_runs();
        let id = begin_resumable(&runs, "phone");

        runs.finish(&id, device_gone_end(), true);

        assert_eq!(saved_records(&runs), [request("farm", "phone")]);
        assert_eq!(runs.take_pending(&["phone"]), [request("farm", "phone")]);
    }

    #[test]
    fn a_second_device_gone_in_one_launch_waits_for_the_next_launch() {
        let runs = temp_runs();
        let first = begin_resumable(&runs, "phone");
        runs.finish(&first, device_gone_end(), true);
        assert_eq!(runs.take_pending(&["phone"]).len(), 1);

        let resumed = begin_resumable(&runs, "phone");
        runs.finish(&resumed, device_gone_end(), true);

        assert!(runs.take_pending(&["phone"]).is_empty());
        assert_eq!(saved_records(&runs), [request("farm", "phone")]);
    }

    #[test]
    fn a_run_that_ends_otherwise_forgets_its_record() {
        let runs = temp_runs();
        let id = begin_resumable(&runs, "phone");

        let stopped = RunEnd {
            status: RunStatus::Stopped,
            error: None,
        };
        let info = runs.finish(&id, stopped, false).unwrap();

        assert_eq!(info.status, RunStatus::Stopped);
        assert!(saved_records(&runs).is_empty());
        assert!(runs.take_pending(&["phone"]).is_empty());
    }

    #[test]
    fn stop_all_stops_runs_and_empties_the_records() {
        let runs = temp_runs();
        save_previous_launch(&runs, &[request("farm", "phone-b")]);
        begin_resumable(&runs, "phone-a");

        let stopping = runs.stop_all();

        assert_eq!(stopping.len(), 1);
        assert_eq!(stopping[0].status, RunStatus::Stopping);
        assert!(saved_records(&runs).is_empty());
        assert!(runs.take_pending(&["phone-a", "phone-b"]).is_empty());
    }

    #[test]
    fn begin_replaces_the_phone_record_and_its_pending_resume() {
        let runs = temp_runs();
        save_previous_launch(
            &runs,
            &[request("old", "phone"), request("farm", "other-phone")],
        );

        runs.begin(&manifest("new", true), request("new", "phone"))
            .unwrap();

        assert_eq!(
            saved_records(&runs),
            [request("farm", "other-phone"), request("new", "phone")]
        );
        assert!(runs.take_pending(&["phone"]).is_empty());
    }

    #[test]
    fn a_run_that_cannot_resume_drops_the_phone_record() {
        let runs = temp_runs();
        save_previous_launch(&runs, &[request("old", "phone")]);

        runs.begin(&manifest("plain", false), request("plain", "phone"))
            .unwrap();

        assert!(saved_records(&runs).is_empty());
    }

    #[test]
    fn quitting_stops_runs_and_keeps_their_records() {
        let runs = temp_runs();
        let id = begin_resumable(&runs, "phone");

        let stopping = runs.begin_exit();
        let stopped = RunEnd {
            status: RunStatus::Stopped,
            error: None,
        };
        runs.finish(&id, stopped, false);

        assert_eq!(stopping.len(), 1);
        assert_eq!(stopping[0].status, RunStatus::Stopping);
        assert_eq!(saved_records(&runs), [request("farm", "phone")]);
    }

    #[test]
    fn take_pending_takes_only_connected_phones() {
        let runs = temp_runs();
        save_previous_launch(&runs, &[request("farm", "a"), request("farm", "b")]);

        assert_eq!(runs.take_pending(&["a", "c"]), [request("farm", "a")]);
        assert!(runs.take_pending(&["a"]).is_empty());
        assert_eq!(runs.take_pending(&["b"]), [request("farm", "b")]);
    }

    #[test]
    fn forgetting_a_stale_record_rewrites_active_json() {
        let runs = temp_runs();
        save_previous_launch(&runs, &[request("gone", "a"), request("farm", "b")]);

        runs.forget("a");

        assert_eq!(saved_records(&runs), [request("farm", "b")]);
        assert_eq!(runs.take_pending(&["a", "b"]), [request("farm", "b")]);
    }
}
