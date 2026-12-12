//! The automation operations that every front end (MCP, local API, scripts) adapts. Operations on
//! one device run one at a time, so actions never interleave. Each device keeps the last screen an
//! operation returned: refs point into it, and action diffs are relative to it, so the caller hears
//! about everything that changed since it last looked.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use tokio::time::Instant;

use crate::error::{AppError, Result};
use crate::runtime::automation;
use crate::services::automation::action::{
    self, ActError, Action, Direction, Gestures, Step, Target,
};
use crate::services::automation::guard;
use crate::services::automation::protocol::{ImageFormat, Mark, ScreenshotOptions, SettleOptions};
use crate::services::automation::selector::{self, Selector};
use crate::services::automation::tree::{self, center, Item, Screen};
use crate::services::automation::watchers::{self, Response, Watcher};
use crate::services::{adb, apps};
use crate::state::AppState;
use crate::util::validation::{shell_quote, validate_package};

/// How long an action gets to cause a first change on screen.
const FIRST_CHANGE_MS: u32 = 500;
/// This long without a change counts as settled.
const QUIET_MS: u32 = 250;
/// An endlessly animating screen still returns after this, marked unsettled.
const SETTLE_CAP_MS: u32 = 3000;
/// The longest an operation waits for a still-changing screen (a page loading) before reading it.
const CALM_CAP_MS: u32 = 1500;
/// An app launch gets longer to draw its first screen.
const LAUNCH_FIRST_MS: u32 = 3000;
const LAUNCH_CAP_MS: u32 = 6000;
/// A risky tap waits this long for the user to answer before it is refused.
const CONFIRM_TIMEOUT: Duration = Duration::from_secs(120);
const DEFAULT_SCROLLS: u32 = 10;
const MAX_SCROLLS: u32 = 50;
/// Screenshots for agents: JPEG, scaled so the long side fits this unless asked otherwise.
const DEFAULT_SCREENSHOT_SIDE: u32 = 1024;
const ADB_TIMEOUT: Duration = Duration::from_secs(10);
/// A pop-up that a watcher can't dismiss must not loop forever.
const MAX_WATCHER_ROUNDS: usize = 3;
const MAX_BURST: u32 = 1000;
/// Without a scrollable container, scroll in the middle of the screen, clear of the bars.
const SCREEN_SCROLL_MARGIN: f32 = 0.15;

#[derive(Default)]
struct Session {
    last: Option<Screen>,
    watchers: Vec<Watcher>,
}

#[derive(Default)]
pub struct Sessions(Mutex<HashMap<String, Arc<tokio::sync::Mutex<Session>>>>);

impl Sessions {
    fn get(&self, serial: &str) -> Arc<tokio::sync::Mutex<Session>> {
        let mut map = self.0.lock().unwrap_or_else(|p| p.into_inner());
        Arc::clone(map.entry(serial.to_string()).or_default())
    }

    /// Forget devices that went away; refs from before a reconnect mean nothing.
    pub fn retain(&self, connected: &[&str]) {
        self.0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|serial, _| connected.contains(&serial.as_str()));
    }
}

fn session(app: &AppHandle, serial: &str) -> Arc<tokio::sync::Mutex<Session>> {
    app.state::<AppState>().automation_sessions().get(serial)
}

/// What an action did: `ok tapped @e8 button "Like"` and the diff it caused.
#[derive(Debug, Clone, Serialize)]
pub struct Acted {
    pub summary: String,
    /// The changes since the caller last looked, or a full snapshot for a new screen.
    pub diff: String,
    /// False when the screen kept changing until the cap.
    pub settled: bool,
    /// Watchers that handled a pop-up on the way.
    pub watchers: Vec<String>,
}

impl Acted {
    pub fn render(&self) -> String {
        let mut out = format!("ok {}", self.summary);
        for name in &self.watchers {
            out.push_str(&format!("\nwatcher {name} handled a pop-up"));
        }
        if !self.settled {
            out.push_str("\n(unsettled: the screen was still changing)");
        }
        out.push('\n');
        out.push_str(&self.diff);
        out
    }
}

