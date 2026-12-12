import { Channel, invoke } from "@tauri-apps/api/core";

import type {
  AppInfo,
  AppListResult,
  AutomationApiStatus,
  RunInfo,
  RunLogLine,
  ScriptSummary,
  StartRun,
  Avd,
  CaptureDirs,
  CrashReport,
  Controller,
  RecordingOutcome,
  SavedCapture,
  Device,
  DeveloperState,
  DeveloperToggleKey,
  DeviceInfo,
  FileEntry,
  GameOptions,
  KeyAction,
  LauncherSettings,
  LauncherStatus,
  LauncherTarget,
  LogLine,
  LogcatFilter,
  MediaKey,
  PerfSample,
  PortDirection,
  PortRule,
  ProcessInfo,
  MirrorAction,
  MdnsDevice,
  ReconnectTarget,
  MirrorKind,
  MirrorOptions,
  MirrorProcess,
  MirrorSession,
  QrPayload,
  QuickToggleKey,
  RebootMode,
  SendOutcome,
  SoundRoute,
  SerializedAppError,
  ShellEvent,
  ToolKind,
  ToolStatus,
  TouchAction,
} from "@/types";

/** The only place that talks to the Rust backend; features import `ipc` and never call `invoke`. */
export const ipc = {
  tools: {
    status: () => invoke<ToolStatus>("get_tools_status"),
    setPath: (tool: ToolKind, path: string | null) =>
      invoke<ToolStatus>("set_tool_path", { tool, path }),
    install: (tool: ToolKind) => invoke<ToolStatus>("install_tool", { tool }),
    checkUpdates: () => invoke<ToolStatus>("check_for_updates"),
  },

  devices: {
    list: () => invoke<Device[]>("list_devices"),
    info: (serial: string) => invoke<DeviceInfo>("get_device_info", { serial }),
    setSelected: (serial: string | null) => invoke<void>("set_selected_device", { serial }),
    selected: () => invoke<string | null>("get_selected_device"),
  },

  apps: {
    list: (serial: string, includeSystem = false, refresh = false) =>
      invoke<AppListResult>("list_apps", { serial, includeSystem, refresh }),
    launch: (serial: string, pkg: string) => invoke<void>("launch_app", { serial, package: pkg }),
    uninstall: (serial: string, pkg: string) =>
      invoke<void>("uninstall_app", { serial, package: pkg }),
    clearData: (serial: string, pkg: string) =>
      invoke<void>("clear_app_data", { serial, package: pkg }),
    installApk: (serial: string, path: string) => invoke<void>("install_apk", { serial, path }),
    /** Save an app into `dir` as `.apk`, or `.apks` when split; resolves to the saved file. */
    exportApk: (serial: string, pkg: string, dir: string) =>
      invoke<string>("export_apk", { serial, package: pkg, dir }),
    /** Stop every process of an app. */
    forceStop: (serial: string, pkg: string) =>
      invoke<void>("force_stop_app", { serial, package: pkg }),
  },

  mirror: {
    start: (serial: string, options: MirrorOptions) =>
      invoke<MirrorProcess>("start_mirror", { serial, options }),
    startCamera: (serial: string, options: MirrorOptions) =>
      invoke<MirrorProcess>("start_camera", { serial, options }),
    startAppWindow: (serial: string, pkg: string, label: string) =>
      invoke<MirrorProcess>("start_app_window", { serial, package: pkg, label }),
    startAppOnScreen: (serial: string, pkg: string, label: string) =>
      invoke<MirrorProcess>("start_app_on_screen", { serial, package: pkg, label }),
    /** Android desktop mode in an external window (no in-app rendering). */
    startDesktop: (serial: string) => invoke<MirrorProcess>("start_desktop", { serial }),
    stop: (pid: number) => invoke<void>("stop_mirror", { pid }),
    stopAll: () => invoke<void>("stop_all_mirrors"),
    list: () => invoke<MirrorProcess[]>("list_mirrors"),

    /** Open a mirror inside a Tauri window the app owns; returns the session id. */
    openWindow: (args: {
      serial: string;
      kind: MirrorKind;
      package: string | null;
      label: string;
      options: MirrorOptions;
    }) => invoke<number>("open_mirror_window", args),
    /** Stream a session's video into the calling window over an IPC channel. */
    startStream: (id: number, channel: Channel<ArrayBuffer>) =>
      invoke<MirrorSession>("start_mirror_stream", { id, channel }),
    /** Fit the session's window to the video's aspect ratio once its first frame arrives. */
    fitWindow: (id: number, width: number, height: number) =>
      invoke<void>("fit_mirror_window", { id, width, height }),
    stopSession: (id: number) => invoke<void>("stop_mirror_session", { id }),
    /** Forward a pointer action; coordinates are in the video's pixel space. */
    touch: (
      id: number,
      action: TouchAction,
      x: number,
      y: number,
      width: number,
      height: number,
      /** Desktop mode: the Android `BUTTON_*` that changed, and the ones held. */
      mouse?: { button: number; buttons: number },
    ) =>
      invoke<void>("mirror_touch", {
        id,
        action,
        x,
        y,
        width,
        height,
        button: mouse?.button ?? null,
        buttons: mouse?.buttons ?? null,
      }),
    /** Scroll at a point; amounts are in wheel notches (positive = up / left). */
    scroll: (
      id: number,
      x: number,
      y: number,
      width: number,
      height: number,
      hscroll: number,
      vscroll: number,
    ) => invoke<void>("mirror_scroll", { id, x, y, width, height, hscroll, vscroll }),
    /** Press or release an Android `KEYCODE_*` with a `META_*` mask. */
    key: (id: number, action: KeyAction, keycode: number, repeat: number, metaState: number) =>
      invoke<void>("mirror_key", { id, action, keycode, repeat, metaState }),
    /** Ask the device for a fresh key frame so a decoder that dropped frames can resync. */
    resetVideo: (id: number) => invoke<void>("mirror_reset_video", { id }),
    /** Desktop mode: turn the phone's own screen on (to use it too) or off. */
    phoneScreen: (id: number, on: boolean) => invoke<void>("mirror_phone_screen", { id, on }),
    /** Type text (at most 300 UTF-8 bytes per call). */
    text: (id: number, text: string) => invoke<void>("mirror_text", { id, text }),
    /** Run a one-shot control (Back, panels, rotate, camera torch/zoom). */
    action: (id: number, action: MirrorAction) => invoke<void>("mirror_action", { id, action }),
    listSessions: () => invoke<MirrorSession[]>("list_mirror_sessions"),
    /** Reopen a session as an external window when in-app rendering is unavailable. */
    fallback: (id: number) => invoke<void>("mirror_session_fallback", { id }),
  },

  game: {
    update: (id: number, options: GameOptions) => invoke<void>("update_game_mode", { id, options }),
    audioOutputs: () => invoke<string[]>("list_audio_outputs"),
    controllers: () => invoke<Controller[]>("list_controllers"),
    /** Phones whose regular mirror windows take this computer's controllers. */
    passthrough: () => invoke<string[]>("list_controller_passthrough"),
    setPassthrough: (serial: string, on: boolean) =>
      invoke<void>("set_controller_passthrough", { serial, on }),
  },

  controls: {
    setToggle: (serial: string, key: QuickToggleKey, on: boolean) =>
      invoke<void>("set_toggle", { serial, key, on }),
    setBrightness: (serial: string, percent: number) =>
      invoke<void>("set_brightness", { serial, percent }),
    setVolume: (serial: string, percent: number) => invoke<void>("set_volume", { serial, percent }),
    reboot: (serial: string, mode: RebootMode) => invoke<void>("reboot", { serial, mode }),
    developerState: (serial: string) => invoke<DeveloperState>("get_developer_state", { serial }),
    setDeveloperToggle: (serial: string, key: DeveloperToggleKey, on: boolean) =>
      invoke<void>("set_developer_toggle", { serial, key, on }),
    setAnimationScale: (serial: string, scale: number) =>
      invoke<void>("set_animation_scale", { serial, scale }),
  },

  wireless: {
    qrPayload: () => invoke<QrPayload>("get_qr_payload"),
    qrPair: (payload: string, timeout?: number) =>
      invoke<string>("pair_wireless_qr", { payload, timeout }),
    cancelQr: () => invoke<void>("cancel_wireless_qr"),
    pairCode: (addr: string, code: string) => invoke<string>("pair_wireless_code", { addr, code }),
    connect: (addr: string) => invoke<string>("connect_wireless", { addr }),
    disconnect: (addr: string) => invoke<void>("disconnect_wireless", { addr }),
    enableTcpip: (serial: string, port = 5555) =>
      invoke<string>("enable_wireless_tcpip", { serial, port }),
    mdnsServices: () => invoke<MdnsDevice[]>("list_mdns_services"),
    setReconnectTargets: (targets: ReconnectTarget[]) =>
      invoke<void>("set_reconnect_targets", { targets }),
    reconnect: (target: ReconnectTarget) => invoke<string>("reconnect_wireless", { target }),
  },

  files: {
    listDir: (serial: string, path: string) => invoke<FileEntry[]>("list_dir", { serial, path }),
    pull: (serial: string, remote: string, local: string) =>
      invoke<void>("pull", { serial, remote, local }),
    /** Copy a device file to the computer and open it in the default app for its type. */
    openOnComputer: (serial: string, remote: string) =>
      invoke<void>("open_on_computer", { serial, remote }),
    push: (serial: string, local: string, remote: string) =>
      invoke<void>("push", { serial, local, remote }),
    sendToPhone: (serial: string, path: string) =>
      invoke<SendOutcome>("send_to_phone", { serial, path }),
    mkdir: (serial: string, path: string) => invoke<void>("mkdir", { serial, path }),
    delete: (serial: string, path: string) => invoke<void>("delete", { serial, path }),
  },

  console: {
    /** Start an interactive shell streaming into the channel; resolves with its session id. */
    openShell: (serial: string, channel: Channel<ShellEvent>) =>
      invoke<number>("open_shell", { serial, channel }),
    /** Raw input: a command line ends with "
", Ctrl+C is "". */
    writeShell: (id: number, input: string) => invoke<void>("write_shell", { id, input }),
    closeShell: (id: number) => invoke<void>("close_shell", { id }),
    /** Stream `adb logcat` into the given channel until `closeLogcat`. */
    openLogcat: (serial: string, filter: LogcatFilter, channel: Channel<LogLine>) =>
      invoke<void>("open_logcat", { serial, filter, channel }),
    closeLogcat: (serial: string) => invoke<void>("close_logcat", { serial }),
    saveLog: (path: string, text: string) => invoke<void>("save_log", { path, text }),
  },

  layout: {
    /** The current screen's view hierarchy as uiautomator XML. */
    dump: (serial: string) => invoke<string>("dump_layout", { serial }),
    /** A PNG of the current screen. */
    screenshot: (serial: string) => invoke<ArrayBuffer>("capture_screen", { serial }),
    /** End the other tool holding the phone's UI automation connection. */
    release: (serial: string) => invoke<void>("release_automation", { serial }),
  },

  crashes: {
    list: (serial: string) => invoke<CrashReport[]>("list_crashes", { serial }),
    /** Resolves once the zip is written, after a few minutes. */
    saveBugReport: (serial: string, path: string) =>
      invoke<void>("save_bug_report", { serial, path }),
  },

  /** adb port rules; every change resolves with the device's updated list. */
  ports: {
    list: (serial: string) => invoke<PortRule[]>("list_port_rules", { serial }),
    add: (serial: string, direction: PortDirection, hostPort: number, devicePort: number) =>
      invoke<PortRule[]>("add_port_rule", { serial, direction, hostPort, devicePort }),
    remove: (serial: string, rule: PortRule) =>
      invoke<PortRule[]>("remove_port_rule", { serial, rule }),
    clear: (serial: string) => invoke<PortRule[]>("clear_port_rules", { serial }),
  },

  monitor: {
    /** Stream the phone's vitals once a second until `closePerformance`. */
    openPerformance: (serial: string, channel: Channel<PerfSample>) =>
      invoke<void>("open_performance", { serial, channel }),
    closePerformance: (serial: string) => invoke<void>("close_performance", { serial }),
    /** Stream the phone's process table every few seconds until `closeProcesses`. */
    openProcesses: (serial: string, channel: Channel<ProcessInfo[]>) =>
      invoke<void>("open_processes", { serial, channel }),
    closeProcesses: (serial: string) => invoke<void>("close_processes", { serial }),
  },

  clipboard: {
    /** Devices whose clipboard syncs with the computer's both ways. */
    syncing: () => invoke<string[]>("list_clipboard_sync"),
    setSync: (serial: string, on: boolean) => invoke<void>("set_clipboard_sync", { serial, on }),
  },

  audio: {
    /** Devices whose sound plays on the computer, keyed by serial; absent ones play on the phone. */
    routes: () => invoke<Partial<Record<string, SoundRoute>>>("list_phone_audio"),
    setRoute: (serial: string, route: SoundRoute) =>
      invoke<void>("set_phone_audio", { serial, route }),
  },

  media: {
    /** Report what `serial` plays through `now-playing:changed`; `null` stops watching. */
    watch: (serial: string | null) => invoke<void>("watch_now_playing", { serial }),
    sendKey: (serial: string, key: MediaKey) => invoke<void>("send_media_key", { serial, key }),
  },

  launcher: {
    status: () => invoke<LauncherStatus>("get_launcher_status"),
    /** Fails, keeping the previous hotkey, when the OS refuses the new one. */
    save: (settings: LauncherSettings) =>
      invoke<LauncherStatus>("set_launcher_settings", { settings }),
    target: () => invoke<LauncherTarget>("launcher_target"),
    apps: (serial: string) => invoke<AppInfo[]>("launcher_apps", { serial }),
    hide: () => invoke<void>("hide_launcher"),
  },

  automation: {
    apiStatus: () => invoke<AutomationApiStatus>("get_automation_api"),
    setApi: (enabled: boolean) => invoke<AutomationApiStatus>("set_automation_api", { enabled }),
    scripts: () => invoke<ScriptSummary[]>("list_scripts"),
    approve: (name: string) => invoke<void>("approve_script", { name }),
    start: (request: StartRun) => invoke<RunInfo>("start_script_run", { request }),
    stop: (id: string) => invoke<void>("stop_script_run", { id }),
    stopAll: () => invoke<void>("stop_all_script_runs"),
    runs: () => invoke<RunInfo[]>("list_script_runs"),
    logs: (id: string) => invoke<RunLogLine[]>("script_run_logs", { id }),
    openFolder: () => invoke<void>("open_scripts_folder"),
    /** The audit log is kept per script and phone. */
    revealAudit: ({ name, serial }: { name: string; serial: string }) =>
      invoke<void>("reveal_script_audit", { name, serial }),
  },

  capture: {
    defaultDirs: () => invoke<CaptureDirs>("capture_default_dirs"),
    /** Opens a capture folder, creating it first so a fresh install can open it too. */
    openFolder: (dir: string) => invoke<void>("capture_open_folder", { dir }),
    /** The PNG goes as the raw body; IPC headers are ASCII, so the folder is URI-encoded. */
    saveScreenshot: (
      serial: string,
      png: Uint8Array,
      target: "folder" | "phone",
      dir: string | null,
      stamp: string,
    ) =>
      invoke<SavedCapture>("save_screenshot", png, {
        headers: {
          "x-serial": serial,
          "x-target": target,
          "x-stamp": stamp,
          "x-dir": dir ? encodeURIComponent(dir) : "",
        },
      }),
    /** Resolves with when recording started, in Unix milliseconds. */
    startRecording: (id: number, target: "folder" | "phone", dir: string | null, stamp: string) =>
      invoke<number>("start_recording", { id, target, dir, stamp }),
    /** Resolves once the file is saved (and copied to the phone when that is the target). */
    stopRecording: (id: number) => invoke<RecordingOutcome>("stop_recording", { id }),
    recordingState: (id: number) => invoke<number | null>("recording_state", { id }),
  },

  avd: {
    list: () => invoke<Avd[]>("list_avds"),
    start: (name: string) => invoke<void>("start_avd", { name }),
  },
};

/** Normalise whatever `invoke` rejected with into a readable `{ code, message }`. */
export function toAppError(error: unknown): SerializedAppError {
  if (
    typeof error === "object" &&
    error !== null &&
    "code" in error &&
    "message" in error &&
    typeof (error as SerializedAppError).message === "string"
  ) {
    return error as SerializedAppError;
  }
  return {
    code: "unknown",
    message: typeof error === "string" ? error : "Unexpected error",
  };
}

export function errorMessage(error: unknown): string {
  return toAppError(error).message;
}
