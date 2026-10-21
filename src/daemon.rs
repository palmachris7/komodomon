//! Root-side helper: the only process that ever writes to the SMC.
//!
//! The TUI runs as a normal user and starts this with `sudo -n`, so the privilege
//! prompt (Touch ID through `pam_tid`, or the password) happens once, when the user
//! first asks to change a fan — not at launch. Line protocol on stdin/stdout, one
//! command and one reply per line.
use std::io::{BufRead, Write};

use crate::fan::{self, Fan, FanMode};
use crate::fans::{auto_report, target_report};
use crate::smc::Smc;

pub const NOT_PRIVILEGED: &str = "fan changes need sudo (Touch ID) — cancelled";

pub fn run() -> std::io::Result<()> {
    let smc = Smc::open().map_err(|e| {
        std::io::Error::other(format!("fan helper: AppleSMC unavailable: {e}"))
    })?;
    let mut fans = fan::discover(&smc).unwrap_or_default();
    let mut out = std::io::stdout();
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        let cmd = line.trim();
        if cmd.is_empty() {
            continue;
        }
        let reply = exec(&smc, &mut fans, cmd);
        writeln!(out, "{reply}")?;
        out.flush()?;
        if cmd == "Q" {
            break;
        }
    }
    Ok(())
}

/// `<index|-> <mode|-> <actual> <target> <message>`; the message goes last because
/// it is the only field with spaces in it.
fn exec(smc: &Smc, fans: &mut Vec<Fan>, cmd: &str) -> String {
    let mut parts = cmd.split_whitespace();
    let Some(op) = parts.next() else {
        return "- - 0 0 empty command".to_string();
    };
    match op {
        "T" | "A" => {
            let index: usize = match parts.next().and_then(|v| v.parse().ok()) {
                Some(i) => i,
                None => return "- - 0 0 bad index".to_string(),
            };
            let Some(fan) = fans.get(index).cloned() else {
                return format!("- - 0 0 no fan {index}");
            };
            if op == "T" {
                let rpm: f32 = match parts.next().and_then(|v| v.parse().ok()) {
                    Some(v) => v,
                    None => return "- - 0 0 bad rpm".to_string(),
                };
                match fan::set_target(smc, &fan, rpm) {
                    Ok(applied) => {
                        let mut now = fan.clone();
                        fan::refresh(smc, &mut now);
                        fans[index] = now.clone();
                        reply(index, &now, target_report(&fan, applied, &now))
                    }
                    Err(e) => format!("- - 0 0 fan write failed: {e}"),
                }
            } else {
                match fan::set_auto(smc, &fan) {
                    Ok(()) => {
                        let mut now = fan.clone();
                        fan::refresh(smc, &mut now);
                        fans[index] = now.clone();
                        reply(index, &now, auto_report(&fan, &now))
                    }
                    Err(e) => format!("- - 0 0 fan write failed: {e}"),
                }
            }
        }
        "AA" => {
            let mut problems = Vec::new();
            for f in fans.iter() {
                if let Err(e) = fan::set_auto(smc, f) {
                    problems.push(format!("{}: {e}", f.name));
                }
            }
            let mut stuck = Vec::new();
            for i in 0..fans.len() {
                let mut now = fans[i].clone();
                fan::refresh(smc, &mut now);
                fans[i] = now.clone();
                if now.mode != FanMode::Auto {
                    stuck.push(now.name.clone());
                }
            }
            if problems.is_empty() && stuck.is_empty() {
                let _ = fan::release_manager(smc);
            }
            let msg = if !problems.is_empty() {
                format!("fan write failed: {}", problems.join("; "))
            } else if !stuck.is_empty() {
                format!("still not auto: {}", stuck.join(", "))
            } else {
                format!("{} fans back to auto", fans.len())
            };
            format!("- - 0 0 {msg}")
        }
        "R" => {
            let msg = match fan::release_manager(smc) {
                Ok(()) => "thermal manager released".to_string(),
                Err(e) => format!("fan write failed: {e}"),
            };
            format!("- - 0 0 {msg}")
        }
        "Q" => "- - 0 0 bye".to_string(),
        other => format!("- - 0 0 unknown command {other}"),
    }
}

pub(crate) fn reply(index: usize, fan: &Fan, msg: String) -> String {
    let mode = match fan.mode {
        FanMode::Manual => 1,
        FanMode::Auto => 0,
        FanMode::System => 3,
    };
    format!("{index} {mode} {:.0} {:.0} {msg}", fan.actual, fan.target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reply_line_matches_what_the_client_parses() {
        let fan = Fan {
            index: 1,
            name: "Right Fan".into(),
            min: 2317.0,
            max: 7826.0,
            actual: 2410.0,
            target: 2400.0,
            mode: FanMode::Manual,
            md_key: None,
        };
        let line = reply(1, &fan, "Right Fan → 2400 RPM (manual)".into());
        // Pinned by the client's parser; a format change here fails both sides.
        assert_eq!(line, "1 1 2410 2400 Right Fan → 2400 RPM (manual)");
    }
}
