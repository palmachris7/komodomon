// Phase 2: macmon-only sampler (no sudo). Logic adapted from
// sources/basitop/src/metrics.rs; UI stays our own.
use macmon::Metrics;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};
use sysinfo::System;

#[derive(Clone)]
pub struct RingBuffer<T: Clone + Default> {
    data: Vec<T>,
    capacity: usize,
    head: usize,
    len: usize,
}

impl<T: Clone + Default> RingBuffer<T> {
    pub fn new(capacity: usize) -> Self {
        Self { data: vec![T::default(); capacity], capacity, head: 0, len: 0 }
    }
    pub fn push(&mut self, v: T) {
        if self.capacity == 0 {
            return;
        }
        self.data[self.head] = v;
        self.head = (self.head + 1) % self.capacity;
        if self.len < self.capacity {
            self.len += 1;
        }
    }
    pub fn last(&self) -> Option<&T> {
        if self.len == 0 {
            return None;
        }
        Some(&self.data[(self.head + self.capacity - 1) % self.capacity])
    }
    pub fn to_vec(&self) -> Vec<T> {
        if self.len == 0 {
            return vec![];
        }
        let start = (self.head + self.capacity - self.len) % self.capacity;
        (0..self.len).map(|i| self.data[(start + i) % self.capacity].clone()).collect()
    }
}

pub struct SampleData {
    pub metrics: Metrics,
    pub per_core: Vec<f32>,
    pub net_rx_bps: f64,
    pub net_tx_bps: f64,
    pub disk_read_bps: f64,
    pub disk_write_bps: f64,
    pub net_ifaces: Vec<(String, f64, f64)>,
    pub mem: Option<crate::apple_mem::AppleMem>,
}

pub struct MetricsHistory {
    pub cpu: RingBuffer<f32>,
    pub ecpu: RingBuffer<f32>,
    pub pcpu: RingBuffer<f32>,
    pub ecpu_freq: RingBuffer<u32>,
    pub pcpu_freq: RingBuffer<u32>,
    pub gpu: RingBuffer<f32>,
    pub gpu_freq: RingBuffer<u32>,
    pub cpu_power: RingBuffer<f32>,
    pub gpu_power: RingBuffer<f32>,
    pub ane_power: RingBuffer<f32>,
    pub total_power: RingBuffer<f32>,
    pub ram_pct: RingBuffer<f32>,
    pub app_pct: RingBuffer<f32>,
    pub wired_pct: RingBuffer<f32>,
    pub comp_pct: RingBuffer<f32>,
    pub memory_pressure: RingBuffer<f32>,
    pub cpu_temp: RingBuffer<f32>,
    pub gpu_temp: RingBuffer<f32>,
    pub net_rx: RingBuffer<f32>,
    pub net_tx: RingBuffer<f32>,
    pub disk_read: RingBuffer<f32>,
    pub disk_write: RingBuffer<f32>,
    pub per_core: Vec<RingBuffer<f32>>,
    pub core_count: usize,
    pub net_ifaces: Vec<(String, f64, f64)>,
}

