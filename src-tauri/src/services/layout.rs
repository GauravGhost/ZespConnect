use std::fmt::Write;

use crate::error::{AppError, Result};
use crate::services::adb;
use crate::services::automation::protocol::{flag, Node, Tree};

/// `/data/local/tmp` is writable by the shell user without storage permission.
const DUMP_PATH: &str = "/data/local/tmp/zesp_layout.xml";

/// One adb round trip: dump, print and delete. Failures are silenced on the device and detected
/// from the missing hierarchy instead, since uiautomator reports some errors with exit code 0.
fn dump_command() -> String {
    format!("uiautomator dump {DUMP_PATH} >/dev/null 2>&1; cat {DUMP_PATH} 2>/dev/null; rm -f {DUMP_PATH}")
}

pub fn layout_from_output(bytes: &[u8]) -> Result<String> {
    let text = String::from_utf8_lossy(bytes);
    if text.contains("<hierarchy") {
        Ok(text.trim().to_string())
    } else {
        Err(AppError::CommandFailed(
            "Could not read the screen layout. Wait until the screen is still and try again."
                .into(),
        ))
    }
}

/// The current screen's view hierarchy as uiautomator XML.
pub async fn dump(adb_path: &str, serial: &str) -> Result<String> {
    let bytes = adb::exec_out(adb_path, serial, &dump_command(), adb::DEFAULT_TIMEOUT).await?;
    layout_from_output(&bytes)
}

/// A PNG of the current screen, in the same pixel space as the layout bounds.
pub async fn screenshot(adb_path: &str, serial: &str) -> Result<Vec<u8>> {
    adb::exec_out(adb_path, serial, "screencap -p", adb::DEFAULT_TIMEOUT).await
}

/// uiautomator's boolean attributes, in its order.
const XML_FLAGS: &[(&str, u32)] = &[
    ("checkable", flag::CHECKABLE),
    ("checked", flag::CHECKED),
    ("clickable", flag::CLICKABLE),
    ("enabled", flag::ENABLED),
    ("focusable", flag::FOCUSABLE),
    ("focused", flag::FOCUSED),
    ("scrollable", flag::SCROLLABLE),
    ("long-clickable", flag::LONG_CLICKABLE),
    ("password", flag::PASSWORD),
    ("selected", flag::SELECTED),
];

/// The phone agent's tree as uiautomator XML, so the inspector and saved files read the same
/// either way. Like `uiautomator dump`, nodes hidden from the user are left out with their subtrees.
pub fn tree_to_xml(tree: &Tree) -> String {
    let mut xml = String::from(
        "<?xml version='1.0' encoding='UTF-8' standalone='yes' ?><hierarchy rotation=\"0\">",
    );
    // The agent lists the top window first; later XML nodes paint on top.
    for window in tree.windows.iter().rev() {
        write_window(&mut xml, &window.nodes);
    }
    xml.push_str("</hierarchy>");
    xml
}

fn write_window(xml: &mut String, nodes: &[Node]) {
    // Open nodes as (depth, children written so far).
    let mut open: Vec<(u32, u32)> = Vec::new();
    let mut roots = 0;
    let mut hidden_below: Option<u32> = None;
    for node in nodes {
        if hidden_below.is_some_and(|depth| node.depth > depth) {
            continue;
        }
        hidden_below = None;
        while open.last().is_some_and(|(depth, _)| *depth >= node.depth) {
            xml.push_str("</node>");
            open.pop();
        }
        if !node.has(flag::VISIBLE) {
            hidden_below = Some(node.depth);
            continue;
        }
        let index = match open.last_mut() {
            Some((_, children)) => {
                *children += 1;
                *children - 1
            }
            None => {
                roots += 1;
                roots - 1
            }
        };
        write_node(xml, node, index);
        open.push((node.depth, 0));
    }
    for _ in open {
        xml.push_str("</node>");
    }
}

