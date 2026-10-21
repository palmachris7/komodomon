//! Root-side helper: the only process that ever writes to the SMC.
//!
//! The TUI runs as a normal user and starts this with `sudo -n`, so the privilege
//! prompt (Touch ID through `pam_tid`, or the password) happens once, when the user
//! first asks to change a fan — not at launch. Line protocol on stdin/stdout, one
//! command and one reply per line.
//!
//! Shaped after macfan's `Worker`: the helper remembers what each fan *should* be
//! (`Desired`) and re-asserts it every `REASSERT_EVERY`. Without that pass macOS
//! quietly takes a fan back, the target keeps sitting in `F0Tg` ignored, and the
//! impeller hunts up and down between the firmware's safety loop and nothing.
use std::io::{BufRead, Write};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use crate::fan::{self, Fan, FanMode};
use crate::fans::{auto_report, target_report};
use crate::smc::Smc;

pub const NOT_PRIVILEGED: &str = "fan changes need sudo (Touch ID) — cancelled";

/// macfan re-asserts every 2 s; the same cadence costs nothing and keeps the fans
/// pinned across the system's own mode grabs.
const REASSERT_EVERY: Duration = Duration::from_secs(2);

/// What this helper is trying to hold, per fan. `Untouched` is a fan we never wrote,
/// and nothing on the exit path may stomp on it.
#[derive(Clone, Copy, PartialEq)]
enum Desired {
    Untouched,
    Auto,
    Manual(f32),
}

