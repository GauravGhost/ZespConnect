use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use crate::models::{
    Device, GameOptions, LauncherSettings, MirrorKind, MirrorProcess, MirrorSession,
    MirrorSessionSpec, ReconnectTarget, SoundRoute, ToolKind, ToolStatus,
};
use crate::runtime::automation::api_server::ApiServer;
use crate::runtime::automation::input_link::InputLinks;
use crate::runtime::automation::ops::Sessions;
use crate::runtime::automation::script::runs::Runs;
use crate::runtime::automation::supervisor::Agents;
use crate::runtime::clipboard_sync::SavedPhones;
use crate::runtime::controller_passthrough::Passthrough;
use crate::runtime::game_mode::GameSessions;
use crate::runtime::mirror_session::ControlChannel;
use crate::runtime::recording::{Recordings, VideoTap};
use crate::runtime::shell::ShellSessions;
use crate::util;

/// A tracked scrcpy window plus the channel that asks its watcher to stop it.
pub struct MirrorHandle {
    pub info: MirrorProcess,
    pub stop: tokio::sync::oneshot::Sender<()>,
}

/// A tracked in-app mirror session plus the channel that asks its supervisor to
/// stop it and the one that injects input into the device.
pub struct SessionHandle {
    pub info: MirrorSession,
    pub stop: tokio::sync::oneshot::Sender<()>,
    pub control: ControlChannel,
    /// Where the video read loop copies packets while the session records.
    pub video_tap: tokio::sync::watch::Sender<Option<VideoTap>>,
}

/// One background link per device (phone audio, clipboard sync, now playing), each stopped through
/// its sender.
/// Every link gets an id so a link that finishes late cannot unregister its replacement.
#[derive(Default)]
pub struct DeviceLinks {
    next_id: AtomicU64,
    links: RwLock<HashMap<String, (u64, tokio::sync::oneshot::Sender<()>)>>,
}

impl DeviceLinks {
    pub fn serials(&self) -> Vec<String> {
        self.links
            .read()
            .map(|guard| guard.keys().cloned().collect())
            .unwrap_or_default()
    }

    pub fn contains(&self, serial: &str) -> bool {
        self.links
            .read()
            .map(|guard| guard.contains_key(serial))
            .unwrap_or(false)
    }

