//! Who holds the device's single UiAutomation connection, read from `ps`.

use crate::services::automation::protocol::AGENT_CLASS;

/// Toybox `ps` (Android 8+) takes columns; Android 7's toolbox `ps` takes none, hence the fallback.
pub const PS_COMMAND: &str = "ps -A -o PID,USER,ARGS 2>/dev/null || ps";
/// Command-line fragments of processes known to keep a UiAutomation connection open.
const MARKERS: &[&str] = &["uiautomator", AGENT_CLASS, "appium"];
const SHELL_USER: &str = "shell";
/// `adb shell <command>` runs the command under `sh -c`; the real holder is listed on its own line.
const SHELL_WRAPPERS: &[&str] = &["sh -c ", "/system/bin/sh -c "];
const MAX_COMMAND_CHARS: usize = 80;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Holder {
    pub pid: u32,
    pub user: String,
    pub command: String,
}

impl Holder {
    /// adb runs as the shell user, so it can only end shell-user processes.
    pub fn killable(&self) -> bool {
        self.user == SHELL_USER
    }

    /// A phone agent left behind by an earlier run of Zesp Connect.
    pub fn is_our_agent(&self) -> bool {
        self.command.contains(AGENT_CLASS)
    }

    fn label(&self) -> String {
        let command: String = self.command.chars().take(MAX_COMMAND_CHARS).collect();
        format!("{command} (pid {})", self.pid)
    }
}

/// Processes that likely hold UiAutomation, from either `ps` format. The last column is the full
/// command line (`ARGS`) or just the process name (`NAME`, toolbox).
pub fn parse_holders(ps: &str) -> Vec<Holder> {
    let mut lines = ps.lines();
    let Some(header) = lines.next() else {
        return Vec::new();
    };
    let columns: Vec<&str> = header.split_whitespace().collect();
    let column = |name: &str| columns.iter().position(|c| *c == name);
    let (Some(pid_at), Some(user_at)) = (column("PID"), column("USER")) else {
        return Vec::new();
    };
    let args_at = column("ARGS");

    lines
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() < columns.len() {
                return None;
            }
            let command = match args_at {
                Some(at) => fields[at..].join(" "),
                None => fields.last()?.to_string(),
            };
            let wrapper = SHELL_WRAPPERS.iter().any(|w| command.starts_with(w));
            if wrapper || !MARKERS.iter().any(|marker| command.contains(marker)) {
                return None;
            }
            Some(Holder {
                pid: fields[pid_at].parse().ok()?,
                user: fields[user_at].to_string(),
                command,
            })
        })
        .collect()
}

pub fn kill_command(pids: &[u32]) -> String {
    let pids: Vec<String> = pids.iter().map(u32::to_string).collect();
    format!("kill {}", pids.join(" "))
}

/// The message shown when the agent cannot connect because the connection is taken.
pub fn describe(holders: &[Holder]) -> String {
    let lead = "Another tool is using the phone's UI automation connection";
    if holders.is_empty() {
        return format!("{lead}. Close it, or release it from Zesp Connect.");
    }
    let names: Vec<String> = holders.iter().map(Holder::label).collect();
    format!(
        "{lead}: {}. Release it to let Zesp Connect read the screen.",
        names.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOYBOX: &str = "  PID USER         ARGS
    1 root         init second_stage
 4120 shell        app_process /system/bin com.android.commands.uiautomator.Launcher dump
 4188 shell        app_process / com.genymobile.scrcpy.Server 3.1 scid=1
 4201 u0_a210      io.appium.uiautomator2.server
 4300 shell        sh -c CLASSPATH=/data/local/tmp/zesp-agent-1.jar app_process / com.zesp.agent.Main zesp-agent-1 token 1
 4302 shell        app_process / com.zesp.agent.Main zesp-agent-1 token 1
";

    #[test]
    fn finds_automation_holders_but_not_scrcpy() {
        let holders = parse_holders(TOYBOX);
        let pids: Vec<u32> = holders.iter().map(|h| h.pid).collect();
        assert_eq!(pids, vec![4120, 4201, 4302]);

        assert!(holders[0].killable());
        assert!(
            !holders[1].killable(),
            "app processes cannot be ended from adb"
        );
        assert!(holders[2].is_our_agent());
        assert!(!holders[0].is_our_agent());
    }

    #[test]
    fn reads_the_old_toolbox_format() {
        let toolbox = "USER     PID   PPID  VSIZE  RSS     WCHAN    PC        NAME
root      1     0     8944   1012  SyS_epoll_ 00000000 S /init
shell     2930  2925  1234   456   ffffffff 00000000 S uiautomator
";
        let holders = parse_holders(toolbox);
        assert_eq!(
            holders,
            vec![Holder {
                pid: 2930,
                user: "shell".into(),
                command: "uiautomator".into()
            }]
        );
    }

    #[test]
    fn ignores_output_without_a_header() {
        assert!(parse_holders("").is_empty());
        assert!(parse_holders("/system/bin/sh: ps: not found").is_empty());
    }

    #[test]
    fn describes_holders_and_builds_the_kill_command() {
        let holders = parse_holders(TOYBOX);
        let message = describe(&holders[..1]);
        assert!(message.contains("uiautomator.Launcher dump (pid 4120)"));
        assert!(describe(&[]).contains("Close it"));
        assert_eq!(kill_command(&[4120, 4302]), "kill 4120 4302");
    }
}