/// The compact tree of the current screen.
pub async fn snapshot(app: &AppHandle, serial: &str, bounds: bool) -> Result<String> {
    let session = session(app, serial);
    let mut session = session.lock().await;
    let mark = automation::mark(app, serial).await?;
    calm_from(app, serial, mark).await?;
    let screen = read(app, serial, session.last.as_ref()).await?;
    let mut text = screen.render(bounds);
    if let Some(note) = screen_note(&mark) {
        text = format!("{note}\n{text}");
    }
    session.last = Some(screen);
    Ok(text)
}

/// A JPEG of the screen, scaled so its long side is at most `max_side` (0 keeps the full size).
pub async fn screenshot(app: &AppHandle, serial: &str, max_side: Option<u32>) -> Result<Vec<u8>> {
    let session = session(app, serial);
    let _session = session.lock().await;
    calm(app, serial).await?;
    automation::screenshot_as(
        app,
        serial,
        ScreenshotOptions {
            max_side: max_side.unwrap_or(DEFAULT_SCREENSHOT_SIDE),
            format: ImageFormat::Jpeg,
        },
    )
    .await
}

/// Whether the screen is on and unlocked, the app in front, the screen size and the battery.
pub async fn device_state(app: &AppHandle, serial: &str) -> Result<String> {
    let session = session(app, serial);
    let _session = session.lock().await;
    let mark = automation::mark(app, serial).await?;
    let screen = Screen::new(automation::tree(app, serial).await?);
    let [width, height] = screen.size;
    let mut lines = vec![
        screen_note(&mark).unwrap_or_else(|| "screen on, unlocked".into()),
        format!("app {}", screen.app()),
        format!(
            "screen {width}x{height} {}",
            if width > height {
                "landscape"
            } else {
                "portrait"
            }
        ),
    ];
    if let Some(device) = app.state::<AppState>().device(serial) {
        if let Some(level) = device.battery {
            let charging = if device.charging == Some(true) {
                " charging"
            } else {
                ""
            };
            lines.push(format!("battery {level}%{charging}"));
        }
    }
    Ok(lines.join("\n"))
}

/// Bring an app to the front and return its first settled screen.
pub async fn launch(
    app: &AppHandle,
    serial: &str,
    package: &str,
) -> std::result::Result<String, ActError> {
    validate_package(package)?;
    let tools = app.state::<AppState>().tools();
    opened(app, serial, format!("launched {package}"), async {
        apps::launch(&tools, serial, package).await
    })
    .await
}

/// Open a link the way tapping it would, in its app or the browser.
pub async fn open_url(
    app: &AppHandle,
    serial: &str,
    url: &str,
) -> std::result::Result<String, ActError> {
    if !url.contains(':') || url.chars().any(char::is_control) {
        return Err(ActError::invalid(format!("{url:?} is not a URL")));
    }
    let adb_path = adb::adb_path(&app.state::<AppState>().tools())?;
    let command = format!(
        "am start -a android.intent.action.VIEW -d {}",
        shell_quote(url)
    );
    opened(app, serial, format!("opened {url}"), async {
        let output = adb::shell(&adb_path, serial, &command, ADB_TIMEOUT).await?;
        if !output.success || output.text().contains("Error:") {
            return Err(AppError::CommandFailed(output.text()));
        }
        Ok(())
    })
    .await
}

pub async fn stop_app(app: &AppHandle, serial: &str, package: &str) -> Result<String> {
    validate_package(package)?;
    apps::force_stop(&app.state::<AppState>().tools(), serial, package).await?;
    Ok(format!("ok stopped {package}"))
}

/// Launchable apps, one `package label` line each.
pub async fn list_apps(app: &AppHandle, serial: &str) -> Result<String> {
    let state = app.state::<AppState>();
    let listed = apps::list(&state.tools(), serial, false, false, &state.app_data_dir()).await?;
    Ok(listed
        .apps
        .iter()
        .map(|info| format!("{} {}", info.package, info.label))
        .collect::<Vec<_>>()
        .join("\n"))
}