pub fn run() -> std::io::Result<()> {
    let smc = Smc::open()
        .map_err(|e| std::io::Error::other(format!("fan helper: AppleSMC unavailable: {e}")))?;
    let mut fans = fan::discover(&smc).unwrap_or_default();
    let mut desired = vec![Desired::Untouched; fans.len()];
    // Reading stdin on its own thread is what buys the timeout: a blocked `lines()`
    // could never re-assert, and a command would never interrupt the wait either.
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
        // Dropping `tx` here is the pipe closing: the loop below sees `Disconnected`.
    });
    let mut keep = false;
    let mut out = std::io::stdout();
    loop {
        let line = match rx.recv_timeout(REASSERT_EVERY) {
            Ok(line) => line,
            Err(RecvTimeoutError::Timeout) => {
                if let Some(reply) = reassert(&smc, &mut fans, &mut desired) {
                    writeln!(out, "{reply}")?;
                    out.flush()?;
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let cmd = line.trim();
        if cmd.is_empty() {
            continue;
        }
        let reply = exec(&smc, &mut fans, &mut desired, cmd);
        writeln!(out, "{reply}")?;
        out.flush()?;
        if cmd == "K" {
            keep = true;
        }
        if cmd == "Q" {
            break;
        }
    }
    // Ending here covers every normal way out: `Q`, and the pipe closing when the TUI
    // dies. Holding `Ftst` with nobody asserting a target is the hunting state.
    if should_release(fan::holds_manager(), keep) {
        let _ = fan::release_manager(&smc);
    }
    Ok(())
}

/// macfan's rule, minus the retry loop it needs for Intel: hand the manager back on
/// every exit except an explicit keep.
fn should_release(held: bool, keep: bool) -> bool {
    held && !keep
}

/// What the re-assert pass should do with one fan, given what it holds and what the
/// hardware reports. Pure, so the decision is testable without an SMC.
#[derive(Debug, PartialEq)]
enum Action {
    Nothing,
    Reengage(f32),
    BackToAuto,
}

fn action_for(want: Desired, hardware: FanMode) -> Action {
    match (want, hardware) {
        (Desired::Untouched, _) => Action::Nothing,
        (Desired::Manual(_), FanMode::Manual) => Action::Nothing,
        (Desired::Manual(rpm), _) => Action::Reengage(rpm),
        (Desired::Auto, FanMode::Manual) => Action::BackToAuto,
        (Desired::Auto, _) => Action::Nothing,
    }
}

/// Put back anything the system reclaimed. Returns a reply line only when something
/// actually moved, so a quiet machine stays quiet.
fn reassert(smc: &Smc, fans: &mut [Fan], desired: &[Desired]) -> Option<String> {
    let mut msgs = Vec::new();
    for (i, want) in desired.iter().enumerate() {
        let Some(fan) = fans.get_mut(i) else { break };
        fan::refresh(smc, fan);
        match action_for(*want, fan.mode) {
            Action::Nothing => {}
            Action::Reengage(rpm) => {
                msgs.push(format!(
                    "system reclaimed {} — re-engaging manual control",
                    fan.name
                ));
                if let Err(e) = fan::set_target(smc, fan, rpm) {
                    msgs.push(format!("{}: {e}", fan.name));
                }
                fan::refresh(smc, fan);
            }
            Action::BackToAuto => {
                if fan::set_auto(smc, fan).is_ok() {
                    msgs.push(format!("{} back to auto", fan.name));
                }
                fan::refresh(smc, fan);
            }
        }
    }
    maybe_release(smc, fans, desired);
    if msgs.is_empty() {
        return None;
    }
    Some(format!("- - 0 0 {}", msgs.join("; ")))
}

/// macfan's `maybe_release_ftst`: once nothing is manual any more, the manager gets
/// the fans back. Leaving `Ftst` set with no target is worse than in auto.
fn maybe_release(smc: &Smc, fans: &[Fan], desired: &[Desired]) {
    if !fan::holds_manager() {
        return;
    }
    let wanted = desired.iter().any(|d| matches!(d, Desired::Manual(_)));
    let hardware = fans.iter().any(|f| f.mode == FanMode::Manual);
    if !wanted && !hardware {
        let _ = fan::release_manager(smc);
    }
}

/// `<index|-> <mode|-> <actual> <target> <message>`; the message goes last because
/// it is the only field with spaces in it.
fn exec(smc: &Smc, fans: &mut [Fan], desired: &mut [Desired], cmd: &str) -> String {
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
                        desired[index] = Desired::Manual(applied);
                        let msg = target_report(&fan, applied, &now);
                        reply(index, &now, msg)
                    }
                    Err(e) => format!("- - 0 0 fan write failed: {e}"),
                }
            } else {
                match fan::set_auto(smc, &fan) {
                    Ok(()) => {
                        let mut now = fan.clone();
                        fan::refresh(smc, &mut now);
                        fans[index] = now.clone();
                        desired[index] = Desired::Auto;
                        let msg = auto_report(&fan, &now);
                        reply(index, &now, msg)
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
            for i in 0..fans.len() {
                let mut now = fans[i].clone();
                fan::refresh(smc, &mut now);
                fans[i] = now;
                desired[i] = Desired::Auto;
            }
            let stuck: Vec<&str> = fans
                .iter()
                .filter(|f| f.mode == FanMode::Manual)
                .map(|f| f.name.as_str())
                .collect();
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
        "K" => "- - 0 0 keeping manual fan targets".to_string(),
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
    fn the_manager_is_handed_back_on_every_exit_but_keep() {
        assert!(should_release(true, false));
        assert!(!should_release(false, false));
        assert!(!should_release(true, true));
        assert!(!should_release(false, true));
    }

    #[test]
    fn reassert_only_fights_for_fans_it_was_told_about() {
        use Action::*;
        // A fan we never wrote stays where it is, whatever the hardware says.
        assert_eq!(action_for(Desired::Untouched, FanMode::System), Nothing);
        // Holding manual and the hardware agrees: nothing to do, no write storm.
        assert_eq!(action_for(Desired::Manual(2400.0), FanMode::Manual), Nothing);
        // The system took it back: re-engage at the remembered setpoint.
        assert_eq!(
            action_for(Desired::Manual(2400.0), FanMode::System),
            Reengage(2400.0)
        );
        assert_eq!(
            action_for(Desired::Manual(2400.0), FanMode::Auto),
            Reengage(2400.0)
        );
        // Asked for auto and it is manual, or already auto: only the first acts.
        assert_eq!(action_for(Desired::Auto, FanMode::Manual), Action::BackToAuto);
        assert_eq!(action_for(Desired::Auto, FanMode::Auto), Nothing);
    }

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
