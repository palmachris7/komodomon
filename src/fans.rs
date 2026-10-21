// Read-only fan + temp telemetry, plus the root-only write path.
// Logic from macfan fan.rs/temps.rs/smc.rs.
use crate::control::{FanControl, Job};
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
    /// Root-only writer thread; absent when there is nothing we could write.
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
}

impl Drop for FanTelemetry {
    fn drop(&mut self) {
        // Drain the writer first, so the restore below is the last thing that
        // touches the fans instead of racing an in-flight job.
        if let Some(c) = self.control.take() {
            c.shutdown();
        }
        // A panic or a lost terminal skips the ordered shutdown in `app.rs`, so the
        // fans go back to auto here as well. Restoring auto also releases the
        // thermal manager; a bare `Ftst = 0` would leave them spinning at a fixed
        // target with nothing in charge. Skipped entirely for `Q`.
        if self.keep || !self.touched || !crate::smc::is_root() {
            return;
        }
        let _ = self.set_all_auto();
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
        };
        if let Some(smc) = smc {
            let fans = fan::discover(&smc).unwrap_or_default();
            let temps = Temps::discover(&smc);
            t.rpm_hist = vec![Vec::new(); fans.len()];
            t.fans = fans;
            t.temps = Some(temps);
            t.smc = Some(smc);
            t.available = true;
            if crate::smc::is_root() {
                t.control = Some(FanControl::spawn());
            }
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

    /// Fan writes need root; the SMC read path does not.
    pub fn writable(&self) -> bool {
        self.smc.is_some() && crate::smc::is_root()
    }

    /// Ask for a manual target. Returns at once; `drain` collects the outcome,
    /// because freeing the fans can take seconds and must not stall the render.
    pub fn request_target(&mut self, index: usize, rpm: f32) {
        let Some(fan) = self.fans.get(index).cloned() else { return };
        self.touched = true;
        if let Some(c) = &self.control {
            c.send(Job::Target { index, fan, rpm });
        }
    }

    pub fn request_auto(&mut self, index: usize) {
        let Some(fan) = self.fans.get(index).cloned() else { return };
        self.touched = true;
        if let Some(c) = &self.control {
            c.send(Job::Auto { index, fan });
        }
    }

    pub fn request_all_auto(&mut self) {
        self.touched = true;
        if let Some(c) = &self.control {
            c.send(Job::AllAuto {
                fans: self.fans.clone(),
            });
        }
    }

    /// Hand the thermal manager back once nothing reads `MANUAL` any more.
    pub fn request_release(&self) {
        if self.fans.iter().all(|f| f.mode != FanMode::Manual)
            && let Some(c) = &self.control
        {
            c.send(Job::Release);
        }
    }

    /// Apply finished writes and hand back the messages to show.
    pub fn drain(&mut self) -> Vec<String> {
        let Some(c) = &self.control else { return Vec::new() };
        let mut out = Vec::new();
        for reply in c.drain() {
            if let Some(fan) = reply.fan
                && let Some(slot) = self.fans.get_mut(reply.index)
            {
                *slot = fan;
            }
            out.push(reply.msg);
        }
        if !out.is_empty() {
            self.request_release();
        }
        out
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
            if now.mode != FanMode::Auto {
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
