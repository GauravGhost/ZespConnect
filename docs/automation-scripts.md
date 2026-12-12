# Automation scripts

Scripts are small JavaScript programs that drive a phone through the same operations the automation API offers. They run inside the app, on their own thread, with limits on memory, time and actions.

Open the Automation page to list, configure, start and stop them. "Open scripts folder" opens the folder your own packages go in; "Reload" rereads it.

## Package layout

A script is a folder named after the script, holding two files:

```
<app data>/scripts/<name>/
  manifest.json
  main.js
```

The folder is listed on the Automation page next to the built-in scripts (`auto-clicker`, `repeat-swipe`). A folder with a bad manifest, a missing `main.js` or an invalid name is still listed, with its error.

Names match `^[a-z0-9][a-z0-9-]{0,63}$`.

## manifest.json

Unknown fields are rejected.

| Field         | Required | Notes                                                                                                      |
| ------------- | -------- | ---------------------------------------------------------------------------------------------------------- |
| `name`        | yes      | The folder name.                                                                                           |
| `title`       | yes      | Shown in the list.                                                                                         |
| `description` | yes      | One line.                                                                                                  |
| `version`     | yes      | Free text.                                                                                                 |
| `permissions` | yes      | Any of `input`, `observe`, `apps`.                                                                         |
| `params`      | yes      | The settings form; may be empty.                                                                           |
| `resumable`   | no       | Default `false`. See "Store and resume".                                                                   |
| `limits`      | no       | `memoryMb` (default 64, 8-512), `maxRunMinutes` (default none), `actionsPerMinute` (default 1200, 1-6000). |
| `watchers`    | no       | Watchers installed for the length of a run. They tap the phone, so they need the `input` permission.       |

### Params

Each param is `{ "key", "label", "type", "default", "min", "max" }`. Keys are unique. The run's `params` global holds every key, with the default filled in.

| Type       | Value in `params` | Form input                              |
| ---------- | ----------------- | --------------------------------------- |
| `number`   | whole number      | Text; `min` and `max` are checked       |
| `text`     | string            | Text                                    |
| `boolean`  | true or false     | Switch                                  |
| `point`    | `[x, y]`          | `540, 1200`; whole numbers of 0 or more |
| `textList` | array of strings  | Comma-separated                         |

`min` and `max` apply to numbers and may be `null`. The form checks values before a run starts, and the backend checks them again.

## Permissions

A script may only call operations covered by the permissions it declares. The first run asks the user to approve them.

| Permission | Allows                           |
| ---------- | -------------------------------- |
| `input`    | Tap, swipe and type on the phone |
| `observe`  | Read what is on the screen       |
| `apps`     | Open and close apps              |

## The script API

Scripts are plain scripts, not modules. Every call is synchronous. `params` and the functions below are globals.

- Utilities: `log(...values)`, `sleep(ms)`, `rand(min, max)` (inclusive), `store.get(key, fallback)`, `store.set(key, value)`.
- `input`: `tap(target)`, `longPress(target, ms)`, `swipe(from, to, ms)`, `scroll(direction, { target, until, max })`, `type(text, into)`, `key(name)`, `back()`, `home()`, `recents()`, `tapBurst(point, count, intervalMs)`, `watch(name, when, then)`, `unwatch(name)`.
- `observe`: `snapshot({ bounds })`, `find(selector)` (array of matches, empty for none), `exists(selector)`, `waitFor(selector, { timeoutMs })`, `waitSettled()`, `deviceState()`.
- `apps`: `apps()`, `launch(package)`, `stopApp(package)`, `openUrl(url)`.

A target is a ref such as `"@e5"`, a point `[x, y]` or a selector object such as `{ text: "Like" }`. A `RegExp` in `text` or `textMatches` is sent as a regular expression; the `i` flag is kept.

### Example: the auto clicker

```js
// Taps in batches so stop and the action limit stay responsive, and so one burst stays well
// inside the input link's idle timeout. `done` is the resume point.
const MAX_BATCH = 50;
const BURST_MS = 5000;
const { point, intervalMs, count } = params;
const fullBatch = Math.max(1, Math.min(MAX_BATCH, Math.floor(BURST_MS / intervalMs)));

let done = store.get("done", 0);
while (count === 0 || done < count) {
  const batch = count === 0 ? fullBatch : Math.min(fullBatch, count - done);
  tapBurst(point, batch, intervalMs);
  done += batch;
  store.set("done", done);
}
store.set("done", 0);
log(`Tapped ${done} times`);
```

## Errors

A failed operation throws an `AutomationError` with `message`, `kind` and, for the first two kinds, `closest` (the nearest match, when there is one). A script may catch it. An uncaught error ends the run as failed with that message.

| `kind`        | Meaning                                                       |
| ------------- | ------------------------------------------------------------- |
| `not_found`   | Nothing matched the target                                    |
| `stale_ref`   | The ref is gone or now points at something else               |
| `device_gone` | The phone disconnected                                        |
| `locked`      | The lock screen is showing; a secure lock is never bypassed   |
| `guarded`     | A risky tap (pay, buy, delete account) the user did not allow |
| `timeout`     | The operation timed out                                       |
| `invalid`     | The arguments were wrong                                      |
| `failed`      | The operation failed for another reason                       |

Stop and the kill switch cannot be caught: a `try`/`catch` around a loop does not swallow them.

## Limits

- One active run per phone. A second start fails with "A script is already running on this phone".
- Memory: `limits.memoryMb`, default 64 MB. Stack: 1 MB.
- Time: `limits.maxRunMinutes`, when set; the run fails when it is reached.
- Actions: `limits.actionsPerMinute` applies to `input` operations only; `observe` and `apps` calls are not throttled. Each tap of a `tapBurst` counts as one action. Operations over the limit wait.
- Stop on the page, the tray and the kill switch (`Cmd+Option+Shift+K` on macOS, `Ctrl+Alt+Shift+K` elsewhere) take effect within milliseconds, including inside `while (true) {}` and during `sleep`. The kill switch stops every run, and is registered only while a run is active.
- Logs: the last 2000 lines per run are kept in memory. `runs/<script>/<phone>/run.log` rotates at 1 MB and keeps 5 files. "Show audit log" reveals `runs/<script>/<phone>/audit.jsonl` for the phone of the run being viewed, a record of every operation the script made there. `<phone>` is the phone's serial, with characters that cannot appear in file names replaced by `_`.

## Store and resume

`store.set` writes the value to `<app data>/runs/<script>/<phone>/state.json` immediately, and `store.get` reads it back in later runs on the same phone. Each phone has its own store. Values must be JSON.

A script with `"resumable": true` is restarted with the same params when the app launches again or the phone reconnects after the run ended on `device_gone`. Each record resumes at most once per launch. The script resumes by reading its own progress from the store, as the example does with `done`. Quitting the app during a resumable run keeps its record, so it resumes at the next launch. "Stop all" drops every resume record.
