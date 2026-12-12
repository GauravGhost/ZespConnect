# Zesp Connect Automation Plan (v2)

Goal: let people and AI agents automate an Android phone through Zesp Connect, for example quick taps in a game event, an auto clicker, or "swipe right only if we share interests". It has to be fast, cheap in tokens, light on resources, and stable over long unattended runs.

This version replaces the first draft. It is based on research into how existing tools do this and where they break (sources at the end).

---

## 1. What the research changed

| Finding                                                                                                                                                                                                                                                                        | Effect on the plan                                                                                                                                                                                                                                                                                                                                                       |
| ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `uiautomator dump` starts a new process, opens a new UiAutomation and waits for 1 s of zero UI events. It takes 2-2.5 s, sometimes 8 s, and fails with "could not get idle state" on screens that animate.                                                                     | It can't be the main way to read the screen. It stays only as a fallback.                                                                                                                                                                                                                                                                                                |
| A small dex helper run with `app_process` as the shell user can keep one UiAutomation connection open the whole time. A screen read then takes about 13 ms on an emulator and 80 ms on a budget phone. A screenshot takes about 9 ms instead of about 290 ms with `screencap`. | The main component is a **long-lived phone agent**, built and pushed the same way as `android/icon-helper`. No APK, no accessibility toggle, no root.                                                                                                                                                                                                                    |
| Only one UiAutomation connection can exist per device. Leftover holders block everyone else, including our own `uiautomator dump`.                                                                                                                                             | We need connection ownership, a "who holds it" report, safe recovery, and our layout inspector has to read through the agent while it runs.                                                                                                                                                                                                                              |
| `connect(0)` turns off TalkBack and other accessibility services.                                                                                                                                                                                                              | Always connect with `FLAG_DONT_SUPPRESS_ACCESSIBILITY_SERVICES`.                                                                                                                                                                                                                                                                                                         |
| The accessibility cache goes stale. `clearCache` has a different signature on API 31.                                                                                                                                                                                          | Phase 0 spike (Pixel 8, Android 17): the cache is invalidated correctly by accessibility events, and a warm read takes about 12 ms against 150-400 ms after a clear. So we **don't** clear before every read. We read through the cache, prefetch descendants depth-first on cold reads (API 33+), and clear only on recovery, with a reflection fallback per API level. |
| A compact text tree with `@eN` refs uses about 60 tokens per screen instead of about 25 KB of XML. A diff after each action uses about 20 tokens. One tool measured 27/27 tasks passing on 657K tokens, against 4.5M for a screenshot-heavy MCP server.                        | We use that format: refs, diffs after actions, off-screen trimming, the keyboard shown as a single line.                                                                                                                                                                                                                                                                 |
| Tool schemas cost tokens on every turn. 17 tools fit in about 1.8K tokens, while some servers ship 60-70 tools costing 28-37K.                                                                                                                                                 | We keep about 15 tools with short schemas.                                                                                                                                                                                                                                                                                                                               |
| Replaying recorded steps cost zero model tokens and passed 109/110 runs.                                                                                                                                                                                                       | **The agent does a task once, it gets saved as a script, and later runs are free.** This is the core of the plan.                                                                                                                                                                                                                                                        |
| Vision agents still lead on AndroidWorld, and text-only input loses a little to text plus screenshot. Some apps (WeChat, games, canvases) expose an empty tree.                                                                                                                | Components first, with OCR, template matching and on-demand screenshots as backup.                                                                                                                                                                                                                                                                                       |
| Recycled list rows keep the same node ID while their text changes.                                                                                                                                                                                                             | Refs are matched by role plus label or bounds, never by node ID alone.                                                                                                                                                                                                                                                                                                   |
| Fixed sleeps are the main source of flaky runs.                                                                                                                                                                                                                                | "Settled" is detected from events (accessibility events going quiet, optionally pixel change), never from fixed sleeps.                                                                                                                                                                                                                                                  |

---

## 2. Principles

