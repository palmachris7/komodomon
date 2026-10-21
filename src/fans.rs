// Read-only fan + temp telemetry. Logic from macfan fan.rs/temps.rs/smc.rs.
// komodomon never writes to the SMC: it shows what the firmware is doing.
use crate::fan::{self, Fan, FanMode};
use crate::smc::Smc;
use crate::temps::Temps;

pub struct FanTelemetry {
    smc: Option<Smc>,
    pub fans: Vec<Fan>,
    pub temps: Option<Temps>,
    pub rpm_hist: Vec<Vec<f32>>,
    pub available: bool,
}

impl Default for FanTelemetry {
    fn default() -> Self {
        Self::new()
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

    /// `Manual` means someone else's tool holds the fan. The firmware's own mode 3
    /// reads as `System` and is the normal automatic state.
    pub fn mode_str(fan: &Fan) -> &'static str {
        match fan.mode {
            FanMode::Manual => "MANUAL",
            FanMode::System => "SYSTEM",
            FanMode::Auto => "AUTO",
        }
    }
}
