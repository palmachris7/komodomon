// Read-only fan + temp telemetry, plus the root-only write path.
// Logic from macfan fan.rs/temps.rs/smc.rs.
use crate::control::{FanControl, Reply};
use crate::fan::{self, Fan, FanMode};
use crate::smc::{Smc, SmcError};
use crate::temps::Temps;

/// Read-back tolerance for `F0Tg`, the same 25 RPM macfan uses. The fan itself
/// ramps slowly, so only the setpoint and the mode are judged, never `Ac`.
const TG_TOLERANCE: f32 = 25.0;

/// Did the hardware actually take the setpoint we wrote?
fn target_stuck(fan: &Fan, applied: f32) -> bool {
    fan.mode == FanMode::Manual && (fan.target - applied).abs() <= TG_TOLERANCE
}

/// Report what the hardware did, not what we asked for.
pub fn target_report(fan: &Fan, applied: f32, now: &Fan) -> String {
    if target_stuck(now, applied) {
        format!("{} → {applied:.0} RPM (manual)", fan.name)
    } else {
        format!(
            "{} did not stick — reads {:.0} RPM {}",
            fan.name,
            now.target,
            FanTelemetry::mode_str(now)
        )
    }
}

pub fn auto_report(fan: &Fan, now: &Fan) -> String {
    if now.mode == FanMode::Auto {
        format!("{} back to auto", fan.name)
    } else {
        format!(
            "{} did not return to auto — reads {}",
            fan.name,
            FanTelemetry::mode_str(now)
        )
    }
}

pub struct FanTelemetry {
    smc: Option<Smc>,
    /// Root helper process that owns the write path; absent until the user
    /// authorizes, and absent for good if they refuse.
    control: Option<FanControl>,
    pub fans: Vec<Fan>,
    pub temps: Option<Temps>,
    pub rpm_hist: Vec<Vec<f32>>,
    pub available: bool,
    /// `Q`: the user wants their manual target to outlive this process.
    pub keep: bool,
    /// Have we written anything at all? Nothing to undo otherwise, and another
    /// fan app holding manual mode is not ours to stomp on exit.
    touched: bool,
    /// Messages from finished writes, waiting to be shown.
    pending_msg: Vec<String>,
}

/// Only `Manual` means the restore failed. `System` (mode 3) is the firmware's own
/// automatic mode and `Auto` (0) is latitude control: both are the manager back in
/// charge. macfan draws the line in the same place, and counting `System` as a
/// failure kept `Ftst` held forever.
fn still_manual(mode: FanMode) -> bool {
    mode == FanMode::Manual
}

impl Drop for FanTelemetry {
    fn drop(&mut self) {
        if !self.touched {
            return;
        }
        // A panic or a lost terminal skips the ordered shutdown in `app.rs`, so the
        // fans go back to auto here as well. Restoring auto also releases the
        // thermal manager; a bare `Ftst = 0` would leave them spinning at a fixed
        // target with nothing in charge. `keep` is the one deliberate exception, and
        // it has to be announced, otherwise the helper hands the manager back.
        if let Some(control) = self.control.take() {
            if self.keep {
                control.shutdown_keep();
            } else {
                control.restore_and_shutdown();
            }
        } else if !self.keep && crate::smc::is_root() {
            let _ = self.set_all_auto();
        }
    }
}

impl FanTelemetry {
    pub fn new() -> Self {
        let smc = Smc::open().ok();
        let mut t = Self {
            smc: None,
            control: None,
            fans: Vec::new(),
            temps: None,
            rpm_hist: Vec::new(),
            available: false,
            keep: false,
            touched: false,
            pending_msg: Vec::new(),
        };
        if let Some(smc) = smc {
            let fans = fan::discover(&smc).unwrap_or_default();
            let temps = Temps::discover(&smc);
            t.rpm_hist = vec![Vec::new(); fans.len()];
            t.fans = fans;
            t.temps = Some(temps);
            t.smc = Some(smc);
            t.available = true;
        }
        t
    }

    pub fn poll(&mut self) {
        let Some(smc) = &self.smc else { return };
        for (i, fan) in self.fans.iter_mut().enumerate() {
            fan::refresh(smc, fan);
            if let Some(hist) = self.rpm_hist.get_mut(i) {
                hist.push(fan.actual);
                if hist.len() > 240 {
                    hist.remove(0);
                }
            }
        }
        if let (Some(temps), Some(smc)) = (self.temps.as_mut(), self.smc.as_ref()) {
            temps.refresh(smc);
        }
    }