1. **Components first, pixels second, LLM last.** Read the accessibility tree. When it's empty or insufficient, use local OCR or image matching. Send a screenshot to a model only when nothing else works.
2. **Explore once, then script.** The agent figures the task out, its successful actions become a script, and the script repeats the work for free.
3. **One operation set, many front ends.** MCP, the local API, the CLI and in-app scripts are thin adapters over the same Rust operations.
4. **Nothing runs when nothing is automating.** The phone agent, the API server and the script runtime start on demand and stop when idle. No adb process gets spawned on a timer (keeps to the low-resource rule).
5. **Every failure has a planned recovery.** Device drops, helper crashes, stale refs, pop-ups, locked screens and runaway scripts all have explicit handling, so a run degrades or pauses instead of glitching.
6. **Simple where possible.** One device backend, so no driver traits. JavaScript is the only script format.

---

## 3. Architecture

```
  AI agent (MCP)      CLI / Python / any language      In-app scripts & addons
        |                         |                              |
        |  stdio                  |  localhost WS/HTTP + token   |  direct
        v                         v                              v
  +---------------------------------------------------------------------+
  |                 Automation operations (Rust, one set)               |
  |  observe | act | find/wait | perceive | apps | ask | runs/scripts   |
  +---------------------------------------------------------------------+
        |                     |                         |
        v                     v                         v
  Phone agent link      Input link                Script runtime
  (tree, settle,        (control-only scrcpy      (QuickJS on its own
   screenshots)          server, video=false)      thread, sandboxed)
        |                        |
        v                     v
  zesp-agent.jar  <--adb forward-->  scrcpy-server
  (app_process, shell uid, holds UiAutomation)
```

### Responsibilities

| Component                                                           | Does                                                                                                                                                                                                                                                                                                                                                                                                                         | Does not                                                                                                 |
| ------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------- |
| **Phone agent** (`android/automation-agent`, Java, about 40 KB dex) | Holds UiAutomation. Serves the tree, window list, settle waits (it counts screen-change events) and fast cropped/downscaled screenshots over a `localabstract` socket. Sends heartbeats.                                                                                                                                                                                                                                     | Inject input (scrcpy already does that well, and it keeps the hidden-API surface small). Make decisions. |
| **Input link**                                                      | Taps, swipes, keys, text (pasted through the clipboard when not ASCII) through a `ControlChannel` to its own `video=false` control-only scrcpy server, started on the first action and stopped after 5 min idle. Without video, scrcpy injects raw screen coordinates, the same space as the accessibility bounds. A mirror's server expects scaled video coordinates and may target a virtual display, so it is not reused. | Anything about observation.                                                                              |
| **Device supervisor** (Rust, one per automated device)              | Starts and stops both links, health checks, restart with backoff, pauses runs when the device drops and resumes them when it returns.                                                                                                                                                                                                                                                                                        | Script logic.                                                                                            |
| **Observation core** (pure Rust, `services/automation/`)            | Turns raw nodes into the compact tree, assigns refs, computes diffs, resolves selectors, plans gestures, checks pop-up watchers.                                                                                                                                                                                                                                                                                             | IO. It's pure, so it's easy to test with fixtures.                                                       |
| **Script runtime**                                                  | Runs JS with an interrupt deadline, memory limit and permissions. Exposes operations as blocking calls.                                                                                                                                                                                                                                                                                                                      | Direct adb or filesystem access. Everything goes through the operations.                                 |
| **Front ends**                                                      | MCP (rmcp, stdio mode of the app binary), local WS/HTTP API, CLI, Automation page.                                                                                                                                                                                                                                                                                                                                           | Their own logic. They only adapt.                                                                        |

### Where it lives in the codebase

| Path                                   | Contents                                                                                                                                                                                                                  |
| -------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `android/automation-agent/`            | Phone agent source. Built by `scripts/build-automation-agent.sh` with d8, like `build-icon-helper.sh`, into `src-tauri/resources/automation-agent.jar`.                                                                   |
| `src-tauri/src/services/automation/`   | Pure logic: `tree.rs` (compact, refs, diff), `selector.rs`, `action.rs` (actions, gestures, typed errors), `watchers.rs`, `guard.rs` (risky-action detection, Phase 3), `protocol.rs` (agent wire format), `conflict.rs`. |
| `src-tauri/src/runtime/automation/`    | `supervisor.rs`, `agent_link.rs`, `input_link.rs`, `ops.rs` (the one operation set), `runs.rs` (run registry, kill switch), `script_host.rs`, `api_server.rs`, `mcp.rs`.                                                  |
| `src-tauri/src/commands/automation.rs` | Tauri commands for the UI.                                                                                                                                                                                                |
| `src/features/automation/`             | Automation page: scripts, run/stop, params form, live log, watchers, API/MCP settings.                                                                                                                                    |
| App data `scripts/`, `runs/`           | User scripts, and per-run logs and state.                                                                                                                                                                                 |

