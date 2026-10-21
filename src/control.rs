//! Client side of the fan helper (`daemon.rs`), which owns the SMC write path.
//!
//! Writes never happen in this process: a job is a line on the helper's stdin and
//! the answer comes back on its stdout. A reader thread keeps that async, so the
//! UI sends and drains instead of waiting for the unlock to finish.
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread::JoinHandle;

use crate::fan::FanMode;

pub struct Reply {
    pub index: Option<usize>,
    pub mode: Option<FanMode>,
    pub actual: f32,
    pub target: f32,
    pub msg: String,
}

pub struct FanControl {
    child: Child,
    stdin: ChildStdin,
    replies: Receiver<Reply>,
    reader: Option<JoinHandle<()>>,
}

impl FanControl {
    /// Start the helper as root. `sudo -n` never prompts: the password or Touch ID
    /// has already been collected by the caller, so this either connects or fails.
    pub fn connect() -> Option<Self> {
        let exe = std::env::current_exe().ok()?;
        let mut child = Command::new("sudo")
            .arg("-n")
            .arg(exe)
            .arg("--fan-daemon")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let stdin = child.stdin.take()?;
        let stdout = child.stdout.take()?;
        let (tx, replies) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if let Some(reply) = parse(&line) {
                    if tx.send(reply).is_err() {
                        break;
                    }
                }
            }
        });
        Some(Self {
            child,
            stdin,
            replies,
            reader: Some(reader),
        })
    }

    pub fn send(&mut self, cmd: &str) {
        // A dead helper is reported by the missing reply, not by a panic here.
        let _ = writeln!(self.stdin, "{cmd}");
        let _ = self.stdin.flush();
    }

    pub fn drain(&self) -> Vec<Reply> {
        self.replies.try_iter().collect()
    }

    /// Send every fan back to auto, then stop the helper.
    pub fn restore_and_shutdown(mut self) {
        let _ = writeln!(self.stdin, "AA");
        let _ = self.stdin.flush();
        self.shutdown();
    }

    /// Stop the helper, keeping the manual targets and the held thermal manager.
    pub fn shutdown_keep(mut self) {
        let _ = writeln!(self.stdin, "K");
        let _ = self.stdin.flush();
        self.shutdown();
    }

    /// Tell the helper to stop, then wait for it.
    pub fn shutdown(mut self) {
        let _ = writeln!(self.stdin, "Q");
        let _ = self.stdin.flush();
        if let Some(handle) = self.reader.take() {
            let _ = handle.join();
        }
        let _ = self.child.wait();
    }
}

pub(crate) fn parse(line: &str) -> Option<Reply> {
    // `<index|-> <mode|-> <actual> <target> <message>`
    let mut parts = line.splitn(5, ' ');
    let index = match parts.next()? {
        "-" => None,
        v => Some(v.parse().ok()?),
    };
    let mode = match parts.next()? {
        "-" => None,
        v => Some(match v {
            "1" => FanMode::Manual,
            "0" => FanMode::Auto,
            _ => FanMode::System,
        }),
    };
    let actual = parts.next()?.parse().ok()?;
    let target = parts.next()?.parse().ok()?;
    let msg = parts.next().unwrap_or_default().to_string();
    Some(Reply {
        index,
        mode,
        actual,
        target,
        msg,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_carries_what_the_hardware_read_back() {
        let r = parse("0 1 4120 4120 Left Fan -> 4120 RPM (manual)").unwrap();
        assert_eq!(r.index, Some(0));
        assert!(matches!(r.mode, Some(FanMode::Manual)));
        assert_eq!(r.actual, 4120.0);
        assert_eq!(r.target, 4120.0);
        assert_eq!(r.msg, "Left Fan -> 4120 RPM (manual)");
    }

    #[test]
    fn the_client_reads_what_the_helper_writes() {
        use crate::fan::Fan;
        let fan = Fan {
            index: 0,
            name: "Left Fan".into(),
            min: 2317.0,
            max: 7826.0,
            actual: 4120.0,
            target: 4120.0,
            mode: FanMode::Manual,
            md_key: None,
        };
        let line = crate::daemon::reply(0, &fan, "ok".into());
        let r = parse(&line).expect("the helper line must parse");
        assert_eq!(r.index, Some(0));
        assert!(matches!(r.mode, Some(FanMode::Manual)));
        assert_eq!(r.actual, 4120.0);
        assert_eq!(r.target, 4120.0);
        assert_eq!(r.msg, "ok");
    }

    #[test]
    fn a_reply_without_a_fan_still_reports_its_message() {
        let r = parse("- - 0 0 2 fans back to auto").unwrap();
        assert_eq!(r.index, None);
        assert!(r.mode.is_none());
        assert_eq!(r.msg, "2 fans back to auto");
    }
}
