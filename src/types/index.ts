/** TS mirrors of the Rust models in `src-tauri/src/models/`; keep in sync with the snake_case serde structs. */

export type ToolSource = "override" | "path" | "known" | "not_found";

export type ToolKind = "adb" | "scrcpy";

export interface ToolInfo {
  found: boolean;
  path: string | null;
  version: string | null;
  source: ToolSource;
  /** The copy the app downloaded itself, if any. */
  managed_path: string | null;
}

export interface ToolStatus {
  adb: ToolInfo;
  scrcpy: ToolInfo;
  adb_update: UpdateInfo;
  scrcpy_update: UpdateInfo;
}

/** Result of comparing an installed tool against the latest upstream release. */
export interface UpdateInfo {
  latest_version: string | null;
  outdated: boolean;
  error: string | null;
}

export interface InstallProgress {
  tool: ToolKind;
  line: string;
}

export interface InstallDone {
  tool: ToolKind;
  ok: boolean;
  message: string;
}

export type DeviceState = "device" | "unauthorized" | "offline" | "connecting" | "unknown";
export type DeviceTransport = "usb" | "wifi";

export interface Device {
  serial: string;
  display_name: string;
  model: string;
  android_version: string | null;
  sdk: string | null;
  transport: DeviceTransport;
  state: DeviceState;
  connected: boolean;
  battery: number | null;
  charging: boolean | null;
  address: string | null;
  /** Stable wireless debugging name announced over mDNS; survives port changes. */
  mdns_name: string | null;
}

export interface QuickState {
  wifi: boolean;
  bluetooth: boolean;
  dark_mode: boolean;
  airplane_mode: boolean;
  mobile_data: boolean;
  location: boolean;
  dnd: boolean;
  auto_rotate: boolean;
  brightness: number;
  brightness_max: number;
  volume: number;
}

export interface DeviceInfo {
  model: string;
  android_version: string;
  sdk: string;
  battery: number | null;
  charging: boolean;
  quick: QuickState;
}

export type LabelSource = "scrcpy" | "cache" | "derived";

export interface AppInfo {
  package: string;
  label: string;
  is_system: boolean;
  version_name: string | null;
  label_source: LabelSource;
  icon_path: string | null;
}

export interface AppListResult {
  apps: AppInfo[];
  source: "scrcpy" | "cache" | "pm";
  stale: boolean;
}

export type MirrorKind = "mirror" | "camera" | "app" | "screen-app" | "desktop";

/** A pointer action forwarded to a mirrored device ("hover": desktop mode only). */
export type TouchAction = "down" | "move" | "up" | "hover";

/** A key press or release forwarded to a mirrored device. */
export type KeyAction = "down" | "up";

/** A one-shot device control from a mirror window's menu (camera ones need scrcpy 4.0+). */
export type MirrorAction =
  | "back"
  | "notifications"
  | "quick-settings"
  | "collapse-panels"
  | "rotate"
  | "torch-on"
  | "torch-off"
  | "zoom-in"
  | "zoom-out";

/** Where a phone's sound plays; `both` needs Android 13+. */
export type SoundRoute = "phone" | "computer" | "both";

export type GameOrientation = "auto" | "portrait" | "landscape";

/** Game Mode's toggles, mirroring the Rust `GameOptions`. */
export interface GameOptions {
  orientation: GameOrientation;
  doNotDisturb: boolean;
  screenOff: boolean;
  cleanCapture: boolean;
  alwaysOnTop: boolean;
  stats: boolean;
  soundOnComputer: boolean;
  soundOnPhone: boolean;
  lowLatencyAudio: boolean;
  audioDevice: string | null;
  controllers: boolean;
}

export interface Controller {
  id: number;
  name: string;
}