/// Run `open`, which brings up a new screen, wait for it to draw, and return it.
async fn opened(
    app: &AppHandle,
    serial: &str,
    summary: String,
    open: impl std::future::Future<Output = Result<()>>,
) -> std::result::Result<String, ActError> {
    let session = session(app, serial);
    let mut session = session.lock().await;
    ready(app, serial).await?;
    let since = automation::mark(app, serial).await?.seq;
    open.await?;
    automation::settle(
        app,
        serial,
        SettleOptions {
            since,
            first_ms: LAUNCH_FIRST_MS,
            quiet_ms: QUIET_MS,
            cap_ms: LAUNCH_CAP_MS,
        },
    )
    .await?;
    let screen = read(app, serial, session.last.as_ref()).await?;
    let text = format!("ok {summary}\n{}", screen.render(false));
    session.last = Some(screen);
    Ok(text)
}

/// Compact-tree lines of every element `selector` matches.
pub async fn find(app: &AppHandle, serial: &str, selector: &Selector) -> Result<Vec<String>> {
    selector.validate()?;
    let session = session(app, serial);
    let mut session = session.lock().await;
    calm(app, serial).await?;
    let screen = read(app, serial, session.last.as_ref()).await?;
    let lines = matched_lines(&screen, &selector.resolve(&screen)?);
    session.last = Some(screen);
    Ok(lines)
}

/// Wait until something matches `selector`, re-reading only when the screen changes.
pub async fn wait_for(
    app: &AppHandle,
    serial: &str,
    selector: &Selector,
    timeout: Duration,
) -> std::result::Result<String, ActError> {
    selector.validate()?;
    let session = session(app, serial);
    let mut session = session.lock().await;
    let deadline = Instant::now() + timeout;
    loop {
        let since = automation::mark(app, serial).await?.seq;
        let screen = read(app, serial, session.last.as_ref()).await?;
        let found = selector.first(&screen)?;
        let line = found.and_then(|node| matched_lines(&screen, &[node]).into_iter().next());
        session.last = Some(screen);
        if let Some(line) = line {
            return Ok(line);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(ActError::Timeout {
                reason: format!("Nothing matched within {:.1} s", timeout.as_secs_f32()),
            });
        }
        let remaining_ms = u32::try_from(remaining.as_millis()).unwrap_or(u32::MAX);
        automation::settle(
            app,
            serial,
            SettleOptions {
                since,
                first_ms: remaining_ms,
                quiet_ms: QUIET_MS,
                cap_ms: remaining_ms,
            },
        )
        .await?;
    }
}

/// Wait for the screen to go quiet. False when it was still changing at the cap.
pub async fn wait_settled(app: &AppHandle, serial: &str) -> Result<bool> {
    let session = session(app, serial);
    let _session = session.lock().await;
    let since = automation::mark(app, serial).await?.seq;
    let settled = automation::settle(
        app,
        serial,
        SettleOptions {
            since,
            first_ms: QUIET_MS,
            quiet_ms: QUIET_MS,
            cap_ms: SETTLE_CAP_MS,
        },
    )
    .await?;
    Ok(settled.settled)
}

/// Add or replace (by name) a watcher that runs after every action on this device.
pub async fn watch(app: &AppHandle, serial: &str, watcher: Watcher) -> Result<()> {
    watcher.validate()?;
    let session = session(app, serial);
    let mut session = session.lock().await;
    session.watchers.retain(|w| w.name != watcher.name);
    session.watchers.push(watcher);
    Ok(())
}

pub async fn unwatch(app: &AppHandle, serial: &str, name: &str) -> bool {
    let session = session(app, serial);
    let mut session = session.lock().await;
    let before = session.watchers.len();
    session.watchers.retain(|w| w.name != name);
    session.watchers.len() != before
}