---

## 4. The phone agent in detail

**Launch** (same pattern as scrcpy and icon-helper):

```
adb push automation-agent.jar /data/local/tmp/zesp-agent-<hash>.jar   (only when missing)
adb reverse localabstract:zesp-agent-<id> tcp:<port>
adb shell CLASSPATH=... app_process / com.zesp.agent.Main zesp-agent-<id> <token> <protocolVersion>
```

- The jar's content hash (FNV-1a) is in the file name, so it gets pushed only when it changed and an old copy can never run. Older copies are deleted on push.
- The agent connects back through an adb reverse tunnel, like scrcpy, so the app can watch for an early exit while it waits. The tunnel rule is removed once connected.
- The agent's first frame is a Hello with the token, its protocol version and SDK, or the reason it could not connect UiAutomation (`busy`, `unsupported`, `failed`). A wrong token or version is refused.

**UiAutomation setup**

- `new UiAutomation(looper, new UiAutomationConnection())` through reflection (hidden API), then `connect(FLAG_DONT_SUPPRESS_ACCESSIBILITY_SERVICES)`.
- Service info flags: report view ids, include not-important views, retrieve interactive windows.
- Reads `getWindows()` (API 30+ also `getWindowsOnAllDisplays()`), so dialogs, the keyboard and system UI show up as separate windows.
- Reads through the accessibility cache, which events keep valid. Cold reads use `getRoot/getChild(FLAG_PREFETCH_DESCENDANTS_DEPTH_FIRST | FLAG_PREFETCH_UNINTERRUPTIBLE)` on API 33+. During the settle quiet window the agent pre-reads changed windows, so the read after an action is usually warm. `clearCache()` (per-API reflection fallback) is used only for recovery.
- Every hidden-API call sits behind one small `Compat` class with SDK gates, so a breaking Android release changes one file. This keeps Android 13+ as the target and older phones working (minimum API 24, below that the uiautomator fallback).

**Wire protocol**: length-prefixed binary frames `{type, seq, payload}`. Payloads are compact JSON for tree and events, raw bytes for images. Requests:

- `tree {budgetMs, maxNodes}`: node list with caps (2000 nodes, depth 80, time budget). Reports `truncated` and `hiddenWindow` when the system withholds a window.
- `mark` and `settle {since, firstMs, quietMs, capMs}`: the agent counts accessibility events that mean the screen changed. Before an action Zesp Connect takes a mark, then injects input, then asks the agent to settle since that mark; the agent waits on the phone and answers once. This replaced a pushed `watch` stream: it is one round trip, input on the other socket can't race the count, and it is still a read, so it is safe to retry.
- `screenshot {maxSide, format}`: `UiAutomation.takeScreenshot()`, scaled on the phone before sending. Region crops come with the vision tier.
- `pixels {points|region, maxSide}` (Phase 6): tiny reads for game cues, a few hundred bytes.
- Heartbeat from the agent every 2 s while connected; 6 s of silence means it is stuck. The cost is one frame, no adb spawn.

**Lifecycle**

- It starts when automation needs the device (a run starts, MCP or the API connects, or the layout inspector opens).
- It stops after an idle timeout (default 5 min with no clients), on device disconnect, or on app exit. Stopping is clean: `disconnect()`, then exit, so the UiAutomation registration is released.
- If it dies, binder death releases the registration and the supervisor restarts it on the next request, retrying in-flight requests once (every agent request is a read, so this is safe).

**Connection conflicts** (one UiAutomation per device)

- At start, if connect fails with "already registered", report who holds it (processes mentioning `uiautomator`, `appium` or our agent in `ps -A`; scrcpy is never listed).
- A leftover agent from an earlier run of Zesp Connect is ended automatically, since it is ours.
- Otherwise offer **Release** (kill only shell-uid holders, re-probe for up to 10 s), always with user consent, because the holder may be the user's own Appium or test run. The layout inspector shows this as a Release button.
- While our agent is running, the existing layout inspector (`services/layout.rs`) reads through it instead of `uiautomator dump`, which would otherwise fail.

**Fallback ladder** (automatic, reported in the UI as the current tier)

