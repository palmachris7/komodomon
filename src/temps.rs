use crate::smc::Smc;

#[derive(Clone)]
pub struct Temps {
    keys: Vec<String>,
    pub avg: f32,
    pub cpu_avg: f32,
    pub gpu_avg: f32,
    pub hottest: Option<(String, f32)>,
}

fn plausible(t: f32) -> bool {
    (15.0..=115.0).contains(&t)
}

impl Temps {
    pub fn discover(smc: &Smc) -> Temps {
        let mut keys = Vec::new();
        if let Ok(count) = smc.key_count() {
            for i in 0..count {
                let Ok(k) = smc.key_at(i) else { continue };
                if !k.starts_with('T') {
                    continue;
                }
                let Ok(v) = smc.read(&k) else { continue };
                if matches!(v.type_str().as_str(), "flt " | "sp78")
                    && v.as_f32().is_some_and(plausible)
                {
                    keys.push(k);
                }
            }
        }
        let mut temps = Temps {
            keys,
            avg: 0.0,
            cpu_avg: 0.0,
            gpu_avg: 0.0,
            hottest: None,
        };
        temps.refresh(smc);
        temps
    }

    pub fn sensor_count(&self) -> usize {
        self.keys.len()
    }

    pub fn refresh(&mut self, smc: &Smc) {
        let mut sum = 0.0f32;
        let mut n = 0usize;
        let mut cpu_sum = 0.0f32;
        let mut cpu_n = 0usize;
        let mut gpu_sum = 0.0f32;
        let mut gpu_n = 0usize;
        let mut hottest: Option<(String, f32)> = None;
        for k in &self.keys {
            let Some(t) = smc.read(k).ok().and_then(|v| v.as_f32()) else {
                continue;
            };
            if !plausible(t) {
                continue;
            }
            sum += t;
            n += 1;
            if k.starts_with("Tp") || k.starts_with("Te") || k.starts_with("Ts") {
                cpu_sum += t;
                cpu_n += 1;
            } else if k.starts_with("Tg") {
                gpu_sum += t;
                gpu_n += 1;
            }
            if hottest.as_ref().is_none_or(|(_, h)| t > *h) {
                hottest = Some((k.clone(), t));
            }
        }
        self.avg = if n > 0 { sum / n as f32 } else { 0.0 };
        self.cpu_avg = if cpu_n > 0 {
            cpu_sum / cpu_n as f32
        } else {
            self.avg
        };
        self.gpu_avg = if gpu_n > 0 {
            gpu_sum / gpu_n as f32
        } else {
            self.cpu_avg
        };
        self.hottest = hottest;
    }
}