impl MetricsHistory {
    pub fn new(cap: usize) -> Self {
        Self {
            cpu: RingBuffer::new(cap),
            ecpu: RingBuffer::new(cap),
            pcpu: RingBuffer::new(cap),
            ecpu_freq: RingBuffer::new(cap),
            pcpu_freq: RingBuffer::new(cap),
            gpu: RingBuffer::new(cap),
            gpu_freq: RingBuffer::new(cap),
            cpu_power: RingBuffer::new(cap),
            gpu_power: RingBuffer::new(cap),
            ane_power: RingBuffer::new(cap),
            total_power: RingBuffer::new(cap),
            ram_pct: RingBuffer::new(cap),
            app_pct: RingBuffer::new(cap),
            wired_pct: RingBuffer::new(cap),
            comp_pct: RingBuffer::new(cap),
            memory_pressure: RingBuffer::new(cap),
            cpu_temp: RingBuffer::new(cap),
            gpu_temp: RingBuffer::new(cap),
            net_rx: RingBuffer::new(cap),
            net_tx: RingBuffer::new(cap),
            disk_read: RingBuffer::new(cap),
            disk_write: RingBuffer::new(cap),
            per_core: Vec::new(),
            core_count: 0,
            net_ifaces: Vec::new(),
        }
    }
    pub fn update(&mut self, s: &SampleData) {
        let m = &s.metrics;
        self.cpu.push(m.cpu_usage_pct * 100.0);
        self.ecpu.push(m.ecpu_usage.1 * 100.0);
        self.pcpu.push(m.pcpu_usage.1 * 100.0);
        self.ecpu_freq.push(m.ecpu_usage.0);
        self.pcpu_freq.push(m.pcpu_usage.0);
        self.gpu.push(m.gpu_usage.1 * 100.0);
        self.gpu_freq.push(m.gpu_usage.0);
        self.cpu_power.push(m.cpu_power);
        self.gpu_power.push(m.gpu_power);
        self.ane_power.push(m.ane_power);
        // When macOS leaves IOReport CPU Energy dormant (common on M4 without
        // sudo powermetrics), `all_power` only reflects GPU/ANE. Fall back to
        // SMC `sys_power` (`PSTR`) so Overview & charts stay realistic.
        let total_p = if m.cpu_power <= 0.001 && m.sys_power > m.all_power {
            m.sys_power
        } else {
            m.all_power
        };
        self.total_power.push(total_p);
        let ram = match &s.mem {
            Some(a) => a.used_pct(),
            None if m.memory.ram_total > 0 => {
                m.memory.ram_usage as f32 / m.memory.ram_total as f32 * 100.0
            }
            None => 0.0,
        };
        self.ram_pct.push(ram);
        let (app, wired, comp) = match &s.mem {
            Some(a) if a.total > 0 => (
                a.app as f32 / a.total as f32 * 100.0,
                a.wired as f32 / a.total as f32 * 100.0,
                a.compressed as f32 / a.total as f32 * 100.0,
            ),
            _ => (ram, 0.0, 0.0),
        };
        self.app_pct.push(app);
        self.wired_pct.push(wired);
        self.comp_pct.push(comp);
        let pressure = s.mem.as_ref().map(|a| a.pressure_level()).unwrap_or(0.0);
        self.memory_pressure.push(pressure);
        self.cpu_temp.push(m.temp.cpu_temp_avg);
        self.gpu_temp.push(m.temp.gpu_temp_avg);
        self.net_rx.push(s.net_rx_bps.max(0.0) as f32);
        self.net_tx.push(s.net_tx_bps.max(0.0) as f32);
        self.disk_read.push(s.disk_read_bps.max(0.0) as f32);
        self.disk_write.push(s.disk_write_bps.max(0.0) as f32);
        self.net_ifaces = s.net_ifaces.clone();
        // Per-core sticky history (basitop logic): grow, never shrink.
        let n = s.per_core.len();
        let cap = self.cpu.capacity;
        if n > self.per_core.len() {
            self.per_core.resize_with(n, || RingBuffer::new(cap));
        }
        if n > self.core_count {
            self.core_count = n;
        }
        for (i, rb) in self.per_core.iter_mut().enumerate() {
            let v = s.per_core.get(i).copied().or_else(|| rb.last().copied()).unwrap_or(0.0);
            rb.push(v);
        }
    }
}

pub struct MetricsCollector {
    pub history: MetricsHistory,
    pub latest: Option<Metrics>,
    pub latest_per_core: Vec<f32>,
    pub latest_mem: Option<crate::apple_mem::AppleMem>,
    pub disk_read_bps: f64,
    pub disk_write_bps: f64,
    rx: mpsc::Receiver<SampleData>,
    interval_ms: Arc<AtomicU32>,
    running: Arc<AtomicBool>,
}