1. Phone agent (normal).
2. `uiautomator dump` plus `screencap` (slow but works when the agent can't connect, for example on unusual OEM builds).
3. Screenshot plus local OCR (apps with empty trees, such as games, WeChat and canvases).

---

## 5. Observation format (token-efficient)

### Compact tree

```
app com.example.dating (Discover)
@e1 text "Anna, 27"
@e2 text "Loves hiking, chess and late-night jazz"
@e3 list scrollable↓ "Interests"
  @e4 chip "Hiking"
  @e5 chip "Chess"
  @e6 chip "Jazz"
@e7 button "Pass"
@e8 button "Like"
keyboard hidden
```

Rules:

- Keep visible nodes that are clickable, editable, checkable, scrollable or have text or a description. Read both `text` and `contentDescription`, because Flutter puts labels in the description.
- **Hoist** child text onto anonymous clickable wrappers, so the tap target carries its label.
- **Collapse** single-child decorative containers.
- **Trim off-screen** content into `[N more below]` lines. That's up to 80% fewer tokens on long lists, and it prevents taps on things that aren't visible.
- **Keyboard** becomes a single line (`keyboard shown (en)`), so opening it doesn't look like a new screen.
- State is shown inline: `switch "Dark theme" on`, `field "Email" focused ""`, `checkbox "Agree" off`.
- Coordinates are omitted by default. Refs are what the agent uses. Bounds can be requested with `detail=bounds`.

### Diffs after actions

Every action returns the change it caused, after the screen settles:

```
ok tapped @e8 "Like"
- @e1 text "Anna, 27"
+ @e1 text "Maya, 25"
~ @e2 "Loves hiking..." -> "Photographer, coffee snob"
```

- `+` added, `-` removed, `~` changed.
- If more than 60% of refs changed (a new screen), a fresh full snapshot is sent instead.
- No redundant echoes. The diff is the confirmation.

### Ref stability

- Refs are assigned per snapshot. A ref keeps its meaning only if the role still matches and either the label is unchanged or the bounds moved less than about 8 dp.
- Every ref action re-resolves against a fresh tree. If the target is gone, it fails with the closest match instead of tapping a recycled row.

### Settling (replaces fixed sleeps)

Two phases after an action, run on the phone by the agent's `settle` request:

1. Wait up to 500 ms (3 s after an app launch) for a first change: an accessibility event, or a pixel change when the vision tier is active.
2. Then wait for 250 ms of quiet.

There's a hard cap (3 s), so an endlessly animating screen still returns (marked `unsettled`). `wait_for` uses the same request to re-read only when the screen changes, so it never polls.

---

## 6. Operations (the one API)

Kept small. MCP exposes about 15 tools covering these, with short schemas.

| Group       | Operations                                                                                                                                        |
| ----------- | ------------------------------------------------------------------------------------------------------------------------------------------------- |
| Observe     | `snapshot(detail?)`, `screenshot(region?, maxSide?)`, `current_app()`, `device_state()` (screen on, locked, orientation, size, battery)           |
| Act         | `tap(ref                                                                                                                                          | selector | point)`, `long_press`, `swipe(from,to,ms)`, `scroll(ref | dir, until?)`, `type(text, into?)`, `key(name)`, `back/home/recents`, `tap_burst(point,count,interval)`, `multi_touch(paths)` |
| Find & wait | `find(selector)`, `wait_for(selector                                                                                                              | text     | app                                                     | gone                                                                                                                          | pixel, timeout)`, `wait_settled()` |
| Perceive    | `ocr(region?)`, `find_image(template, region?, threshold?)`, `pixel(points)`, `region_changed(region)`, `extract(spec)` (selector to JSON fields) |
| Apps        | `launch(pkg)`, `stop(pkg)`, `list_apps()`, `open_url(url)`                                                                                        |
| Ask         | `ask(question, data, choices)`, `confirm(message)`, `notify(message)`                                                                             |
| Runs        | `script_save`, `script_run(name, params)`, `run_status(id)`, `run_logs(id, since)`, `run_stop(id)`, `session_to_script()`                         |

Selectors are plain objects, readable for both people and LLMs:

```js
{ text: "Like" }               { textMatches: /^Like|Interested$/i }
{ id: "bio" }                  { desc: "Close" }
{ role: "button", near: { text: "Pass" } }
{ within: { id: "interests" }, all: true }
```

Every act returns `{ok, diff}` or `{error, reason, closest}`. Errors are typed (`not_found`, `stale_ref`, `device_gone`, `locked`, `guarded`, `timeout`), so scripts and agents can react without guessing.

---

## 7. Agent workflow (MCP)

**Transport**: `zesp-connect --mcp` (stdio, using the `rmcp` crate) relays to the running app over the local API and starts the app in the tray if needed (`--background`, so a running app doesn't pop its window up). It finds the API through `automation-api.json` in the app's data folder, which exists only while the API is on. That means one download and one binary. Agents without MCP use the CLI or the HTTP API.

**Workflow the MCP prompt teaches the agent:**

1. `snapshot` and act with refs. Read the diffs, don't re-snapshot.
2. Use `screenshot(region)` only when the tree is empty or something visual matters.
3. When the task repeats (more than a few iterations), call `session_to_script()`. It turns the agent's successful actions (recorded as selectors, not coordinates) into a JS script. The agent edits in loops and conditions, then calls `script_save` and `script_run`.
4. For long tasks, `script_run`, then check `run_status` and `run_logs(since)` occasionally. The agent's context stays small for hours.

**Safety**: actions whose target label matches the risk list (Pay, Buy, Place order, Transfer, Delete account, Uninstall, Send to unknown, in several languages) pause and ask the user with a desktop prompt (Phase 3), the same for MCP, the CLI and the HTTP API. MCP elicitation comes with `ask`/`confirm` routing in Phase 5: newer MCP protocol versions replace server-to-client requests with input-required results, so it is built once there. Icon-only buttons can slip past a label check, so the package deny list (section 10) is the second layer.

**Resources, not prompt bloat**: the script API reference and selector docs are MCP resources the agent reads only when it writes a script.

---

## 8. Scripts

### Runtime

- **JavaScript on QuickJS (`rquickjs`).** LLMs write it fluently, it's about 1 MB, and it starts in milliseconds.
- **Each run gets its own OS thread** (QuickJS contexts are not `Send`). Host functions are blocking calls that send a request to the tokio side over a channel and wait. Scripts stay simple and linear, with no async/await to get wrong.
- **Interrupt handler** checks the stop flag and the deadline, so stop and kill switch take effect within milliseconds, even in `while(true){}`.
- **Memory limit** per runtime (default 64 MB) and a stack limit.
- **Host functions never panic.** The release profile uses `panic = "abort"`, so a panic would kill the whole app. Every host function returns `Result` and maps errors to JS exceptions. This needs a lint/test rule and a review checklist item.

### Package

```
scripts/dating-match/
  manifest.json      name, title, description, version, permissions, params schema, triggers, watchers
  main.js
  assets/            image templates for find_image
```

`params` renders automatically as a form on the Automation page.

### Watchers (key to long runs)

Declared in the manifest or added at runtime. They check pop-ups on every settled screen and handle them before the script continues:

```js
watch({ text: /Not now|Maybe later|Skip/i }, () => tap({ text: /Not now|Maybe later|Skip/i }));
watch({ app: "com.android.systemui", text: /isn't responding/ }, () => tap({ text: "Wait" }));
```

They run inside the settle step, so they cost nothing extra. They handle rating dialogs, "app not responding", permission prompts and ads, which are the most common reasons long runs derail.

### Persistent state

`store.get/set` saves to `runs/<script>/state.json` after each change. Scripts can resume after an app restart, a phone reboot or the kill switch ("continue from profile 37").

### Example: swipe by shared interests

```js
const mine = new Set(params.myInterests.map((s) => s.toLowerCase()));
for (let i = store.get("done", 0); i < params.maxProfiles; i++) {
  waitFor({ text: /Like|Pass/ });
  const p = extract({
    name: { id: "name" },
    bio: { id: "bio" },
    tags: { within: { id: "interests" }, all: true },
  });
  const shared = p.tags.filter((t) => mine.has(t.toLowerCase()));
  let like = shared.length >= params.minShared;
  if (!like && p.tags.length === 0 && p.bio)
    like =
      ask("Shares interests with: " + params.myInterests.join(", ") + "?", { bio: p.bio }, [
        "yes",
        "no",
      ]) === "yes";
  tap({ text: like ? "Like" : "Pass" });
  log(`${p.name}: ${like ? "like" : "pass"} [${shared}]`);
  store.set("done", i + 1);
  sleep(rand(700, 1500));
}
```

Most profiles get decided locally. Only free-text bios cost a small `ask` (about 80 tokens).

### Example: game quick tap

```js
// manifest: "vision": "fast"
const bar = [540, 1650],
  target = [540, 1900];
while (true) {
  waitFor({ pixel: bar, color: "#3CD070", tolerance: 30 }, { timeoutMs: 600000, pollMs: 16 });
  tap(target);
  sleep(800);
}
```

---

## 9. Vision tier (only while a script asks for it)

- **Pixel and region checks**: the agent's `pixels`/`screenshot` requests with on-phone cropping and downscaling. A small region read is a few hundred bytes and takes milliseconds, which may be enough for 30-60 Hz cue detection without any video decoder. **Measure on real phones first.**
- **If that measures too slow**, decode a low-res scrcpy video stream (`max_size=480`) in Rust with `openh264` (about 1 ms per frame at that size) behind a cargo feature. Start it only for scripts with `"vision": "fast"` and stop it with the run.
- **Template matching**: normalized cross-correlation on downscaled grayscale (small, self-written or `imageproc`), constrained to a region.
- **OCR** uses the OS engines, so nothing gets bundled: Windows.Media.Ocr through the `windows` crate, Vision on macOS, Tesseract if present on Linux. It's used for empty-tree apps and as a selector fallback (`{ ocrText: "Start" }`).

---

## 10. Reliability for long runs

| Failure                                  | Handling                                                                                                                                                                                                                                                                                                                                                                                              |
| ---------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Phone disconnects (cable, Wi-Fi)         | The supervisor hears it from the existing tracker event (no polling). The run goes to **Paused: device away** with a timer, then resumes when the device returns and both links come back. Fails after a configurable grace period (default 10 min).                                                                                                                                                  |
| Phone agent crashes or the socket drops  | Missed heartbeats or EOF trigger a restart with backoff (0.5 s, 1 s, 2 s ... 30 s). The in-flight operation is retried once if it was read-only, otherwise it reports `link_reset` to the script. After 5 failures in 2 min, drop to fallback tier 2 and notify.                                                                                                                                      |
| Hidden API broken on a new Android       | `Compat` layer plus automatic fallback to tier 2. Show "fast mode unavailable on this phone" instead of failing.                                                                                                                                                                                                                                                                                      |
| UiAutomation held by someone else        | Report the holder and offer Release with consent (section 4).                                                                                                                                                                                                                                                                                                                                         |
| Screen off or locked                     | The agent's `mark` (protocol v3) also reports screen on, keyguard showing and keyguard secure, so every action checks for free. A dark screen is woken with a keycode, a lock screen without a PIN is dismissed (`wm dismiss-keyguard`), and a secure lock is never bypassed: the action fails with `locked`. Optionally keep the screen awake during runs (`svc power stayon`), restored afterwards. |
| Stale ref or recycled row                | Role plus label/bounds matching and re-resolve, with `stale_ref` and the closest match on failure.                                                                                                                                                                                                                                                                                                    |
| Animations or slow screens               | Event-based settle with a hard cap. Optional "reduce animations during runs" sets the three animation scales to 0 and restores the user's values afterwards.                                                                                                                                                                                                                                          |
| Pop-ups, ads, ANR dialogs                | Watchers.                                                                                                                                                                                                                                                                                                                                                                                             |
| Stuck loop (same screen again and again) | Progress detector: if the structural hash of the screen repeats N times while the script keeps acting, raise `stuck`. The script can handle it (back, relaunch), otherwise the run pauses.                                                                                                                                                                                                            |
| Runaway script (CPU, memory)             | Interrupt deadline, memory limit, max actions per minute, max run time.                                                                                                                                                                                                                                                                                                                               |
| App update changes the UI                | Selectors over coordinates, OCR fallback, clear `not_found` errors with closest matches. `session_to_script` can regenerate the script from a fresh agent pass.                                                                                                                                                                                                                                       |
| Zesp Connect restarts                    | Run state and `store` live on disk. Runs marked `resumable` restart from their saved state (opt-in per script).                                                                                                                                                                                                                                                                                       |
| Logs growing over hours                  | Ring buffer in memory (last 2000 lines) plus a rotated file per run (5 x 1 MB). Screenshots in logs only on error.                                                                                                                                                                                                                                                                                    |
| Two runs on one phone                    | One active input owner per device. A second run queues, or fails clearly if started with `exclusive: false`.                                                                                                                                                                                                                                                                                          |
| Bad reaction on a missed hotkey          | The global kill switch also lives in the tray and the mirror window, and closing the Automation page doesn't stop it (stopping is explicit).                                                                                                                                                                                                                                                          |

**Resource budget while idle**: zero. No agent process, no socket, no API server, no timers. While running: one dex process on the phone (a few MB of RAM), one socket, and one script thread on the computer.

---

## 11. Safety and trust

- **Per-script permissions** (`input`, `observe`, `shell`, `files`, `network`, `ask`, `apps`), shown on first run. Undeclared calls throw.
- **Deny list**: banking, payment and wallet packages (user-editable) can't receive automated input. Risky-label guard with confirmation (section 7).
- **Visible state**: tray badge and mirror banner "Automation running: <script>". Optional touch indicators.
- **API**: off by default, `127.0.0.1` only, random port, bearer token, origin check (blocks a browser page from calling it).
- **Audit log**: every action with time, target, result and the diff. It can be exported, which helps debug agent-written scripts.
- **Terms of service notice** once: automating some games and dating apps can break their terms, and anti-cheat may detect injected input. The choice is the user's.
- **Licenses**: phonedriver, AndroidAgent, simee, a11y-bridge, uiautomator2 and droidrun are for ideas only. Check each license before reusing any code.

---

## 12. Testing strategy

- **Pure core** (`services/automation/`): unit tests on recorded tree fixtures from real phones (Settings, a list with recycled rows, Flutter app, WebView, keyboard open, dialogs). Covers compaction, refs, diffs, selectors, settle logic and watchers.
- **Agent protocol**: round-trip tests on frame encoding and decoding. Version mismatch tests.
- **Supervisor**: tested against an in-memory fake agent behind the `Launcher` trait (start on demand, idle stop, link drop with retry, silent agent, busy, give up after repeated failures, device gone). A fake agent in the shell `fake-adb` script would have to speak the binary protocol, so it is not used for this.
- **Device matrix**: at least Android 9, 11, 13, 14/15 and one current version, on an emulator plus your real phones, including one OEM skin (Samsung, Xiaomi or Honor).
- **Soak test**: an 8-hour loop script with chaos (unplug and replug, kill the agent, lock the screen, random pop-up app). Pass criteria: no crash, no stuck run without a reported reason, and memory flat on both sides.

---

## 13. Delivery phases

Each phase stops for review and commit (per the project's phased workflow).

| #   | Phase                                                                    | Delivers                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       | Exit check                                                                                                                           |
| --- | ------------------------------------------------------------------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------ |
| 0   | **Spike (throwaway)** - Pixel 8 done, older phone pending, spike deleted | Minimal phone agent: connect with the flag, dump the tree, take a screenshot, report timings. Run it on your phones.                                                                                                                                                                                                                                                                                                                                                                                                                                           | Connect works on Android 13+ and one older phone. Tree read under 150 ms, screenshot under 50 ms. Otherwise rethink before building. |
| 1   | **Phone agent + supervisor** - built                                     | Real agent (`Compat` layer, protocol, heartbeats, idle stop), hash-named push, supervisor with restart/backoff, conflict detection with Release, fallback to `uiautomator dump`/`screencap`. Layout inspector reads through it.                                                                                                                                                                                                                                                                                                                                | Fixture and fake-agent tests. Kill/unplug chaos recovers.                                                                            |
| 2   | **Observation core + input link** - built                                | Mark/settle on the agent, compact tree, refs, diffs, selectors, watchers, operations (`ops.rs`). Input through a control-only scrcpy server. Typed errors (`not_found`, `stale_ref`, `device_gone`, `timeout`, `invalid`, `failed`). `device_state`, `locked` and `guarded` move to Phase 3 with the guard.                                                                                                                                                                                                                                                    | Tree fixtures pass. Act-then-diff works on real apps.                                                                                |
| 3   | **Local API + MCP + CLI** - built                                        | HTTP with token (off by default, `POST /v1/call`), `--mcp` via rmcp with 18 tools (about 1.3K tokens), a guide resource and server instructions, risky-tap guard with a desktop prompt, `device_state` with `locked` handling, `scroll(until)`, `zesp-connect cli`. WebSocket and MCP elicitation moved to Phase 5.                                                                                                                                                                                                                                            | Claude Code completes a multi-step task using only refs and diffs. Schema under 2K tokens.                                           |
| 4   | **Script runtime + Automation page** - built                             | QuickJS thread per run, interrupts, memory limit, permissions, params form, live log, store, kill switch, audit log, run registry. Built-ins: auto clicker, repeat swipe. The kill switch is Cmd/Ctrl+Alt+Shift+K, registered only while a run is active, plus a tray item. Script ops on the HTTP API (`script_save`, `script_run`, `run_status`, `run_logs`, `run_stop`) move to Phase 5, the mirror-window banner and the device-away pause move to Phase 7, and permissions beyond `input`, `observe` and `apps` arrive with the functions that need them. | Runaway script stops instantly. App restart resumes a resumable run.                                                                 |
| 5   | **Agent to script**                                                      | `session_to_script`, `ask/confirm/notify` routing (agent, direct LLM with the user's key, user, rule-only).                                                                                                                                                                                                                                                                                                                                                                                                                                                    | An agent records a dating-style flow, saves it, and the script runs 50 iterations with only `ask` tokens.                            |
| 6   | **Vision tier**                                                          | Pixel/region reads, template matching, OS OCR, OCR selectors, `multi_touch` (needs per-finger pointer ids). Openh264 only if measurements require it.                                                                                                                                                                                                                                                                                                                                                                                                          | Game cue script reacts in under 100 ms end to end. Empty-tree app is usable.                                                         |
| 7   | **Triggers, recorder, sharing**                                          | Hotkey, app opened, notification, schedule and device connected triggers (event-driven). Macro recorder on the mirror window producing selector-based JS. Zip import/export.                                                                                                                                                                                                                                                                                                                                                                                   | 8-hour soak test passes.                                                                                                             |

---

## 14. Decisions to confirm

1. **Phone agent via `app_process` + UiAutomation** (recommended) instead of an accessibility-service APK. The APK survives without adb but needs install and a manual toggle, and OEMs kill it.
2. **Input stays on scrcpy** (recommended), not the phone agent. That means less hidden API surface and reuses a proven path.
3. **JavaScript (rquickjs)** as the only script language.
4. **MCP as a stdio mode of the main binary** (recommended) instead of a separate binary.
5. **Direct LLM for `ask`**: which provider to support first, with the API key stored in the OS keychain.
6. **openh264**: only added if phase 6 measurements show the agent's region reads are too slow.

---

## Sources

- phonedriver write-up (app_process UiAutomation, compact refs, diffs, settle, measured tokens): https://dev.to/hridya423/how-i-got-a-phone-screen-down-to-59-tokens-and-13ms-for-ai-agents-without-screenshots-or-an-5abh
- Callstack agent-device optimizations (snapshot format, off-screen trimming, 3.5x reading gain): https://www.callstack.com/blog/how-we-optimized-agent-device-for-mobile-app-automation
- AndroidAgent (app_process HTTP server, single-UiAutomation limit): https://github.com/AhaiMk01/AndroidAgent
- simee watch design (app_process UiAutomation server, debounced diffs, windows on all displays): https://github.com/kaeawc/simee/issues/2104
- a11y-bridge (latency numbers, node caps, Flutter labels in desc): https://github.com/ZH-TX3/a11y-bridge
- sair leaked UiAutomation recovery: https://github.com/compscidr/sair/pull/130
- WSA UiAutomation connect under su vs shell: https://github.com/LSPosed/WSA-Kernel-SU/issues/5
- Mobile MCP (accessibility-first MCP server): https://github.com/mobile-next/mobile-mcp
- DroidRun Portal (accessibility service approach): https://docs.droidrun.ai/v1/concepts/portal-app
- "Could not get idle state" reports: https://github.com/appium/appium/issues/9147
- DailyDroid, screentext vs screenshots: https://arxiv.org/abs/2604.17817
- MobileExplorer (vision agents lead AndroidWorld): https://arxiv.org/html/2605.26546
- UI representation efficiency: https://arxiv.org/pdf/2512.13438
- rquickjs interrupt handler and memory limit: https://docs.rs/crate/rquickjs-core/0.12.0/source/src/runtime/base.rs
- rmcp (Rust MCP SDK): https://docs.rs/crate/rmcp/0.15.0
- openh264 Rust crate benchmarks: https://docs.rs/crate/openh264/0.8.1