fn write_node(xml: &mut String, node: &Node, index: u32) {
    let [left, top, right, bottom] = node.bounds;
    let _ = write!(xml, "<node index=\"{index}\"");
    for (name, value) in [
        ("text", &node.text),
        ("resource-id", &node.resource_id),
        ("class", &node.class),
        ("package", &node.package),
        ("content-desc", &node.desc),
    ] {
        let _ = write!(xml, " {name}=\"{}\"", escape_attribute(value));
    }
    for (name, bit) in XML_FLAGS {
        let _ = write!(xml, " {name}=\"{}\"", node.has(*bit));
    }
    let _ = write!(xml, " bounds=\"[{left},{top}][{right},{bottom}]\">");
}

/// Characters XML 1.0 cannot hold at all are dropped, as uiautomator does.
fn escape_attribute(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\n' => escaped.push_str("&#10;"),
            '\r' => escaped.push_str("&#13;"),
            '\t' => escaped.push_str("&#9;"),
            c if (c as u32) < 0x20 || c == '\u{FFFE}' || c == '\u{FFFF}' => {}
            c => escaped.push(c),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::automation::protocol::Window;

    fn node(depth: u32, text: &str, flags: u32) -> Node {
        Node {
            depth,
            class: "android.view.View".into(),
            package: "com.example".into(),
            text: text.into(),
            desc: String::new(),
            resource_id: String::new(),
            bounds: [0, 0, 100, 50],
            flags,
        }
    }

    const SHOWN: u32 = flag::VISIBLE | flag::ENABLED;

    #[test]
    fn nests_nodes_by_depth_and_numbers_siblings() {
        let tree = Tree {
            windows: vec![Window {
                kind: 1,
                active: true,
                nodes: vec![
                    node(0, "root", SHOWN),
                    node(1, "a", SHOWN),
                    node(2, "a1", SHOWN | flag::CLICKABLE),
                    node(1, "b", SHOWN),
                ],
            }],
            truncated: false,
            hidden: 0,
        };
        let xml = tree_to_xml(&tree);
        let body = xml.split("rotation=\"0\">").nth(1).unwrap();
        let shape: String = body
            .split('<')
            .filter_map(|tag| {
                if tag.starts_with("/node") {
                    Some(")".to_string())
                } else {
                    tag.strip_prefix("node index=\"")
                        .map(|rest| format!("({}", &rest[..1]))
                }
            })
            .collect();
        assert_eq!(shape, "(0(0(0))(1))");
        assert!(xml.contains("text=\"a1\" resource-id=\"\" class=\"android.view.View\""));
        assert!(xml.contains("clickable=\"true\""));
        assert!(xml.contains("bounds=\"[0,0][100,50]\""));
        assert!(xml.ends_with("</hierarchy>"));
    }

    #[test]
    fn leaves_out_hidden_subtrees_and_puts_the_top_window_last() {
        let tree = Tree {
            windows: vec![
                Window {
                    kind: 2,
                    active: false,
                    nodes: vec![node(0, "keyboard", SHOWN)],
                },
                Window {
                    kind: 1,
                    active: true,
                    nodes: vec![
                        node(0, "app", SHOWN),
                        node(1, "offscreen", flag::ENABLED),
                        node(2, "inside offscreen", SHOWN),
                        node(1, "shown", SHOWN),
                    ],
                },
            ],
            truncated: false,
            hidden: 0,
        };
        let xml = tree_to_xml(&tree);
        assert!(!xml.contains("offscreen"));
        assert!(xml.contains("shown"));
        assert!(xml.find("app").unwrap() < xml.find("keyboard").unwrap());
    }

    #[test]
    fn escapes_attribute_text() {
        assert_eq!(
            escape_attribute("a<b & \"c\"\nd\u{1}"),
            "a&lt;b &amp; &quot;c&quot;&#10;d"
        );
    }

    #[test]
    fn keeps_a_dumped_hierarchy() {
        let xml = "<?xml version='1.0' ?><hierarchy rotation=\"0\"><node /></hierarchy>\n";
        assert_eq!(layout_from_output(xml.as_bytes()).unwrap(), xml.trim());
    }

    #[test]
    fn rejects_output_without_a_hierarchy() {
        assert!(layout_from_output(b"").is_err());
        assert!(layout_from_output(b"ERROR: could not get idle state.").is_err());
    }
}
