//! What an automation can do to the screen, the scrcpy control messages each gesture becomes, and
//! the typed errors scripts and agents react to.

use serde::{Deserialize, Serialize};

use crate::error::AppError;
use crate::models::{KeyAction, TouchAction};
use crate::services::automation::selector::Selector;
use crate::services::control::{self, Position};

const TAP_MS: u32 = 40;
const LONG_PRESS_MS: u32 = 600;
const SWIPE_MS: u32 = 300;
/// One move event per display frame.
const MOVE_INTERVAL_MS: u32 = 16;
/// A scroll swipes across this middle share of the container, leaving room for nested gestures.
const SCROLL_FROM: f32 = 0.75;
const SCROLL_TO: f32 = 0.25;

const KEYCODE_HOME: u32 = 3;
const KEYCODE_BACK: u32 = 4;
const KEYCODE_APP_SWITCH: u32 = 187;
const KEYCODE_WAKEUP: u32 = 224;

/// What to act on: a ref from the last snapshot (`"@e5"`), a selector, or a screen point.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Target {
    Ref(String),
    Point([i32; 2]),
    Selector(Selector),
}

impl Target {
    /// The number in `@e5`.
    pub fn reference(text: &str) -> Option<u32> {
        text.trim().strip_prefix("@e")?.parse().ok()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Tap {
        target: Target,
    },
    LongPress {
        target: Target,
        #[serde(default)]
        ms: Option<u32>,
    },
    Swipe {
        from: [i32; 2],
        to: [i32; 2],
        #[serde(default)]
        ms: Option<u32>,
    },
    /// Reveals content in `direction` (down shows what is below), inside `target` or the screen.
    /// With `until`, keeps scrolling until something matches, the end is reached, or `max` scrolls.
    Scroll {
        direction: Direction,
        #[serde(default)]
        target: Option<Target>,
        #[serde(default)]
        until: Option<Selector>,
        #[serde(default)]
        max: Option<u32>,
    },
    /// Types into the focused field, or taps `into` first.
    Type {
        text: String,
        #[serde(default)]
        into: Option<Target>,
    },
    Key {
        name: String,
    },
    Back,
    Home,
    Recents,
    /// Rapid taps on one point without waiting for the screen in between, for games.
    TapBurst {
        point: [i32; 2],
        count: u32,
        interval_ms: u32,
    },
}

/// A control message and how long to wait before sending it.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub delay_ms: u32,
    pub message: Vec<u8>,
}

impl Step {
    fn now(message: Vec<u8>) -> Self {
        Step {
            delay_ms: 0,
            message,
        }
    }

    fn after(delay_ms: u32, message: Vec<u8>) -> Self {
        Step { delay_ms, message }
    }
}

/// Builds gestures in screen pixels. The input link's server runs without video, so scrcpy injects
/// raw screen coordinates; the size travels along only because the message format carries it.
#[derive(Debug, Clone, Copy)]
pub struct Gestures {
    pub size: [i32; 2],
}

impl Gestures {
    fn position(&self, [x, y]: [i32; 2]) -> Position {
        let clamp = |value: i32, size: i32| value.clamp(0, (size - 1).max(0)) as u32;
        Position {
            x: clamp(x, self.size[0]),
            y: clamp(y, self.size[1]),
            width: self.size[0].clamp(0, i32::from(u16::MAX)) as u16,
            height: self.size[1].clamp(0, i32::from(u16::MAX)) as u16,
        }
    }

    fn touch(&self, action: TouchAction, point: [i32; 2]) -> Vec<u8> {
        control::inject_touch(action, self.position(point), 0, 0)
    }

    pub fn tap(&self, point: [i32; 2]) -> Vec<Step> {
        self.press(point, TAP_MS)
    }

    pub fn long_press(&self, point: [i32; 2], ms: Option<u32>) -> Vec<Step> {
        self.press(point, ms.unwrap_or(LONG_PRESS_MS))
    }

    fn press(&self, point: [i32; 2], ms: u32) -> Vec<Step> {
        vec![
            Step::now(self.touch(TouchAction::Down, point)),
            Step::after(ms, self.touch(TouchAction::Up, point)),
        ]
    }

    pub fn swipe(&self, from: [i32; 2], to: [i32; 2], ms: Option<u32>) -> Vec<Step> {
        let ms = ms.unwrap_or(SWIPE_MS).max(MOVE_INTERVAL_MS);
        let moves = ms / MOVE_INTERVAL_MS;
        let mut steps = vec![Step::now(self.touch(TouchAction::Down, from))];
        for i in 1..=moves {
            let t = i as f32 / moves as f32;
            let point = [
                from[0] + ((to[0] - from[0]) as f32 * t).round() as i32,
                from[1] + ((to[1] - from[1]) as f32 * t).round() as i32,
            ];
            steps.push(Step::after(
                MOVE_INTERVAL_MS,
                self.touch(TouchAction::Move, point),
            ));
        }
        steps.push(Step::now(self.touch(TouchAction::Up, to)));
        steps
    }