    pub fn mode_str(fan: &Fan) -> &'static str {
        match fan.mode {
            fan::FanMode::Manual => "MANUAL",
            fan::FanMode::System => "SYSTEM",
            fan::FanMode::Auto => "AUTO",
        }
    }

    /// Can a fan change go through right now? Either the helper is up, or this
    /// process is already root and can write directly.
    pub fn ready(&self) -> bool {
        self.smc.is_some() && self.control.is_some()
    }

    /// Start the root helper after the caller has collected privileges. Returns
    /// false when `sudo -n` refused, which means the authorization did not take.
    pub fn connect(&mut self) -> bool {
        if self.control.is_none() {
            self.control = FanControl::connect();
        }
        self.control.is_some()
    }

    /// Ask for a manual target. Returns at once; `drain` collects the outcome,
    /// because freeing the fans can take seconds and must not stall the render.
    pub fn request_target(&mut self, index: usize, rpm: f32) {
        self.touched = true;
        self.send(&format!("T {index} {rpm:.0}"));
    }

    pub fn request_auto(&mut self, index: usize) {
        self.touched = true;
        self.send(&format!("A {index}"));
    }

    pub fn request_all_auto(&mut self) {
        self.touched = true;
        self.send("AA");
    }

    fn send(&mut self, cmd: &str) {
        match &mut self.control {
            Some(control) => control.send(cmd),
            None => self.pending_msg.push(crate::daemon::NOT_PRIVILEGED.into()),
        }
    }

    /// Hand the thermal manager back once nothing reads `MANUAL` any more.
    pub fn request_release(&mut self) {
        if self.fans.iter().all(|f| f.mode != FanMode::Manual)
            && let Some(control) = &mut self.control
        {
            control.send("R");
        }
    }

    /// Apply finished writes and hand back the messages to show.
    pub fn drain(&mut self) -> Vec<String> {
        let replies: Vec<Reply> = match &self.control {
            Some(control) => control.drain(),
            None => Vec::new(),
        };
        for reply in replies {
            self.apply(reply);
        }
        let out = std::mem::take(&mut self.pending_msg);
        if !out.is_empty() {
            self.request_release();
        }
        out
    }

    fn apply(&mut self, reply: Reply) {
        if let Some(index) = reply.index
            && let Some(fan) = self.fans.get_mut(index)
        {
            fan.actual = reply.actual;
            fan.target = reply.target;
            if let Some(mode) = reply.mode {
                fan.mode = mode;
            }
        }
        self.pending_msg.push(reply.msg);
    }

    /// Synchronous, because the exit path and `--fan-auto` have nothing to render
    /// and must be finished before the process goes away.
    pub fn set_all_auto(&mut self) -> Result<String, SmcError> {
        let smc = self.smc.as_ref().ok_or(SmcError::ServiceNotFound)?;
        let mut problems = Vec::new();
        for f in &self.fans {
            if let Err(e) = fan::set_auto(smc, f) {
                problems.push(format!("{}: {e}", f.name));
            }
        }
        let mut stuck = Vec::new();
        for f in &self.fans {
            let mut now = f.clone();
            fan::refresh(smc, &mut now);
            if still_manual(now.mode) {
                stuck.push(f.name.clone());
            }
        }
        if problems.is_empty() && stuck.is_empty() {
            fan::release_manager(smc)?;
        }
        Ok(if !problems.is_empty() {
            format!("fan write failed: {}", problems.join("; "))
        } else if !stuck.is_empty() {
            format!("still not auto: {}", stuck.join(", "))
        } else {
            format!("{} fans back to auto", self.fans.len())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fan(mode: FanMode, target: f32) -> Fan {
        Fan {
            index: 0,
            name: "Left Fan".into(),
            min: 2317.0,
            max: 7826.0,
            actual: 2400.0,
            target,
            mode,
            md_key: None,
        }
    }

    #[test]
    fn only_manual_counts_as_a_failed_restore() {
        assert!(still_manual(FanMode::Manual));
        assert!(!still_manual(FanMode::Auto));
        // The one that kept `Ftst` held: mode 3 is the firmware's automatic mode.
        assert!(!still_manual(FanMode::System));
    }

    #[test]
    fn read_back_accepts_the_setpoint_within_tolerance_only() {
        assert!(target_stuck(&fan(FanMode::Manual, 2400.0), 2400.0));
        assert!(target_stuck(&fan(FanMode::Manual, 2380.0), 2400.0));
        assert!(!target_stuck(&fan(FanMode::Manual, 2300.0), 2400.0));
    }

    #[test]
    fn read_back_rejects_a_target_the_system_reclaimed() {
        assert!(!target_stuck(&fan(FanMode::Auto, 2400.0), 2400.0));
        assert!(!target_stuck(&fan(FanMode::System, 2400.0), 2400.0));
    }
}