export interface MirrorOptions {
  resolution: number | null;
  fps: number | null;
  bitrate: number | null;
  audio: boolean;
  borderless: boolean;
  stay_awake: boolean;
  always_on_top: boolean;
  aspect_lock: boolean;
  background: string | null;
  fit: string | null;
  camera_facing: string | null;
  camera_torch: boolean;
  camera_zoom: number | null;
  /** Present only for a Game Mode session. */
  game?: GameOptions | null;
}

export interface MirrorProcess {
  pid: number;
  serial: string;
  kind: MirrorKind;
  package: string | null;
  label: string | null;
  started: number;
}

/** A mirror rendered inside a Tauri window the app owns (no external scrcpy window). */
export interface MirrorSession {
  id: number;
  serial: string;
  kind: MirrorKind;
  package: string | null;
  label: string | null;
  started: number;
  /** Desktop mode: whether the phone's own screen is on (the title-bar toggle). */
  phoneScreen: boolean;
  /** The virtual display follows the window's size instead of locking its aspect ratio. */
  flexDisplay: boolean;
  /** A camera session that takes torch and zoom controls. */
  cameraControls: boolean;
  /** Camera: whether the torch started on. */
  torch: boolean;
  /** A Game Mode session's applied toggles. */
  game: GameOptions | null;
}

export type QuickToggleKey =
  "wifi" | "bluetooth" | "darkmode" | "airplane" | "data" | "location" | "dnd" | "rotate";

export type DeveloperToggleKey =
  "show_taps" | "pointer_location" | "layout_bounds" | "gpu_overdraw";

export interface DeveloperState {
  show_taps: boolean;
  pointer_location: boolean;
  layout_bounds: boolean;
  gpu_overdraw: boolean;
  /** Shared window/transition/animator scale; null when they differ. */
  animation_scale: number | null;
}

export type RebootMode = "normal" | "bootloader" | "recovery";

export interface FileEntry {
  name: string;
  path: string;
  is_directory: boolean;
  size: number;
  formatted_size: string;
  date: string;
  permissions: string;
}

/** What happened to a file dropped on a window: APKs install, anything else is copied. */
export type SendOutcome = "installed" | "copied";

/** Default folders on the computer for screenshots and recordings. */
/** Where a screenshot or recording ended up: a computer path, or a device path when `onPhone`. */
export interface SavedCapture {
  location: string;
  onPhone: boolean;
}

export interface RecordingOutcome extends SavedCapture {
  /** Why the recording has no sound or ended early, when it did. */
  notice: string | null;
}

/** What a phone's foreground media session is playing. */
export interface NowPlaying {
  package: string;
  app: string;
  title: string;
  artist: string | null;
  playing: boolean;
  canPrevious: boolean;
  canNext: boolean;
  /** The app's own message when playback failed. */
  error: string | null;
}

export type MediaKey = "playPause" | "next" | "previous";

/** The app launcher's saved settings. */
export interface LauncherSettings {
  enabled: boolean;
  /** A hotkey string such as `CommandOrControl+Shift+Space`. */
  shortcut: string;
}

export interface LauncherStatus extends LauncherSettings {
  /** False when the hotkey is enabled but another app holds it. */
  registered: boolean;
}

/** The local automation API that AI agents (over MCP), the CLI and scripts call. */
export interface AutomationApiStatus {
  enabled: boolean;
  port: number | null;
  /** The command to register with an MCP client such as Claude Code. */
  mcpCommand: string;
}

export type ScriptPermission = "input" | "observe" | "apps";

export interface ScriptParam {
  key: string;
  label: string;
  type: "number" | "text" | "boolean" | "point" | "textList";
  default: unknown;
  min: number | null;
  max: number | null;
}

export interface ScriptSummary {
  name: string;
  title: string;
  description: string;
  version: string;
  permissions: ScriptPermission[];
  params: ScriptParam[];
  builtin: boolean;
  approved: boolean;
  resumable: boolean;
  /** Set when the package could not be loaded. */
  error: string | null;
}

export type RunStatus = "running" | "stopping" | "finished" | "stopped" | "failed";