    /// Register a running link and return its id, or `None` when the device already has one.
    pub fn insert(&self, serial: &str, stop: tokio::sync::oneshot::Sender<()>) -> Option<u64> {
        let mut guard = self.links.write().ok()?;
        if guard.contains_key(serial) {
            return None;
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        guard.insert(serial.to_string(), (id, stop));
        Some(id)
    }

    /// Ask a device's link to stop; its task unregisters it once torn down.
    pub fn stop(&self, serial: &str) {
        if let Ok(mut guard) = self.links.write() {
            if let Some((_, stop)) = guard.remove(serial) {
                let _ = stop.send(());
            }
        }
    }

    /// Forget a link that has ended, unless it was already replaced.
    pub fn finished(&self, serial: &str, id: u64) {
        if let Ok(mut guard) = self.links.write() {
            if guard.get(serial).is_some_and(|(current, _)| *current == id) {
                guard.remove(serial);
            }
        }
    }
}

/// Shared, process-wide state. Guards are only ever held for short,
/// synchronous critical sections (never across `.await`).
pub struct AppState {
    tools: RwLock<ToolStatus>,
    tool_overrides: RwLock<HashMap<String, String>>,
    devices: RwLock<Vec<Device>>,
    mirrors: RwLock<HashMap<u32, MirrorHandle>>,
    sessions: RwLock<HashMap<u64, SessionHandle>>,
    pending_sessions: RwLock<HashMap<u64, MirrorSessionSpec>>,
    aspects: RwLock<HashMap<u64, f64>>,
    /// Sessions whose video stream has forwarded its first packet: the capture is
    /// up, so control messages that would crash the server if sent earlier are safe.
    streaming: RwLock<HashSet<u64>>,
    /// Desktop sessions whose user turned the phone's own screen on.
    phone_screens: RwLock<HashSet<u64>>,
    next_session: AtomicU64,
    app_data_dir: PathBuf,
    tracker: RwLock<Option<tauri::async_runtime::JoinHandle<()>>>,
    logcats: RwLock<HashMap<String, tauri::async_runtime::JoinHandle<()>>>,
    /// Bumped by every stop, so a stream whose app lookup outlived a stop never starts.
    logcat_epoch: AtomicU64,
    pairing: AtomicBool,
    pairing_cancel: RwLock<Option<tokio::sync::oneshot::Sender<()>>>,
    reconnect_targets: RwLock<Vec<ReconnectTarget>>,
    selected: RwLock<Option<String>>,
    phone_audio: DeviceLinks,
    /// Devices whose running sound link also keeps the sound on the phone.
    phone_audio_shared: RwLock<HashSet<String>>,
    clipboard_sync: DeviceLinks,
    clipboard_phones: SavedPhones,
    now_playing: DeviceLinks,
    performance: DeviceLinks,
    processes: DeviceLinks,
    recordings: Recordings,
    shells: ShellSessions,
    games: GameSessions,
    controller_passthrough: Passthrough,
    launcher_settings: RwLock<LauncherSettings>,
    launcher_registered: AtomicBool,
    launcher_refreshed: RwLock<HashSet<String>>,
    automation: Arc<Agents>,
    automation_input: Arc<InputLinks>,
    automation_sessions: Arc<Sessions>,
    automation_api: ApiServer,
    runs: Runs,
}

impl AppState {
    pub fn new(app_data_dir: PathBuf) -> Self {
        let overrides = load_overrides(&app_data_dir).unwrap_or_default();
        let selected = load_selected(&app_data_dir);
        let clipboard_phones = SavedPhones::load(&app_data_dir);
        let controller_passthrough = Passthrough::load(&app_data_dir);
        let runs = Runs::new(&app_data_dir);
        AppState {
            tools: RwLock::new(ToolStatus::default()),
            tool_overrides: RwLock::new(overrides),
            devices: RwLock::new(Vec::new()),
            mirrors: RwLock::new(HashMap::new()),
            sessions: RwLock::new(HashMap::new()),
            pending_sessions: RwLock::new(HashMap::new()),
            aspects: RwLock::new(HashMap::new()),
            streaming: RwLock::new(HashSet::new()),
            phone_screens: RwLock::new(HashSet::new()),
            next_session: AtomicU64::new(1),
            app_data_dir,
            tracker: RwLock::new(None),
            logcats: RwLock::new(HashMap::new()),
            logcat_epoch: AtomicU64::new(0),
            pairing: AtomicBool::new(false),
            pairing_cancel: RwLock::new(None),
            reconnect_targets: RwLock::new(Vec::new()),
            selected: RwLock::new(selected),
            phone_audio: DeviceLinks::default(),
            phone_audio_shared: RwLock::new(HashSet::new()),
            clipboard_sync: DeviceLinks::default(),
            clipboard_phones,
            now_playing: DeviceLinks::default(),
            performance: DeviceLinks::default(),
            processes: DeviceLinks::default(),
            recordings: Recordings::default(),
            shells: ShellSessions::default(),
            games: GameSessions::default(),
            controller_passthrough,
            launcher_settings: RwLock::new(LauncherSettings::default()),
            launcher_registered: AtomicBool::new(false),
            launcher_refreshed: RwLock::new(HashSet::new()),
            automation: Arc::default(),
            automation_input: Arc::default(),
            automation_sessions: Arc::default(),
            automation_api: ApiServer::default(),
            runs,
        }
    }

    /// Phone agents for automation, one per device while in use.
    pub fn automation(&self) -> Arc<Agents> {
        Arc::clone(&self.automation)
    }

    /// Control-only scrcpy servers that inject automation input.
    pub fn automation_input(&self) -> Arc<InputLinks> {
        Arc::clone(&self.automation_input)
    }

    /// Per-device automation state: the last screen an operation returned, and watchers.
    pub fn automation_sessions(&self) -> Arc<Sessions> {
        Arc::clone(&self.automation_sessions)
    }

    /// The local automation API server, while it is on.
    pub fn automation_api(&self) -> &ApiServer {
        &self.automation_api
    }

