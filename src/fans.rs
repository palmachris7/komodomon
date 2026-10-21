// Read-only fan + temp telemetry, plus the root-only write path.
// Logic from macfan fan.rs/temps.rs/smc.rs.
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

pub struct FanTelemetry {
    smc: Option<Smc>,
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

    pub fn set_target(&mut self, index: usize, rpm: f32) -> Result<String, SmcError> {
        let smc = self.smc.as_ref().ok_or(SmcError::ServiceNotFound)?;
        let fan = self.fans.get(index).ok_or(SmcError::BadData)?.clone();
        let applied = fan::set_target(smc, &fan, rpm)?;
        self.touched = true;
        fan::refresh(smc, &mut self.fans[index]);
        let now = &self.fans[index];
        // Report what the hardware did, not what we asked for.
        Ok(if target_stuck(now, applied) {
            format!("{} → {applied:.0} RPM (manual)", fan.name)
        } else {
            format!(
                "{} did not stick — reads {:.0} RPM {}",
                fan.name,
                now.target,
                Self::mode_str(now)
            )
        })
    }

    pub fn set_auto(&mut self, index: usize) -> Result<String, SmcError> {
        let smc = self.smc.as_ref().ok_or(SmcError::ServiceNotFound)?;
        let fan = self.fans.get(index).ok_or(SmcError::BadData)?.clone();
        fan::set_auto(smc, &fan)?;
        fan::refresh(smc, &mut self.fans[index]);
        // Hand the thermal manager back as soon as nothing is manual any more,
        // instead of waiting for the exit path (macfan's `maybe_release_ftst`).
        if self.fans.iter().all(|f| f.mode != FanMode::Manual) {
            fan::release_manager(smc)?;
        }
        let now = &self.fans[index];
        Ok(if now.mode == FanMode::Auto {
            format!("{} back to auto", fan.name)
        } else {
            format!(
                "{} did not return to auto — reads {}",
                fan.name,
                Self::mode_str(now)
            )
        })
    }

    pub fn set_all_auto(&mut self) -> Result<String, SmcError> {
        let mut stuck = Vec::new();
        for i in 0..self.fans.len() {
            self.set_auto(i)?;
            if self.fans[i].mode != FanMode::Auto {
                stuck.push(self.fans[i].name.clone());
            }
        }
        Ok(if stuck.is_empty() {
            format!("{} fans back to auto", self.fans.len())
        } else {
            format!("still not auto: {}", stuck.join(", "))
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