pub async fn act(
    app: &AppHandle,
    serial: &str,
    action: Action,
) -> std::result::Result<Acted, ActError> {
    let session = session(app, serial);
    let mut session = session.lock().await;
    // Acting on a page that is still loading would aim at moving targets, and its loading would
    // count as the action's change. The fresh read resolves targets against what is there now.
    ready(app, serial).await?;
    let before = read(app, serial, session.last.as_ref()).await?;
    let last = session.last.as_ref();
    let gestures = Gestures { size: before.size };
    let mut fired = Vec::new();

    if let Action::Scroll {
        direction,
        target,
        until: Some(until),
        max,
    } = &action
    {
        until.validate()?;
        let (area, what) = scroll_target(&before, last, target.as_ref())?;
        let limit = max.unwrap_or(DEFAULT_SCROLLS).min(MAX_SCROLLS);
        let mut screen = before.clone();
        let mut settled = true;
        let mut scrolls = 0;
        let (found, at_end) = loop {
            if let Some(node) = until.first(&screen)? {
                break (matched_lines(&screen, &[node]).pop(), false);
            }
            if scrolls == limit {
                break (None, false);
            }
            let (after, done) = perform(
                app,
                serial,
                &session.watchers,
                gestures,
                gestures.scroll(*direction, area),
                &screen,
                &mut fired,
            )
            .await?;
            scrolls += 1;
            settled = done;
            let moved = after.render(false) != screen.render(false);
            screen = after;
            if !moved {
                break (None, true);
            }
        };
        let seen = last.unwrap_or(&before);
        let diff = screen
            .diff(seen, false)
            .unwrap_or_else(|| screen.render(false));
        let wanted = serde_json::to_string(until).unwrap_or_default();
        let outcome = match found {
            Some(line) => Ok(Acted {
                summary: format!(
                    "scrolled {} {scrolls} times in {what}, found {line}",
                    direction_name(*direction)
                ),
                diff,
                settled,
                watchers: fired,
            }),
            None => Err(ActError::NotFound {
                reason: format!(
                    "Scrolled {} {scrolls} times in {what}{} without finding {wanted}",
                    direction_name(*direction),
                    if at_end { " to the end" } else { "" }
                ),
                closest: selector::closest(until, &screen),
            }),
        };
        session.last = Some(screen);
        return outcome;
    }

    let (summary, steps) = match &action {
        Action::Tap { target } => {
            let (bounds, what) = locate(&before, last, target)?;
            guard(app, serial, &before, bounds, &what).await?;
            (format!("tapped {what}"), gestures.tap(center(bounds)))
        }
        Action::LongPress { target, ms } => {
            let (bounds, what) = locate(&before, last, target)?;
            guard(app, serial, &before, bounds, &what).await?;
            (
                format!("long-pressed {what}"),
                gestures.long_press(center(bounds), *ms),
            )
        }
        Action::Swipe { from, to, ms } => (
            format!("swiped [{},{}] to [{},{}]", from[0], from[1], to[0], to[1]),
            gestures.swipe(*from, *to, *ms),
        ),
        Action::Scroll {
            direction, target, ..
        } => {
            let (area, what) = scroll_target(&before, last, target.as_ref())?;
            (
                format!("scrolled {} {what}", direction_name(*direction)),
                gestures.scroll(*direction, area),
            )
        }
        Action::Type { text, into } => {
            let mut what = String::new();
            if let Some(target) = into {
                let (bounds, field) = locate(&before, last, target)?;
                run_settled(app, serial, gestures.tap(center(bounds))).await?;
                what = format!(" into {field}");
            }
            (
                format!("typed {} chars{what}", text.chars().count()),
                action::type_text(text)?,
            )
        }
        Action::Key { name } => {
            let code = action::keycode(name)
                .ok_or_else(|| ActError::invalid(format!("Unknown key {name:?}")))?;
            (format!("pressed {name}"), action::key(code))
        }
        Action::Back => ("pressed back".into(), action::back()),
        Action::Home => ("pressed home".into(), action::home()),
        Action::Recents => ("opened recents".into(), action::recents()),
        Action::TapBurst {
            point,
            count,
            interval_ms,
        } => {
            if *count == 0 || *count > MAX_BURST {
                return Err(ActError::invalid(format!("count must be 1-{MAX_BURST}")));
            }
            let [x, y] = *point;
            guard(app, serial, &before, [x, y, x, y], "").await?;
            (
                format!("tapped [{},{}] {count} times", point[0], point[1]),
                gestures.tap_burst(*point, *count, *interval_ms),
            )
        }
    };

    let (after, settled) = perform(
        app,
        serial,
        &session.watchers,
        gestures,
        steps,
        &before,
        &mut fired,
    )
    .await?;

    let seen = last.unwrap_or(&before);
    let diff = after
        .diff(seen, false)
        .unwrap_or_else(|| after.render(false));
    session.last = Some(after);
    Ok(Acted {
        summary,
        diff,
        settled,
        watchers: fired,
    })
}