    /// Automation script runs: active, recently finished, and waiting to resume.
    pub fn runs(&self) -> &Runs {
        &self.runs
    }

    /// Devices whose sound plays on the computer.
    pub fn phone_audio(&self) -> &DeviceLinks {
        &self.phone_audio
    }

    /// Where the device's sound plays.
    pub fn phone_audio_route(&self, serial: &str) -> SoundRoute {
        if !self.phone_audio.contains(serial) {
            return SoundRoute::Phone;
        }
        let shared = self
            .phone_audio_shared
            .read()
            .map(|guard| guard.contains(serial))
            .unwrap_or(false);
        if shared {
            SoundRoute::Both
        } else {
            SoundRoute::Computer
        }
    }

    /// Record whether the device's newly started sound link keeps the sound on the phone too.
    pub fn set_phone_audio_shared(&self, serial: &str, shared: bool) {
        if let Ok(mut guard) = self.phone_audio_shared.write() {
            if shared {
                guard.insert(serial.to_string());
            } else {
                guard.remove(serial);
            }
        }
    }

    /// Devices whose clipboard is kept in sync with the computer's.
    pub fn clipboard_sync(&self) -> &DeviceLinks {
        &self.clipboard_sync
    }

    /// Phones whose clipboard sync resumes on its own.
    pub fn clipboard_phones(&self) -> &SavedPhones {
        &self.clipboard_phones
    }

    /// The device whose media sessions the main window is watching (at most one).
    pub fn now_playing(&self) -> &DeviceLinks {
        &self.now_playing
    }

    /// The device whose vitals the Performance page is streaming.
    pub fn performance(&self) -> &DeviceLinks {
        &self.performance
    }

    /// The device whose process table the Processes page is streaming.
    pub fn processes(&self) -> &DeviceLinks {
        &self.processes
    }

    pub fn app_data_dir(&self) -> PathBuf {
        self.app_data_dir.clone()
    }

    pub fn overrides_file(&self) -> PathBuf {
        self.app_data_dir.join("tool-paths.json")
    }