    /// A swipe across `area` that brings content from `direction` into view.
    pub fn scroll(&self, direction: Direction, area: [i32; 4]) -> Vec<Step> {
        let [l, t, r, b] = area;
        let along =
            |start: i32, end: i32, share: f32| start + ((end - start) as f32 * share) as i32;
        let (cx, cy) = ((l + r) / 2, (t + b) / 2);
        let (from, to) = match direction {
            Direction::Down => ([cx, along(t, b, SCROLL_FROM)], [cx, along(t, b, SCROLL_TO)]),
            Direction::Up => ([cx, along(t, b, SCROLL_TO)], [cx, along(t, b, SCROLL_FROM)]),
            Direction::Right => ([along(l, r, SCROLL_FROM), cy], [along(l, r, SCROLL_TO), cy]),
            Direction::Left => ([along(l, r, SCROLL_TO), cy], [along(l, r, SCROLL_FROM), cy]),
        };
        self.swipe(from, to, None)
    }

    pub fn tap_burst(&self, point: [i32; 2], count: u32, interval_ms: u32) -> Vec<Step> {
        let mut steps = Vec::new();
        for i in 0..count {
            let mut tap = self.tap(point);
            if i > 0 {
                tap[0].delay_ms = interval_ms.saturating_sub(TAP_MS);
            }
            steps.extend(tap);
        }
        steps
    }
}

pub fn key(keycode: u32) -> Vec<Step> {
    vec![
        Step::now(control::inject_keycode(KeyAction::Down, keycode, 0, 0)),
        Step::now(control::inject_keycode(KeyAction::Up, keycode, 0, 0)),
    ]
}

pub fn back() -> Vec<Step> {
    key(KEYCODE_BACK)
}

pub fn home() -> Vec<Step> {
    key(KEYCODE_HOME)
}

pub fn recents() -> Vec<Step> {
    key(KEYCODE_APP_SWITCH)
}

/// Turns the screen on, and does nothing to a screen that is already on.
pub fn wake() -> Vec<Step> {
    key(KEYCODE_WAKEUP)
}

/// Android keycodes for the key names agents and scripts use.
pub fn keycode(name: &str) -> Option<u32> {
    Some(match name.trim().to_ascii_lowercase().as_str() {
        "home" => KEYCODE_HOME,
        "back" => KEYCODE_BACK,
        "up" => 19,
        "down" => 20,
        "left" => 21,
        "right" => 22,
        "volume_up" => 24,
        "volume_down" => 25,
        "power" => 26,
        "tab" => 61,
        "space" => 62,
        "enter" => 66,
        "delete" | "backspace" => 67,
        "menu" => 82,
        "search" => 84,
        "escape" => 111,
        "forward_delete" => 112,
        "recents" | "app_switch" => KEYCODE_APP_SWITCH,
        "sleep" => 223,
        "wakeup" => KEYCODE_WAKEUP,
        _ => return None,
    })
}

/// Messages that type `text`. ASCII goes in as key events in chunks the server accepts; other text
/// is pasted through the phone's clipboard, since key events can't carry it.
pub fn type_text(text: &str) -> Result<Vec<Step>, ActError> {
    if text.is_empty() {
        return Err(ActError::invalid("Nothing to type"));
    }
    if !text.is_ascii() {
        return Ok(vec![Step::now(control::paste_text(text))]);
    }
    text.as_bytes()
        .chunks(control::INJECT_TEXT_MAX_BYTES)
        .map(|chunk| {
            // ASCII chunks are valid UTF-8.
            let chunk = std::str::from_utf8(chunk).unwrap_or_default();
            control::inject_text(chunk)
                .map(Step::now)
                .map_err(ActError::from)
        })
        .collect()
}

/// Typed failures, so scripts and agents can react without parsing messages.
#[derive(Debug, Clone, PartialEq, Serialize, thiserror::Error)]
#[serde(tag = "error", rename_all = "snake_case")]
pub enum ActError {
    #[error("{reason}")]
    NotFound {
        reason: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        closest: Option<String>,
    },
    /// The ref is gone, or now points at something else (a recycled list row).
    #[error("{reason}")]
    StaleRef {
        reason: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        closest: Option<String>,
    },
    #[error("{reason}")]
    DeviceGone { reason: String },
    /// The lock screen is showing. A secure lock is never bypassed.
    #[error("{reason}")]
    Locked { reason: String },
    /// A risky tap (pay, buy, delete account) that the user did not allow.
    #[error("{reason}")]
    Guarded { reason: String },
    #[error("{reason}")]
    Timeout { reason: String },
    #[error("{reason}")]
    Invalid { reason: String },
    #[error("{reason}")]
    Failed { reason: String },
}