/// Inject `steps`, read the settled screen, and let watchers handle a pop-up on it. Returns the
/// screen and whether it settled before the cap.
async fn perform(
    app: &AppHandle,
    serial: &str,
    watchers: &[Watcher],
    gestures: Gestures,
    steps: Vec<Step>,
    before: &Screen,
    fired: &mut Vec<String>,
) -> std::result::Result<(Screen, bool), ActError> {
    let mut settled = run_settled(app, serial, steps).await?;
    let mut after = read(app, serial, Some(before)).await?;
    for _ in 0..MAX_WATCHER_ROUNDS {
        let Some((watcher, node)) = watchers::due(watchers, &after) else {
            break;
        };
        let steps = match &watcher.then {
            Response::TapMatch => gestures.tap(center(after.nodes[node].node.bounds)),
            Response::Tap { target } => match target.first(&after)? {
                Some(node) => gestures.tap(center(after.nodes[node].node.bounds)),
                None => break,
            },
            Response::Back => action::back(),
        };
        fired.push(watcher.name.clone());
        settled = run_settled(app, serial, steps).await?;
        after = read(app, serial, Some(&after)).await?;
    }
    Ok((after, settled))
}

/// Wake a dark screen and get past a lock screen without a PIN, pattern or password; refuse a
/// secure one. Then wait out a still-changing screen.
async fn ready(app: &AppHandle, serial: &str) -> std::result::Result<(), ActError> {
    let mut mark = automation::mark(app, serial).await?;
    if mark.screen_on == Some(false) {
        let since = mark.seq;
        input(app, serial, action::wake()).await?;
        settle_after(app, serial, since).await?;
        mark = automation::mark(app, serial).await?;
    }
    if mark.locked == Some(true) && mark.secure == Some(false) {
        let since = mark.seq;
        let adb_path = adb::adb_path(&app.state::<AppState>().tools())?;
        adb::shell(&adb_path, serial, "wm dismiss-keyguard", ADB_TIMEOUT).await?;
        settle_after(app, serial, since).await?;
        mark = automation::mark(app, serial).await?;
    }
    if mark.locked == Some(true) {
        return Err(ActError::Locked {
            reason: if mark.secure == Some(false) {
                "The lock screen would not go away. Unlock the phone, then try again.".into()
            } else {
                "The phone is locked with a PIN, pattern or password. Ask the user to unlock it, then try again.".into()
            },
        });
    }
    calm_from(app, serial, mark).await?;
    Ok(())
}

/// The line a snapshot starts with when the screen can't take input as it is.
fn screen_note(mark: &Mark) -> Option<String> {
    if mark.screen_on == Some(false) {
        return Some("screen off (an action wakes it)".into());
    }
    match (mark.locked, mark.secure) {
        (Some(true), Some(false)) => Some("lock screen showing (an action dismisses it)".into()),
        (Some(true), _) => {
            Some("locked with a PIN, pattern or password (only the user can unlock)".into())
        }
        _ => None,
    }
}

