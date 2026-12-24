// Read-only fan + temp telemetry. Logic from macfan fan.rs/temps.rs/smc.rs.
// komodomon never writes to the SMC: it shows what the firmware is doing.
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use crate::sys::fans::{self, Fan, FanMode};
use crate::sys::smc::Smc;
use crate::sys::temps::Temps;

struct FanSnapshot {
    available: bool,
    fans: Vec<Fan>,
    temps: Option<Temps>,
    cpu_power_smc: Option<f32>,
    sys_power_smc: Option<f32>,
}

pub struct FanTelemetry {
    smc: Option<Smc>,
    pub fans: Vec<Fan>,
    pub temps: Option<Temps>,
    pub rpm_hist: Vec<Vec<f32>>,
    /// Fallback CPU package power from SMC (`PZC0`, Watts) when IOReport
    /// leaves CPU Energy at 0.00 W (common on M4 without sudo powermetrics).
    pub cpu_power_smc: Option<f32>,
    /// System total power from SMC (`PSTR`, Watts), unified in the single SMC reader.
    pub sys_power_smc: Option<f32>,
    pub cpu_power_hist: Vec<f32>,
    pub available: bool,
    last_temps: Instant,
    rx: Option<mpsc::Receiver<FanSnapshot>>,
    running: Option<Arc<AtomicBool>>,
    interval_ms: Option<Arc<AtomicU64>>,
}

fn read_cpu_power_smc(smc: &Smc) -> Option<f32> {
    smc.read("PZC0")
        .ok()
        .and_then(|v| v.as_f32())
        .filter(|w| w.is_finite() && (0.0..=200.0).contains(w))
}

fn read_sys_power_smc(smc: &Smc) -> Option<f32> {
    smc.read("PSTR")
        .ok()
        .and_then(|v| v.as_f32())
        .filter(|w| w.is_finite() && (0.0..=300.0).contains(w))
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
            cpu_power_smc: None,
            sys_power_smc: None,
            cpu_power_hist: Vec::new(),
            available: false,
            last_temps: Instant::now(),
            rx: None,
            running: None,
            interval_ms: None,
        };
        if let Some(smc) = smc {
            let fans = fans::discover(&smc).unwrap_or_default();
            let temps = Temps::discover(&smc);
            t.cpu_power_smc = read_cpu_power_smc(&smc);
            t.sys_power_smc = read_sys_power_smc(&smc);
            t.rpm_hist = vec![Vec::new(); fans.len()];
            t.fans = fans;
            t.temps = Some(temps);
            t.smc = Some(smc);
            t.available = true;
        }
        t
    }

    /// Background SMC poller so the UI thread never blocks on ~200+ sensor reads.
    pub fn spawn(interval_ms: u64) -> Self {
        let running = Arc::new(AtomicBool::new(true));
        let rc = running.clone();
        let interval = Arc::new(AtomicU64::new(interval_ms.max(250)));
        let ic = interval.clone();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut inner = FanTelemetry::new();
            let send = |inner: &FanTelemetry| {
                tx.send(FanSnapshot {
                    available: inner.available,
                    fans: inner.fans.clone(),
                    temps: inner.temps.clone(),
                    cpu_power_smc: inner.cpu_power_smc,
                    sys_power_smc: inner.sys_power_smc,
                })
                .is_ok()
            };
            if !send(&inner) {
                return;
            }
            while rc.load(Ordering::Relaxed) {
                let sleep_ms = ic.load(Ordering::Relaxed).max(250);
                let mut waited = 0u64;
                while waited < sleep_ms && rc.load(Ordering::Relaxed) {
                    let step = (sleep_ms - waited).min(100);
                    thread::sleep(Duration::from_millis(step));
                    waited += step;
                }
                if !rc.load(Ordering::Relaxed) {
                    break;
                }
                inner.poll_sync();
                if !send(&inner) {
                    break;
                }
            }
        });
        Self {
            smc: None,
            fans: Vec::new(),
            temps: None,
            rpm_hist: Vec::new(),
            cpu_power_smc: None,
            sys_power_smc: None,
            cpu_power_hist: Vec::new(),
            available: false,
            last_temps: Instant::now(),
            rx: Some(rx),
            running: Some(running),
            interval_ms: Some(interval),
        }
    }

    pub fn set_interval(&self, ms: u64) {
        if let Some(interval) = &self.interval_ms {
            interval.store(ms.max(250), Ordering::Relaxed);
        }
    }

    pub fn stop(&self) {
        if let Some(running) = &self.running {
            running.store(false, Ordering::Relaxed);
        }
    }

    fn poll_sync(&mut self) {
        let Some(smc) = &self.smc else { return };
        for fan in &mut self.fans {
            fans::refresh(smc, fan);
        }
        if self.last_temps.elapsed() >= Duration::from_secs(5) {
            if let Some(temps) = self.temps.as_mut() {
                temps.refresh(smc);
            }
            self.last_temps = Instant::now();
        }
        self.cpu_power_smc = read_cpu_power_smc(smc);
        self.sys_power_smc = read_sys_power_smc(smc);
    }

    pub fn poll(&mut self) {
        if let Some(rx) = &self.rx {
            while let Ok(snap) = rx.try_recv() {
                self.available = snap.available;
                if self.rpm_hist.len() != snap.fans.len() {
                    self.rpm_hist = vec![Vec::new(); snap.fans.len()];
                }
                for (i, fan) in snap.fans.iter().enumerate() {
                    if let Some(hist) = self.rpm_hist.get_mut(i) {
                        hist.push(fan.actual);
                        if hist.len() > 240 {
                            hist.remove(0);
                        }
                    }
                }
                if let Some(w) = snap.cpu_power_smc {
                    self.cpu_power_hist.push(w);
                    if self.cpu_power_hist.len() > 256 {
                        self.cpu_power_hist.remove(0);
                    }
                }
                self.fans = snap.fans;
                self.temps = snap.temps;
                self.cpu_power_smc = snap.cpu_power_smc;
                self.sys_power_smc = snap.sys_power_smc;
            }
            return;
        }
        self.poll_sync();
        for (i, fan) in self.fans.iter().enumerate() {
            if let Some(hist) = self.rpm_hist.get_mut(i) {
                hist.push(fan.actual);
                if hist.len() > 240 {
                    hist.remove(0);
                }
            }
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