export interface RunInfo {
  id: string;
  script: string;
  title: string;
  serial: string;
  status: RunStatus;
  /** Unix milliseconds. */
  startedAt: number;
  endedAt: number | null;
  /** Input operations the script has made. */
  actions: number;
  error: string | null;
}

export interface RunLogLine {
  /** The run's id. */
  id: string;
  /** Unix milliseconds. */
  at: number;
  text: string;
}

export interface StartRun {
  script: string;
  serial: string;
  params: Record<string, unknown>;
}

/** The phone the launcher popup acts on. */
export type LauncherTarget =
  | { kind: "ready"; serial: string; name: string }
  | { kind: "offline"; name: string }
  | { kind: "pickInTray" }
  | { kind: "noPhone" };

export interface CaptureDirs {
  pictures: string;
  videos: string;
}

/** What a shell session streams: terminal output, then `exit` once (`code` null when killed). */
export type ShellEvent = { kind: "output"; text: string } | { kind: "exit"; code: number | null };

export type LogStream = "stdout" | "stderr";

/** One line streamed from `adb logcat` into the in-app viewer. */
export interface LogLine {
  stream: LogStream;
  text: string;
}

/** What the device streams: one app's lines and/or a minimum severity (`VDIWEF`). */
export interface LogcatFilter {
  package: string | null;
  minLevel: string | null;
}

/** `forward`: the computer's port reaches the phone. `reverse`: the phone's port reaches the computer. */
export type PortDirection = "forward" | "reverse";

/** One adb port rule; each side is a socket spec such as `tcp:3000`. */
export interface PortRule {
  direction: PortDirection;
  host: string;
  device: string;
}

export type CrashKind = "crash" | "nativeCrash" | "anr";

/** One crash or ANR the phone recorded in its dropbox. */
export interface CrashReport {
  kind: CrashKind;
  /** The dropbox tag, e.g. `data_app_crash`. */
  source: string;
  /** Device local time, `YYYY-MM-DD HH:MM:SS`. */
  time: string;
  /** Package name, or the process name for entries without one. */
  app: string;
  summary: string;
  /** Headers, then the stack trace. */
  details: string;
  truncated: boolean;
}

/** The app in front on the phone. */
export interface ForegroundApp {
  package: string;
  label: string;
}

/** One second of a phone's vitals; `null` when the phone does not expose a value. */
export interface PerfSample {
  /** Busy share of all cores, 0-100. */
  cpu: number | null;
  cores: (number | null)[];
  memUsedKb: number | null;
  memTotalKb: number | null;
  /** Frames the foreground app drew per second. */
  fps: number | null;
  /** Share of recent frames that missed their deadline, 0-100. */
  jank: number | null;
  refreshHz: number | null;
  foreground: ForegroundApp | null;
  batteryLevel: number | null;
  batteryTempC: number | null;
  batteryMa: number | null;
  batteryWatts: number | null;
  charging: boolean | null;
  netRxBps: number | null;
  netTxBps: number | null;
}

/** One row of the phone's process table. */
export interface ProcessInfo {
  pid: number;
  user: string;
  /** Share of one core, so it can exceed 100 on a multi-core phone. */
  cpu: number;
  mem: number;
  resKb: number;
  state: string;
  name: string;
  /** The app package the process belongs to, when it is an app. */
  package: string | null;
  label: string | null;
}

export interface Avd {
  name: string;
  running: boolean;
}

/** A service instance discovered by `adb mdns services`. */
export interface MdnsDevice {
  name: string;
  service_type: string;
  host: string;
  port: number;
  address: string;
}

/** A saved phone the backend reconnects when it reappears on the network. */
export interface ReconnectTarget {
  serial: string;
  name: string | null;
  address: string | null;
}

export interface ReconnectEvent {
  serial: string;
  address: string | null;
}

export interface QrPayload {
  payload: string;
  password: string;
  created: number;
}

/** Serialised form of the Rust `AppError`. */
export interface SerializedAppError {
  code: string;
  message: string;
}