impl ActError {
    pub fn invalid(reason: impl Into<String>) -> Self {
        ActError::Invalid {
            reason: reason.into(),
        }
    }

    pub fn failed(reason: impl Into<String>) -> Self {
        ActError::Failed {
            reason: reason.into(),
        }
    }
}

impl From<AppError> for ActError {
    fn from(error: AppError) -> Self {
        let reason = error.to_string();
        match error {
            AppError::NoDevice | AppError::DeviceOffline | AppError::DeviceUnauthorized => {
                ActError::DeviceGone { reason }
            }
            AppError::Invalid(_) => ActError::Invalid { reason },
            _ => ActError::Failed { reason },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GESTURES: Gestures = Gestures { size: [1080, 2400] };

    /// (action byte, x, y) of a touch message.
    fn touch(step: &Step) -> (u8, u32, u32) {
        let m = &step.message;
        let x = u32::from_be_bytes(m[10..14].try_into().unwrap());
        let y = u32::from_be_bytes(m[14..18].try_into().unwrap());
        (m[1], x, y)
    }

    #[test]
    fn a_tap_is_a_short_press_in_screen_pixels() {
        let steps = GESTURES.tap([540, 1200]);
        assert_eq!(steps.len(), 2);
        assert_eq!(touch(&steps[0]), (0, 540, 1200));
        assert_eq!(touch(&steps[1]), (1, 540, 1200));
        assert_eq!(steps[1].delay_ms, TAP_MS);
    }

    #[test]
    fn points_are_clamped_to_the_screen() {
        assert_eq!(touch(&GESTURES.tap([-5, 9999])[0]), (0, 0, 2399));
    }

    #[test]
    fn a_swipe_moves_once_per_frame_to_the_end() {
        let steps = GESTURES.swipe([100, 2000], [100, 400], Some(160));
        assert_eq!(steps.len(), 12, "down, 10 moves, up");
        assert_eq!(touch(&steps[10]), (2, 100, 400));
        assert_eq!(touch(&steps[11]), (1, 100, 400));
    }

    #[test]
    fn scrolling_down_swipes_up_inside_the_area() {
        let steps = GESTURES.scroll(Direction::Down, [0, 400, 1000, 2000]);
        assert_eq!(touch(&steps[0]), (0, 500, 1600));
        assert_eq!(touch(steps.last().unwrap()), (1, 500, 800));
    }

    #[test]
    fn a_burst_spaces_taps_by_the_interval() {
        let steps = GESTURES.tap_burst([10, 10], 3, 100);
        assert_eq!(steps.len(), 6);
        assert_eq!(steps[2].delay_ms, 100 - TAP_MS);
    }

    #[test]
    fn types_ascii_in_chunks_and_pastes_other_text() {
        let long = "a".repeat(control::INJECT_TEXT_MAX_BYTES + 1);
        assert_eq!(type_text(&long).unwrap().len(), 2);
        let pasted = type_text("नमस्ते").unwrap();
        assert_eq!(pasted.len(), 1);
        assert_eq!(pasted[0].message[9], 1, "the paste flag is set");
        assert!(type_text("").is_err());
    }

    #[test]
    fn parses_targets_and_actions() {
        let tap: Action = serde_json::from_str(r#"{"action":"tap","target":"@e5"}"#).unwrap();
        assert_eq!(
            tap,
            Action::Tap {
                target: Target::Ref("@e5".into())
            }
        );
        let point: Action = serde_json::from_str(r#"{"action":"tap","target":[10,20]}"#).unwrap();
        assert_eq!(
            point,
            Action::Tap {
                target: Target::Point([10, 20])
            }
        );
        let selector: Action =
            serde_json::from_str(r#"{"action":"tap","target":{"text":"Like"}}"#).unwrap();
        assert_eq!(
            selector,
            Action::Tap {
                target: Target::Selector(Selector::text("Like"))
            }
        );
        assert_eq!(Target::reference("@e12"), Some(12));
        assert_eq!(Target::reference("e12"), None);
        assert_eq!(keycode("Enter"), Some(66));
    }

    #[test]
    fn errors_serialize_with_their_kind() {
        let error = ActError::NotFound {
            reason: "No element matches".into(),
            closest: Some("@e3 button \"Likes\"".into()),
        };
        assert_eq!(
            serde_json::to_string(&error).unwrap(),
            r#"{"error":"not_found","reason":"No element matches","closest":"@e3 button \"Likes\""}"#
        );
        assert!(matches!(
            ActError::from(AppError::NoDevice),
            ActError::DeviceGone { .. }
        ));
    }
}
