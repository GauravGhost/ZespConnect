//! Wire format shared with the phone agent (`android/automation-agent`): frames of
//! `{kind u8, seq u32, len u32, payload}` in big endian. Payloads are JSON, or raw bytes for images.
//! Requests carry a non-zero `seq` that the reply echoes; unsolicited frames use 0.

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt};

use crate::error::{AppError, Result};

/// Bumped with any change to the frames or payloads below; the agent refuses other versions.
pub const VERSION: u32 = 3;
pub const AGENT_CLASS: &str = "com.zesp.agent.Main";
/// Larger than any full-resolution PNG screenshot.
const MAX_PAYLOAD: usize = 64 << 20;
const HEADER_LEN: usize = 9;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Hello = 1,
    Result = 2,
    Image = 3,
    Error = 4,
    Heartbeat = 5,
    Tree = 16,
    Screenshot = 17,
    Bye = 18,
    Mark = 19,
    Settle = 20,
}

impl TryFrom<u8> for Kind {
    type Error = AppError;

    fn try_from(value: u8) -> Result<Self> {
        Ok(match value {
            1 => Kind::Hello,
            2 => Kind::Result,
            3 => Kind::Image,
            4 => Kind::Error,
            5 => Kind::Heartbeat,
            16 => Kind::Tree,
            17 => Kind::Screenshot,
            18 => Kind::Bye,
            19 => Kind::Mark,
            20 => Kind::Settle,
            other => return Err(AppError::Parse(format!("unknown agent frame kind {other}"))),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub kind: Kind,
    pub seq: u32,
    pub payload: Vec<u8>,
}

impl Frame {
    pub fn new(kind: Kind, seq: u32, payload: Vec<u8>) -> Self {
        Frame { kind, seq, payload }
    }

    pub fn json<T: Serialize>(kind: Kind, seq: u32, value: &T) -> Self {
        // Serializing these plain structs cannot fail.
        Frame::new(kind, seq, serde_json::to_vec(value).unwrap_or_default())
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(HEADER_LEN + self.payload.len());
        bytes.push(self.kind as u8);
        bytes.extend_from_slice(&self.seq.to_be_bytes());
        bytes.extend_from_slice(&(self.payload.len() as u32).to_be_bytes());
        bytes.extend_from_slice(&self.payload);
        bytes
    }
}

/// Not cancel-safe: a half-read frame is lost if the future is dropped.
pub async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R) -> Result<Frame> {
    let mut header = [0u8; HEADER_LEN];
    reader.read_exact(&mut header).await?;
    let kind = Kind::try_from(header[0])?;
    let seq = u32::from_be_bytes([header[1], header[2], header[3], header[4]]);
    let length = u32::from_be_bytes([header[5], header[6], header[7], header[8]]) as usize;
    if length > MAX_PAYLOAD {
        return Err(AppError::Parse(format!(
            "agent frame of {length} bytes is too large"
        )));
    }
    let mut payload = vec![0u8; length];
    reader.read_exact(&mut payload).await?;
    Ok(Frame::new(kind, seq, payload))
}

/// The agent's first frame, sent once it has (or failed to get) the UiAutomation connection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hello {
    pub token: String,
    pub version: u32,
    pub sdk: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<Failure>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Failure {
    pub reason: FailureReason,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FailureReason {
    /// Another process holds the device's single UiAutomation connection.
    Busy,
    /// The hidden API is missing on this Android build.
    Unsupported,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentError {
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TreeOptions {
    pub max_nodes: u32,
    pub max_depth: u32,
    pub budget_ms: u32,
}

impl Default for TreeOptions {
    fn default() -> Self {
        TreeOptions {
            max_nodes: 2000,
            max_depth: 80,
            budget_ms: 1500,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenshotOptions {
    /// 0 keeps the full size, in the same pixel space as node bounds.
    pub max_side: u32,
    pub format: ImageFormat,
}

/// PNG is exact; JPEG is several times smaller, which matters when an agent reads the image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ImageFormat {
    Png,
    Jpeg,
}

/// Waits on the phone for the screen to change after the mark `since`, then to go quiet.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettleOptions {
    pub since: u64,
    /// How long to wait for a first change.
    pub first_ms: u32,
    /// How long without a change counts as settled.
    pub quiet_ms: u32,
    /// The longest the whole wait may take.
    pub cap_ms: u32,
}

/// The agent's count of screen-change events, taken before an action, and whether the screen can
/// take input. A state the phone won't report is `None`.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mark {
    pub seq: u64,
    /// Time since the last change.
    pub idle_ms: u64,
    #[serde(default)]
    pub screen_on: Option<bool>,
    /// The keyguard is showing.
    #[serde(default)]
    pub locked: Option<bool>,
    /// Unlocking needs a PIN, pattern or password.
    #[serde(default)]
    pub secure: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct Settled {
    pub seq: u64,
    /// The screen changed after the mark.
    pub changed: bool,
    /// It went quiet before the cap (always true when nothing changed).
    pub settled: bool,
}

/// Everything the agent serves is a read; input goes through scrcpy. So any request can be
/// retried safely after the link drops.
#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    Tree(TreeOptions),
    Screenshot(ScreenshotOptions),
    Mark,
    Settle(SettleOptions),
}

impl Request {
    pub fn frame(&self, seq: u32) -> Frame {
        match self {
            Request::Tree(options) => Frame::json(Kind::Tree, seq, options),
            Request::Screenshot(options) => Frame::json(Kind::Screenshot, seq, options),
            Request::Mark => Frame::new(Kind::Mark, seq, Vec::new()),
            Request::Settle(options) => Frame::json(Kind::Settle, seq, options),
        }
    }
}

/// The payload of a reply frame, or the agent's error message.
pub fn reply_payload(frame: Frame) -> Result<Vec<u8>> {
    match frame.kind {
        Kind::Result | Kind::Image => Ok(frame.payload),
        Kind::Error => {
            let message = serde_json::from_slice::<AgentError>(&frame.payload)
                .map(|error| error.message)
                .unwrap_or_else(|_| String::from_utf8_lossy(&frame.payload).into_owned());
            Err(AppError::CommandFailed(message))
        }
        other => Err(AppError::Parse(format!("unexpected agent reply {other:?}"))),
    }
}

/// Node flag bits, mirrored in `TreeWriter.java`.
pub mod flag {
    pub const CLICKABLE: u32 = 1;
    pub const LONG_CLICKABLE: u32 = 1 << 1;
    pub const SCROLLABLE: u32 = 1 << 2;
    pub const CHECKABLE: u32 = 1 << 3;
    pub const CHECKED: u32 = 1 << 4;
    pub const FOCUSABLE: u32 = 1 << 5;
    pub const FOCUSED: u32 = 1 << 6;
    pub const SELECTED: u32 = 1 << 7;
    pub const ENABLED: u32 = 1 << 8;
    pub const PASSWORD: u32 = 1 << 9;
    pub const EDITABLE: u32 = 1 << 10;
    pub const VISIBLE: u32 = 1 << 11;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tree {
    /// Top window first, as `UiAutomation.getWindows()` orders them.
    pub windows: Vec<Window>,
    /// A node, depth or time cap cut the read short.
    #[serde(default)]
    pub truncated: bool,
    /// Windows the system withheld.
    #[serde(default)]
    pub hidden: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Window {
    /// `AccessibilityWindowInfo.TYPE_*`: 1 application, 2 input method, 3 system.
    #[serde(rename = "type")]
    pub kind: i32,
    #[serde(default)]
    pub active: bool,
    /// Depth-first, the root first.
    pub nodes: Vec<Node>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Node {
    #[serde(rename = "d")]
    pub depth: u32,
    #[serde(rename = "c", default)]
    pub class: String,
    #[serde(rename = "p", default)]
    pub package: String,
    #[serde(rename = "t", default)]
    pub text: String,
    #[serde(rename = "s", default)]
    pub desc: String,
    #[serde(rename = "i", default)]
    pub resource_id: String,
    /// left, top, right, bottom in screen pixels.
    #[serde(rename = "b")]
    pub bounds: [i32; 4],
    #[serde(rename = "f", default)]
    pub flags: u32,
}

impl Node {
    pub fn has(&self, flag: u32) -> bool {
        self.flags & flag != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn frames_round_trip() {
        let frame = Request::Tree(TreeOptions::default()).frame(7);
        let bytes = frame.encode();
        let decoded = read_frame(&mut bytes.as_slice()).await.unwrap();
        assert_eq!(decoded, frame);
        assert_eq!(
            String::from_utf8(decoded.payload).unwrap(),
            r#"{"maxNodes":2000,"maxDepth":80,"budgetMs":1500}"#
        );
    }

    #[tokio::test]
    async fn rejects_unknown_kinds_and_oversized_frames() {
        let mut unknown = Frame::new(Kind::Bye, 0, vec![]).encode();
        unknown[0] = 99;
        assert!(read_frame(&mut unknown.as_slice()).await.is_err());

        let mut huge = Frame::new(Kind::Image, 1, vec![]).encode();
        huge[5..9].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(read_frame(&mut huge.as_slice()).await.is_err());
    }

    #[tokio::test]
    async fn a_truncated_frame_is_an_error() {
        let bytes = Frame::new(Kind::Result, 1, b"{}".to_vec()).encode();
        assert!(read_frame(&mut &bytes[..bytes.len() - 1]).await.is_err());
    }

    #[test]
    fn replies_carry_payloads_or_the_agent_error() {
        let ok = Frame::new(Kind::Image, 3, vec![1, 2, 3]);
        assert_eq!(reply_payload(ok).unwrap(), vec![1, 2, 3]);

        let error = Frame::new(Kind::Error, 3, br#"{"message":"no screen"}"#.to_vec());
        assert_eq!(reply_payload(error).unwrap_err().to_string(), "no screen");

        assert!(reply_payload(Frame::new(Kind::Hello, 3, vec![])).is_err());
    }

    #[test]
    fn encodes_settle_and_parses_its_reply() {
        let frame = Request::Settle(SettleOptions {
            since: 4,
            first_ms: 500,
            quiet_ms: 250,
            cap_ms: 3000,
        })
        .frame(2);
        assert_eq!(frame.kind, Kind::Settle);
        assert_eq!(
            String::from_utf8(frame.payload).unwrap(),
            r#"{"since":4,"firstMs":500,"quietMs":250,"capMs":3000}"#
        );
        let settled: Settled =
            serde_json::from_str(r#"{"seq":9,"changed":true,"settled":false}"#).unwrap();
        assert!(settled.changed && !settled.settled);
        assert!(Request::Mark.frame(1).payload.is_empty());
        let mark: Mark = serde_json::from_str(r#"{"seq":9,"idleMs":40}"#).unwrap();
        assert_eq!(mark.idle_ms, 40);
        assert_eq!(mark.locked, None, "an older agent reports no screen state");
        let locked: Mark = serde_json::from_str(
            r#"{"seq":1,"idleMs":0,"screenOn":true,"locked":true,"secure":false}"#,
        )
        .unwrap();
        assert_eq!(
            (locked.screen_on, locked.locked, locked.secure),
            (Some(true), Some(true), Some(false))
        );
    }

    #[test]
    fn asks_for_jpeg_screenshots_by_name() {
        let frame = Request::Screenshot(ScreenshotOptions {
            max_side: 1024,
            format: ImageFormat::Jpeg,
        })
        .frame(1);
        assert_eq!(
            String::from_utf8(frame.payload).unwrap(),
            r#"{"maxSide":1024,"format":"jpeg"}"#
        );
    }

    #[test]
    fn parses_hello_with_and_without_failure() {
        let ok: Hello = serde_json::from_str(r#"{"token":"t","version":1,"sdk":34}"#).unwrap();
        assert!(ok.failure.is_none());

        let busy: Hello = serde_json::from_str(
            r#"{"token":"t","version":1,"sdk":34,"failure":{"reason":"busy","message":"already registered"}}"#,
        )
        .unwrap();
        assert_eq!(busy.failure.unwrap().reason, FailureReason::Busy);
    }

    #[test]
    fn parses_the_agent_tree() {
        let json = r#"{"windows":[{"type":1,"active":true,"nodes":[
            {"d":0,"c":"android.widget.FrameLayout","p":"com.example","b":[0,0,1080,2400],"f":2304},
            {"d":1,"c":"android.widget.Button","p":"com.example","t":"Like","i":"com.example:id/like","b":[540,2000,1080,2200],"f":2337}
        ]}],"truncated":false,"hidden":1}"#;
        let tree: Tree = serde_json::from_str(json).unwrap();
        assert_eq!(tree.hidden, 1);
        let button = &tree.windows[0].nodes[1];
        assert_eq!(button.text, "Like");
        assert!(button.has(flag::CLICKABLE));
        assert!(button.has(flag::VISIBLE));
        assert!(!button.has(flag::CHECKED));
        assert_eq!(tree.windows[0].nodes[0].desc, "");
    }
}