/// Ask the user before a tap that spends money or destroys data. Scripts and agents get
/// `guarded` when they decline or don't answer.
async fn guard(
    app: &AppHandle,
    serial: &str,
    screen: &Screen,
    bounds: [i32; 4],
    what: &str,
) -> std::result::Result<(), ActError> {
    let under = item_at(screen, center(bounds)).map(|item| item.label.as_str());
    let label = match (guard::risky(what), under) {
        (Some(_), _) => what,
        (None, Some(label)) if guard::risky(label).is_some() => label,
        _ => return Ok(()),
    };
    let device = app
        .state::<AppState>()
        .device(serial)
        .map(|device| device.display_name)
        .unwrap_or_else(|| serial.to_string());
    let (answer, answered) = tokio::sync::oneshot::channel();
    app.dialog()
        .message(format!(
            "An automation wants to tap {label} on {device}.\n\nAllow this tap?"
        ))
        .title("Zesp Connect automation")
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(
            "Allow".into(),
            "Block".into(),
        ))
        .show(move |allowed| {
            let _ = answer.send(allowed);
        });
    match tokio::time::timeout(CONFIRM_TIMEOUT, answered).await {
        Ok(Ok(true)) => Ok(()),
        Ok(_) => Err(ActError::Guarded {
            reason: format!("The user blocked tapping {label}"),
        }),
        Err(_) => Err(ActError::Guarded {
            reason: format!("Tapping {label} needs the user's approval, and nobody answered"),
        }),
    }
}

/// The smallest element under `point`.
fn item_at(screen: &Screen, [x, y]: [i32; 2]) -> Option<&Item> {
    let area = |b: [i32; 4]| i64::from(b[2] - b[0]) * i64::from(b[3] - b[1]);
    screen
        .items
        .iter()
        .filter(|item| {
            let [l, t, r, b] = item.bounds;
            (l..=r).contains(&x) && (t..=b).contains(&y)
        })
        .min_by_key(|item| area(item.bounds))
}

async fn read(app: &AppHandle, serial: &str, before: Option<&Screen>) -> Result<Screen> {
    let mut screen = Screen::new(automation::tree(app, serial).await?);
    if let Some(before) = before {
        screen.keep_references(before);
    }
    Ok(screen)
}

/// If the screen changed within the quiet window, wait until it goes quiet. Costs one round trip
/// on a quiet screen.
async fn calm(app: &AppHandle, serial: &str) -> Result<()> {
    let mark = automation::mark(app, serial).await?;
    calm_from(app, serial, mark).await
}

async fn calm_from(app: &AppHandle, serial: &str, mark: Mark) -> Result<()> {
    if mark.seq == 0 || mark.idle_ms >= u64::from(QUIET_MS) {
        return Ok(());
    }
    // Settling since the previous event counts that event as the change, so this only waits for quiet.
    automation::settle(
        app,
        serial,
        SettleOptions {
            since: mark.seq - 1,
            first_ms: 0,
            quiet_ms: QUIET_MS,
            cap_ms: CALM_CAP_MS,
        },
    )
    .await?;
    Ok(())
}

/// Inject `steps` and wait for the screen to settle. Returns whether it did before the cap.
async fn run_settled(app: &AppHandle, serial: &str, steps: Vec<Step>) -> Result<bool> {
    let since = automation::mark(app, serial).await?.seq;
    input(app, serial, steps).await?;
    settle_after(app, serial, since).await
}

async fn input(app: &AppHandle, serial: &str, steps: Vec<Step>) -> Result<()> {
    app.state::<AppState>()
        .automation_input()
        .perform(app, serial, steps)
        .await
}

/// Wait for the screen to change after `since` and go quiet. Returns whether it did before the cap.
async fn settle_after(app: &AppHandle, serial: &str, since: u64) -> Result<bool> {
    let settled = automation::settle(
        app,
        serial,
        SettleOptions {
            since,
            first_ms: FIRST_CHANGE_MS,
            quiet_ms: QUIET_MS,
            cap_ms: SETTLE_CAP_MS,
        },
    )
    .await?;
    Ok(settled.settled)
}

