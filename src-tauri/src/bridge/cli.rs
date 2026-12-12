//! `zesp-connect cli <operation> [json args] [--device SERIAL] [--out FILE]`: one operation per run,
//! for shell scripts, other languages, and agents without MCP. Prints the reply; errors go to
//! stderr with exit code 1.

use std::io::Write;

use base64::Engine;
use serde_json::Value;

use crate::bridge::{mcp, Relay};
use crate::services::automation::api::{Call, Reply};

const USAGE: &str = "Usage: zesp-connect cli <operation> [json args] [--device SERIAL] [--out FILE]

Examples:
  zesp-connect cli snapshot
  zesp-connect cli tap '{\"target\":\"@e5\"}'
  zesp-connect cli scroll '{\"direction\":\"down\",\"until\":{\"text\":\"About phone\"}}'
  zesp-connect cli screenshot --out screen.jpg

Operations:";
const DEFAULT_IMAGE: &str = "screenshot.jpg";

pub fn main(args: &[String]) -> i32 {
    attach_console();
    let parsed = match parse(args) {
        Ok(Some(parsed)) => parsed,
        Ok(None) => {
            println!("{}", usage());
            return 0;
        }
        Err(message) => {
            eprintln!("{message}\n\n{}", usage());
            return 2;
        }
    };
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("{error}");
            return 1;
        }
    };
    match runtime.block_on(Relay::default().call(&parsed.call)) {
        Ok(Reply::Image { data, .. }) => save_image(&data, &parsed.out),
        Ok(reply @ Reply::Error { .. }) => {
            eprintln!("{}", reply.describe());
            1
        }
        Ok(reply) => {
            println!("{}", reply.describe());
            0
        }
        Err(message) => {
            eprintln!("{message}");
            1
        }
    }
}

#[derive(Debug, PartialEq)]
struct Parsed {
    call: Call,
    out: String,
}

/// `None` asks for help.
fn parse(args: &[String]) -> Result<Option<Parsed>, String> {
    let mut op = None;
    let mut json = None;
    let mut device = None;
    let mut out = DEFAULT_IMAGE.to_string();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "help" | "-h" | "--help" => return Ok(None),
            "--device" => device = Some(rest.next().ok_or("--device needs a serial")?.clone()),
            "--out" => out = rest.next().ok_or("--out needs a file")?.clone(),
            _ if op.is_none() => op = Some(arg.clone()),
            _ if json.is_none() => json = Some(arg.clone()),
            _ => return Err(format!("Unexpected argument {arg:?}")),
        }
    }
    let Some(op) = op else {
        return Ok(None);
    };
    let args = match json {
        Some(text) => match serde_json::from_str::<Value>(&text) {
            Ok(value @ Value::Object(_)) => value,
            _ => return Err(format!("Arguments must be a JSON object, got {text}")),
        },
        None => Value::Null,
    };
    Ok(Some(Parsed {
        call: Call { op, device, args },
        out,
    }))
}

fn usage() -> String {
    let mut text = USAGE.to_string();
    for tool in mcp::tools() {
        let description = tool.description.as_deref().unwrap_or_default();
        text.push_str(&format!("\n  {:<13} {description}", tool.name));
    }
    text
}

fn save_image(data: &str, path: &str) -> i32 {
    let saved = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|error| error.to_string())
        .and_then(|bytes| std::fs::write(path, bytes).map_err(|error| error.to_string()));
    match saved {
        Ok(()) => {
            println!("saved {path}");
            let _ = std::io::stdout().flush();
            0
        }
        Err(error) => {
            eprintln!("Could not save {path}: {error}");
            1
        }
    }
}

/// Release builds on Windows have no console of their own, so output would vanish when run from a
/// terminal. Output piped by another program already has somewhere to go.
fn attach_console() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| arg.to_string()).collect()
    }

    #[test]
    fn reads_operation_args_device_and_output() {
        let parsed = parse(&strings(&[
            "tap",
            r#"{"target":"@e5"}"#,
            "--device",
            "R58M",
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(parsed.call.op, "tap");
        assert_eq!(parsed.call.device.as_deref(), Some("R58M"));
        assert_eq!(parsed.call.args["target"], "@e5");
        assert_eq!(parsed.out, DEFAULT_IMAGE);

        let shot = parse(&strings(&["screenshot", "--out", "a.jpg"]))
            .unwrap()
            .unwrap();
        assert!(shot.call.args.is_null());
        assert_eq!(shot.out, "a.jpg");
    }

    #[test]
    fn asks_for_help_or_refuses_bad_input() {
        assert_eq!(parse(&[]).unwrap(), None);
        assert_eq!(parse(&strings(&["help"])).unwrap(), None);
        assert!(parse(&strings(&["tap", "[1,2]"])).is_err());
        assert!(parse(&strings(&["tap", "{}", "extra"])).is_err());
        assert!(parse(&strings(&["snapshot", "--device"])).is_err());
    }
}