    pub fn tools(&self) -> ToolStatus {
        self.tools
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    pub fn set_tools(&self, status: ToolStatus) {
        if let Ok(mut guard) = self.tools.write() {
            *guard = status;
        }
    }

    pub fn adb_path(&self) -> Option<String> {
        self.tools
            .read()
            .ok()
            .and_then(|guard| guard.adb.path.clone())
    }

    pub fn scrcpy_path(&self) -> Option<String> {
        self.tools
            .read()
            .ok()
            .and_then(|guard| guard.scrcpy.path.clone())
    }

    pub fn devices(&self) -> Vec<Device> {
        self.devices
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    /// A connected device's model and SDK level, for file names and feature checks.
    pub fn device(&self, serial: &str) -> Option<Device> {
        self.devices
            .read()
            .ok()
            .and_then(|guard| guard.iter().find(|device| device.serial == serial).cloned())
    }

    /// A connected device's Android API level from the device list, without asking the phone.
    pub fn device_api_level(&self, serial: &str) -> Option<u32> {
        self.device(serial)?.api_level()
    }

    pub fn set_devices(&self, devices: Vec<Device>) {
        if let Ok(mut guard) = self.devices.write() {
            *guard = devices;
        }
    }

    pub fn list_mirrors(&self) -> Vec<MirrorProcess> {
        self.mirrors
            .read()
            .map(|guard| guard.values().map(|handle| handle.info.clone()).collect())
            .unwrap_or_default()
    }

    pub fn set_mirror(&self, info: MirrorProcess, stop: tokio::sync::oneshot::Sender<()>) {
        if let Ok(mut guard) = self.mirrors.write() {
            guard.insert(info.pid, MirrorHandle { info, stop });
        }
    }

    pub fn remove_mirror(&self, pid: u32) {
        if let Ok(mut guard) = self.mirrors.write() {
            guard.remove(&pid);
        }
    }

    pub fn take_mirror(&self, pid: u32) -> Option<MirrorHandle> {
        self.mirrors
            .write()
            .ok()
            .and_then(|mut guard| guard.remove(&pid))
    }

    pub fn drain_mirrors(&self) -> Vec<MirrorHandle> {
        self.mirrors
            .write()
            .map(|mut guard| guard.drain().map(|(_, handle)| handle).collect())
            .unwrap_or_default()
    }

    pub fn next_session_id(&self) -> u64 {
        self.next_session.fetch_add(1, Ordering::SeqCst)
    }

    /// Remember a session's settings until its window asks for the stream.
    pub fn set_pending_session(&self, id: u64, spec: MirrorSessionSpec) {
        if let Ok(mut guard) = self.pending_sessions.write() {
            guard.insert(id, spec);
        }
    }

    pub fn take_pending_session(&self, id: u64) -> Option<MirrorSessionSpec> {
        self.pending_sessions
            .write()
            .ok()
            .and_then(|mut guard| guard.remove(&id))
    }

    /// Remember a session's video aspect ratio (`width / height`) so its window can
    /// keep that shape on every resize.
    pub fn set_aspect(&self, id: u64, aspect: f64) {
        if let Ok(mut guard) = self.aspects.write() {
            guard.insert(id, aspect);
        }
    }

    /// A session's video aspect ratio, once its first frame has revealed it.
    pub fn aspect(&self, id: u64) -> Option<f64> {
        self.aspects
            .read()
            .ok()
            .and_then(|guard| guard.get(&id).copied())
    }

    /// Mark that a session's video stream has started forwarding packets.
    pub fn set_streaming(&self, id: u64) {
        if let Ok(mut guard) = self.streaming.write() {
            guard.insert(id);
        }
    }

    /// Whether a session's video stream has forwarded at least one packet.
    pub fn is_streaming(&self, id: u64) -> bool {
        self.streaming
            .read()
            .map(|guard| guard.contains(&id))
            .unwrap_or(false)
    }

    pub fn set_phone_screen(&self, id: u64, on: bool) {
        if let Ok(mut guard) = self.phone_screens.write() {
            if on {
                guard.insert(id);
            } else {
                guard.remove(&id);
            }
        }
    }

    pub fn phone_screen_on(&self, id: u64) -> bool {
        self.phone_screens
            .read()
            .map(|guard| guard.contains(&id))
            .unwrap_or(false)
    }

    pub fn session(&self, id: u64) -> Option<MirrorSession> {
        self.sessions
            .read()
            .ok()
            .and_then(|guard| guard.get(&id).map(|handle| handle.info.clone()))
    }

    pub fn session_kind(&self, id: u64) -> Option<MirrorKind> {
        self.sessions
            .read()
            .ok()
            .and_then(|guard| guard.get(&id).map(|handle| handle.info.kind))
    }

    pub fn list_sessions(&self) -> Vec<MirrorSession> {
        self.sessions
            .read()
            .map(|guard| guard.values().map(|handle| handle.info.clone()).collect())
            .unwrap_or_default()
    }

    pub fn set_session(
        &self,
        info: MirrorSession,
        stop: tokio::sync::oneshot::Sender<()>,
        control: ControlChannel,
        video_tap: tokio::sync::watch::Sender<Option<VideoTap>>,
    ) {
        if let Ok(mut guard) = self.sessions.write() {
            guard.insert(
                info.id,
                SessionHandle {
                    info,
                    stop,
                    control,
                    video_tap,
                },
            );
        }
    }

    /// Start or stop copying a session's video; false when the session is gone.
    pub fn set_video_tap(&self, id: u64, tap: Option<VideoTap>) -> bool {
        self.sessions
            .read()
            .ok()
            .and_then(|guard| {
                guard
                    .get(&id)
                    .map(|handle| handle.video_tap.send_replace(tap))
            })
            .is_some()
    }

    pub fn recordings(&self) -> &Recordings {
        &self.recordings
    }

    pub fn shells(&self) -> &ShellSessions {
        &self.shells
    }

    /// Phones whose mirror windows take this computer's controllers.
    pub fn controller_passthrough(&self) -> &Passthrough {
        &self.controller_passthrough
    }

    pub fn games(&self) -> &GameSessions {
        &self.games
    }

    /// Record a Game Mode session's applied toggles, so a window listing sessions sees them.
    pub fn set_session_game(&self, id: u64, game: GameOptions) {
        if let Ok(mut guard) = self.sessions.write() {
            if let Some(handle) = guard.get_mut(&id) {
                handle.info.game = Some(game);
            }
        }
    }

    pub fn session_control(&self, id: u64) -> Option<ControlChannel> {
        self.sessions
            .read()
            .ok()
            .and_then(|guard| guard.get(&id).map(|handle| handle.control.clone()))
    }

    pub fn remove_session(&self, id: u64) {
        if let Ok(mut guard) = self.sessions.write() {
            guard.remove(&id);
        }
        if let Ok(mut guard) = self.pending_sessions.write() {
            guard.remove(&id);
        }
        if let Ok(mut guard) = self.aspects.write() {
            guard.remove(&id);
        }
        if let Ok(mut guard) = self.streaming.write() {
            guard.remove(&id);
        }
        if let Ok(mut guard) = self.phone_screens.write() {
            guard.remove(&id);
        }
    }

    pub fn take_session(&self, id: u64) -> Option<SessionHandle> {
        self.sessions
            .write()
            .ok()
            .and_then(|mut guard| guard.remove(&id))
    }

    pub fn drain_sessions(&self) -> Vec<SessionHandle> {
        self.sessions
            .write()
            .map(|mut guard| guard.drain().map(|(_, handle)| handle).collect())
            .unwrap_or_default()
    }

    pub fn launcher_settings(&self) -> LauncherSettings {
        self.launcher_settings
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    pub fn set_launcher_settings(&self, settings: LauncherSettings) {
        if let Ok(mut guard) = self.launcher_settings.write() {
            *guard = settings;
        }
    }

    /// Whether the OS accepted the launcher hotkey this run.
    pub fn launcher_registered(&self) -> bool {
        self.launcher_registered.load(Ordering::SeqCst)
    }

    pub fn set_launcher_registered(&self, registered: bool) {
        self.launcher_registered.store(registered, Ordering::SeqCst);
    }

    /// True only the first time per serial this run, so the launcher re-reads a phone's apps once.
    pub fn claim_launcher_refresh(&self, serial: &str) -> bool {
        self.launcher_refreshed
            .write()
            .map(|mut guard| guard.insert(serial.to_string()))
            .unwrap_or(false)
    }

    pub fn launcher_file(&self) -> PathBuf {
        self.app_data_dir.join("launcher.json")
    }

    pub fn selected_file(&self) -> PathBuf {
        self.app_data_dir.join("selected-device.json")
    }

    /// The device the user last selected (mirrored to the tray), if any.
    pub fn selected_serial(&self) -> Option<String> {
        self.selected.read().ok().and_then(|guard| guard.clone())
    }

    pub fn set_selected_serial(&self, serial: Option<String>) -> crate::error::Result<()> {
        {
            let mut guard = self
                .selected
                .write()
                .map_err(|_| crate::error::AppError::Other("state poisoned".into()))?;
            *guard = serial.clone();
        }
        util::write_json(&self.selected_file(), &serial)
    }

    pub fn overrides(&self) -> HashMap<String, String> {
        self.tool_overrides
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    pub fn set_override(&self, tool: ToolKind, path: Option<String>) -> crate::error::Result<()> {
        {
            let mut guard = self
                .tool_overrides
                .write()
                .map_err(|_| crate::error::AppError::Other("state poisoned".into()))?;
            match path {
                Some(value) => guard.insert(tool.name().to_string(), value),
                None => guard.remove(tool.name()),
            };
        }
        util::write_json(&self.overrides_file(), &self.overrides())
    }

    /// Abort a running device tracker before replacing it.
    pub fn stop_tracker(&self) {
        if let Ok(mut guard) = self.tracker.write() {
            if let Some(handle) = guard.take() {
                handle.abort();
            }
        }
    }

    pub fn set_tracker(&self, handle: tauri::async_runtime::JoinHandle<()>) {
        if let Ok(mut guard) = self.tracker.write() {
            *guard = Some(handle);
        }
    }

    /// Track a device's logcat streamer, aborting any previous one. A streamer opened before the
    /// latest stop (`epoch` is stale) is aborted instead.
    pub fn set_logcat(
        &self,
        serial: &str,
        epoch: u64,
        handle: tauri::async_runtime::JoinHandle<()>,
    ) {
        let Ok(mut guard) = self.logcats.write() else {
            handle.abort();
            return;
        };
        if self.logcat_epoch.load(Ordering::SeqCst) != epoch {
            handle.abort();
            return;
        }
        if let Some(previous) = guard.insert(serial.to_string(), handle) {
            previous.abort();
        }
    }

    /// Stop a device's logcat streamer and return the epoch a new stream must start under.
    pub fn stop_logcat(&self, serial: &str) -> u64 {
        // Bumped while holding the lock so `set_logcat` sees either the old stream or the new epoch.
        let guard = self.logcats.write();
        let epoch = self.logcat_epoch.fetch_add(1, Ordering::SeqCst) + 1;
        if let Ok(mut guard) = guard {
            if let Some(handle) = guard.remove(serial) {
                handle.abort();
            }
        }
        epoch
    }

    /// Claim the single wireless-pairing slot. Returns a guard that releases it
    /// on drop, or an error when a session is already in progress.
    pub fn begin_pairing(&self) -> crate::error::Result<PairingGuard<'_>> {
        self.pairing
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .map(|_| PairingGuard(&self.pairing))
            .map_err(|_| {
                crate::error::AppError::Other("A pairing session is already in progress".into())
            })
    }

    /// Register a cancel channel for a new QR pairing session, cancelling the
    /// previous session (if any) so the new one can take over the slot.
    pub fn arm_pairing_cancel(&self) -> tokio::sync::oneshot::Receiver<()> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        if let Ok(mut guard) = self.pairing_cancel.write() {
            if let Some(previous) = guard.replace(tx) {
                let _ = previous.send(());
            }
        }
        rx
    }

    pub fn is_pairing(&self) -> bool {
        self.pairing.load(Ordering::SeqCst)
    }

    /// Saved wireless phones to bring back when they reappear on the network.
    pub fn reconnect_targets(&self) -> Vec<ReconnectTarget> {
        self.reconnect_targets
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    pub fn set_reconnect_targets(&self, targets: Vec<ReconnectTarget>) {
        if let Ok(mut guard) = self.reconnect_targets.write() {
            *guard = targets;
        }
    }

    pub fn cancel_pairing(&self) {
        if let Ok(mut guard) = self.pairing_cancel.write() {
            if let Some(tx) = guard.take() {
                let _ = tx.send(());
            }
        }
    }
}

/// RAII release for the slot claimed by [`AppState::begin_pairing`].
pub struct PairingGuard<'a>(&'a AtomicBool);

impl Drop for PairingGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

fn load_overrides(app_data_dir: &Path) -> crate::error::Result<HashMap<String, String>> {
    let path = app_data_dir.join("tool-paths.json");
    Ok(util::read_json::<HashMap<String, String>>(&path)?.unwrap_or_default())
}

fn load_selected(app_data_dir: &Path) -> Option<String> {
    let path = app_data_dir.join("selected-device.json");
    util::read_json::<Option<String>>(&path)
        .ok()
        .flatten()
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claim_launcher_refresh_is_true_once_per_serial() {
        let state = AppState::new(std::env::temp_dir());
        assert!(state.claim_launcher_refresh("a"));
        assert!(!state.claim_launcher_refresh("a"));
        assert!(state.claim_launcher_refresh("b"));
    }

    #[test]
    fn a_device_holds_one_link_and_a_stale_finish_keeps_its_replacement() {
        let links = DeviceLinks::default();
        let (first, first_rx) = tokio::sync::oneshot::channel();
        let id = links.insert("phone", first).unwrap();
        let (duplicate, _) = tokio::sync::oneshot::channel();
        assert!(links.insert("phone", duplicate).is_none());

        links.stop("phone");
        assert!(first_rx.blocking_recv().is_ok());
        let (second, _) = tokio::sync::oneshot::channel();
        let replacement = links.insert("phone", second).unwrap();

        links.finished("phone", id);
        assert!(links.contains("phone"));
        links.finished("phone", replacement);
        assert!(!links.contains("phone"));
    }
}