/// The bounds a target points at and how to name it in the summary. A ref must still name the
/// element the caller saw: a recycled list row in its place is refused, not tapped.
fn locate(
    screen: &Screen,
    seen: Option<&Screen>,
    target: &Target,
) -> std::result::Result<([i32; 4], String), ActError> {
    match target {
        Target::Point([x, y]) => Ok(([*x, *y, *x, *y], format!("[{x},{y}]"))),
        Target::Ref(text) => {
            let reference = Target::reference(text)
                .ok_or_else(|| ActError::invalid(format!("{text:?} is not a ref like @e5")))?;
            let Some(seen) = seen else {
                return Err(ActError::StaleRef {
                    reason: "No snapshot taken yet, so refs mean nothing".into(),
                    closest: None,
                });
            };
            let old = seen.item(reference);
            let same_label = |label: &str| {
                screen
                    .items
                    .iter()
                    .find(|item| item.label == label)
                    .map(|item| item.line(false))
            };
            match (screen.item(reference), old) {
                (Some(item), Some(old)) if item.label != old.label => Err(ActError::StaleRef {
                    reason: format!("{text} changed from {:?} to {:?}", old.label, item.label),
                    closest: same_label(&old.label),
                }),
                (Some(item), _) => Ok((item.bounds, item.line(false))),
                (None, old) => Err(ActError::StaleRef {
                    reason: format!("{text} is no longer on screen"),
                    closest: old.and_then(|old| same_label(&old.label)),
                }),
            }
        }
        Target::Selector(selector) => match selector.first(screen)? {
            Some(node) => {
                let bounds = screen.nodes[node].node.bounds;
                let what = matched_lines(screen, &[node]).pop().unwrap_or_default();
                Ok((bounds, what))
            }
            None => Err(ActError::NotFound {
                reason: format!(
                    "Nothing on screen matches {}",
                    serde_json::to_string(selector).unwrap_or_default()
                ),
                closest: selector::closest(selector, screen),
            }),
        },
    }
}

/// The area to scroll in: `target`, else the largest scrollable container.
fn scroll_target(
    screen: &Screen,
    seen: Option<&Screen>,
    target: Option<&Target>,
) -> std::result::Result<([i32; 4], String), ActError> {
    match target {
        Some(target) => locate(screen, seen, target),
        None => Ok(scroll_area(screen)),
    }
}

/// The largest scrollable container, or the middle of the screen.
fn scroll_area(screen: &Screen) -> ([i32; 4], String) {
    let area = |b: [i32; 4]| i64::from(b[2] - b[0]) * i64::from(b[3] - b[1]);
    screen
        .items
        .iter()
        .filter(|item| item.role == "list")
        .max_by_key(|item| area(item.bounds))
        .map(|item| (item.bounds, item.line(false)))
        .unwrap_or_else(|| {
            let [w, h] = screen.size;
            let margin = (h as f32 * SCREEN_SCROLL_MARGIN) as i32;
            ([0, margin, w, h - margin], "the screen".into())
        })
}

fn direction_name(direction: Direction) -> &'static str {
    match direction {
        Direction::Up => "up",
        Direction::Down => "down",
        Direction::Left => "left",
        Direction::Right => "right",
    }
}

/// One line per matched element: its item's line, or the raw node for one the tree leaves out.
fn matched_lines(screen: &Screen, nodes: &[usize]) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for &node in nodes {
        let line = match screen.item_of(node) {
            Some(item) => item.line(false),
            None => {
                let raw = &screen.nodes[node].node;
                let [l, t, r, b] = raw.bounds;
                format!("{:?} [{l},{t},{r},{b}]", tree::own_label(raw))
            }
        };
        if !lines.contains(&line) {
            lines.push(line);
        }
    }
    lines
}
