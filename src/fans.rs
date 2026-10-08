// Phase 3: read-only fan + temp telemetry. Logic from macfan
// fan.rs/temps.rs/smc.rs; writes stay disabled until Phase 4.
use crate::fan::{self, Fan};
use crate::smc::Smc;
use crate::temps::Temps;

pub struct FanTelemetry {
    smc: Option<Smc>,
    pub fans: Vec<Fan>,
    pub temps: Option<Temps>,
    pub rpm_hist: Vec<Vec<f32>>,
    pub available: bool,
}

impl FanTelemetry {
    pub fn new() -> Self {
        let smc = Smc::open().ok();
        let mut t = Self { smc: None, fans: Vec::new(), temps: None, rpm_hist: Vec::new(), available: false };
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
}
