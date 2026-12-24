// Phase 5: process list (htop format). No kill yet — list/filter/sort first.
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};

#[derive(Clone)]
pub struct ProcInfo {
    pub pid: u32,
    pub name: String,
    pub cpu: f32,
    pub mem_bytes: u64,
}

pub struct ProcessState {
    pub procs: Vec<ProcInfo>,
    pub selected: usize,
    pub scroll: Cell<usize>,
    pub filter: String,
    pub filter_mode: bool,
    pub sort_mem: bool,
    rx: mpsc::Receiver<Vec<ProcInfo>>,
    running: Arc<AtomicBool>,
    interval_ms: Arc<AtomicU64>,
}

impl ProcessState {
    pub fn new(interval_ms: u64) -> Self {
        let running = Arc::new(AtomicBool::new(true));
        let rc = running.clone();
        let interval = Arc::new(AtomicU64::new(interval_ms.max(500)));
        let ic = interval.clone();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut sys = System::new();
            let proc_kind = ProcessRefreshKind::nothing().with_cpu().with_memory();
            // First refresh establishes CPU baselines (deltas read 0); subsequent ticks show real %.
            sys.refresh_processes_specifics(ProcessesToUpdate::All, true, proc_kind);
            while rc.load(Ordering::Relaxed) {
                let sleep_ms = ic.load(Ordering::Relaxed).max(500);
                let mut waited = 0u64;
                while waited < sleep_ms && rc.load(Ordering::Relaxed) {
                    let step = (sleep_ms - waited).min(100);
                    thread::sleep(Duration::from_millis(step));
                    waited += step;
                }
                if !rc.load(Ordering::Relaxed) {
                    break;
                }
                sys.refresh_processes_specifics(ProcessesToUpdate::All, true, proc_kind);
                let v: Vec<ProcInfo> = sys
                    .processes()
                    .iter()
                    .map(|(pid, p)| ProcInfo {
                        pid: pid.as_u32(),
                        name: p.name().to_string_lossy().into_owned(),
                        cpu: p.cpu_usage(),
                        mem_bytes: p.memory(),
                    })
                    .collect();
                if tx.send(v).is_err() {
                    break;
                }
            }
        });
        Self {
            procs: Vec::new(),
            selected: 0,
            scroll: Cell::new(0),
            filter: String::new(),
            filter_mode: false,
            sort_mem: false,
            rx,
            running,
            interval_ms: interval,
        }
    }

    pub fn set_interval(&self, ms: u64) {
        self.interval_ms.store(ms.max(500), Ordering::Relaxed);
    }

    pub fn stop(&self) {
        self.running.store(false, Ordering::Relaxed);
    }

    pub fn sort_now(&mut self) {
        if self.sort_mem {
            self.procs.sort_by_key(|p| std::cmp::Reverse(p.mem_bytes));
        } else {
            self.procs.sort_by(|a, b| b.cpu.partial_cmp(&a.cpu).unwrap_or(std::cmp::Ordering::Equal));
        }
    }

    pub fn poll(&mut self) {
        let mut latest = None;
        while let Ok(v) = self.rx.try_recv() {
            latest = Some(v);
        }
        if let Some(v) = latest {
            self.procs = v;
            self.sort_now();
            self.selected = self.selected.min(self.view_len().saturating_sub(1));
        }
    }

    pub fn view(&self) -> Vec<&ProcInfo> {
        if self.filter.is_empty() {
            return self.procs.iter().collect();
        }
        let q = self.filter.to_lowercase();
        self.procs.iter().filter(|p| p.name.to_lowercase().contains(&q)).collect()
    }

    pub fn view_len(&self) -> usize {
        if self.filter.is_empty() {
            return self.procs.len();
        }
        let q = self.filter.to_lowercase();
        self.procs.iter().filter(|p| p.name.to_lowercase().contains(&q)).count()
    }

    pub fn move_sel(&mut self, delta: isize) {
        let n = self.view_len();
        if n == 0 {
            self.selected = 0;
            return;
        }
        let cur = self.selected.min(n - 1) as isize;
        self.selected = (cur + delta).clamp(0, n as isize - 1) as usize;
    }
}