impl MetricsCollector {
    pub fn new(cap: usize, sample_ms: u32) -> Result<Self, Box<dyn std::error::Error>> {
        let running = Arc::new(AtomicBool::new(true));
        let rc = running.clone();
        let interval = Arc::new(AtomicU32::new(sample_ms.max(250)));
        let ic = interval.clone();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut sampler = match macmon::Sampler::new() {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("sampler init failed: {e}");
                    return;
                }
            };
            let mut sys = System::new();
            sys.refresh_cpu_usage();
            let mut nets = sysinfo::Networks::new_with_refreshed_list();
            let mut disks = sysinfo::Disks::new_with_refreshed_list();
            thread::sleep(Duration::from_millis(200));
            // Establish clean baselines right before the sampling loop so the
            // first tick's network/disk rates match the real elapsed interval.
            sys.refresh_cpu_usage();
            nets.refresh(true);
            let mut prev_rx: u64 = nets.values().map(|d| d.total_received()).sum();
            let mut prev_tx: u64 = nets.values().map(|d| d.total_transmitted()).sum();
            disks.refresh_specifics(false, sysinfo::DiskRefreshKind::nothing().with_io_usage());
            let mut prev_t = Instant::now();
            while rc.load(Ordering::Relaxed) {
                let dur = ic.load(Ordering::Relaxed).max(250);
                match sampler.get_metrics(dur) {
                    Ok(m) => {
                        let now = Instant::now();
                        let secs = now.duration_since(prev_t).as_secs_f64().max(0.05);
                        prev_t = now;
                        sys.refresh_cpu_usage();
                        let per_core =
                            sys.cpus().iter().map(|c| c.cpu_usage()).collect();
                        nets.refresh(true);
                        let cur_rx: u64 = nets.values().map(|d| d.total_received()).sum();
                        let cur_tx: u64 = nets.values().map(|d| d.total_transmitted()).sum();
                        let rx_bps = cur_rx.saturating_sub(prev_rx) as f64 / secs;
                        let tx_bps = cur_tx.saturating_sub(prev_tx) as f64 / secs;
                        prev_rx = cur_rx;
                        prev_tx = cur_tx;
                        disks.refresh_specifics(false, sysinfo::DiskRefreshKind::nothing().with_io_usage());
                        // APFS on macOS mounts `/` and `/System/Volumes/Data` as separate
                        // entries for the same physical disk; deduplicate by (name, size).
                        let mut seen_disks: Vec<(&std::ffi::OsStr, u64)> = Vec::new();
                        let (disk_read_bps, disk_write_bps) = disks.iter().fold((0.0, 0.0), |(read, write), disk| {
                            let key = (disk.name(), disk.total_space());
                            if seen_disks.contains(&key) {
                                return (read, write);
                            }
                            seen_disks.push(key);
                            let usage = disk.usage();
                            (read + usage.read_bytes as f64 / secs, write + usage.written_bytes as f64 / secs)
                        });
                        let mut ifaces: Vec<(String, f64, f64)> = nets
                            .iter()
                            .map(|(name, d)| {
                                (name.clone(), d.received() as f64 / secs, d.transmitted() as f64 / secs)
                            })
                            .collect();
                        ifaces.sort_by(|a, b| (b.1 + b.2).partial_cmp(&(a.1 + a.2)).unwrap_or(std::cmp::Ordering::Equal));
                        ifaces.truncate(8);
                        if tx
                            .send(SampleData { metrics: m, per_core, net_rx_bps: rx_bps, net_tx_bps: tx_bps, disk_read_bps, disk_write_bps, net_ifaces: ifaces, mem: crate::apple_mem::read() })
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(_) => thread::sleep(std::time::Duration::from_millis(100)),
                }
            }
        });
        Ok(Self {
            history: MetricsHistory::new(cap),
            latest: None,
            latest_per_core: Vec::new(),
            latest_mem: None,
            disk_read_bps: 0.0,
            disk_write_bps: 0.0,
            rx,
            interval_ms: interval,
            running,
        })
    }
    pub fn set_sample_interval(&self, ms: u32) {
        self.interval_ms.store(ms.max(250), Ordering::Relaxed);
    }
    pub fn poll(&mut self) {
        while let Ok(s) = self.rx.try_recv() {
            self.history.update(&s);
            self.latest = Some(s.metrics);
            self.latest_per_core = s.per_core;
            self.latest_mem = s.mem;
            self.disk_read_bps = s.disk_read_bps;
            self.disk_write_bps = s.disk_write_bps;
        }
    }
    pub fn stop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
    }
}
