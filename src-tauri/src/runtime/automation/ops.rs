//! The automation operations that every front end (MCP, local API, scripts) adapts. Operations on
//! one device run one at a time, so actions never interleave. Each device keeps the last screen an
//! operation returned: refs point into it, and action diffs are relative to it, so the caller hears
//! about everything that changed since it last looked.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Manager};
use tokio::time::Instant;

use crate::error::Result;
use crate::runtime::automation;
use crate::services::automation::action::{
    self, ActError, Action, Direction, Gestures, Step, Target,
};
use crate::services::automation::protocol::SettleOptions;
use crate::services::automation::selector::{self, Selector};
use crate::services::automation::tree::{self, center, Screen};
use crate::services::automation::watchers::{self, Response, Watcher};
use crate::state::AppState;

/// How long an action gets to cause a first change on screen.
const FIRST_CHANGE_MS: u32 = 500;
/// This long without a change counts as settled.
const QUIET_MS: u32 = 250;
/// An endlessly animating screen still returns after this, marked unsettled.
const SETTLE_CAP_MS: u32 = 3000;
/// The longest an operation waits for a still-changing screen (a page loading) before reading it.
const CALM_CAP_MS: u32 = 1500;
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
    calm(app, serial).await?;
    let screen = read(app, serial, session.last.as_ref()).await?;
    let text = screen.render(bounds);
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
    calm(app, serial).await?;
    let before = read(app, serial, session.last.as_ref()).await?;
    let last = session.last.as_ref();
    let gestures = Gestures { size: before.size };

    let (summary, steps) = match &action {
        Action::Tap { target } => {
            let (bounds, what) = locate(&before, last, target)?;
            (format!("tapped {what}"), gestures.tap(center(bounds)))
        }
        Action::LongPress { target, ms } => {
            let (bounds, what) = locate(&before, last, target)?;
            (
                format!("long-pressed {what}"),
                gestures.long_press(center(bounds), *ms),
            )
        }
        Action::Swipe { from, to, ms } => (
            format!("swiped [{},{}] to [{},{}]", from[0], from[1], to[0], to[1]),
            gestures.swipe(*from, *to, *ms),
        ),
        Action::Scroll { direction, target } => {
            let (area, what) = match target {
                Some(target) => locate(&before, last, target)?,
                None => scroll_area(&before),
            };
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
            (
                format!("tapped [{},{}] {count} times", point[0], point[1]),
                gestures.tap_burst(*point, *count, *interval_ms),
            )
        }
    };

    let mut settled = run_settled(app, serial, steps).await?;
    let mut after = read(app, serial, Some(&before)).await?;
    let mut fired = Vec::new();
    for _ in 0..MAX_WATCHER_ROUNDS {
        let Some((watcher, node)) = watchers::due(&session.watchers, &after) else {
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
    app.state::<AppState>()
        .automation_input()
        .perform(app, serial, steps)
        .await?;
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
