// Phase 5: process list (htop format). No kill yet — list/filter/sort first.
use sysinfo::{ProcessesToUpdate, System};

#[derive(Clone)]
pub struct ProcInfo {
    pub pid: u32,
    pub name: String,
    pub cpu: f32,
    pub mem_bytes: u64,
}

pub struct ProcessState {
    sys: System,
    pub procs: Vec<ProcInfo>,
    pub selected: usize,
    pub filter: String,
    pub filter_mode: bool,
    pub sort_mem: bool,
    first: bool,
}

impl ProcessState {
    pub fn new() -> Self {
        Self {
            sys: System::new(),
            procs: Vec::new(),
            selected: 0,
            filter: String::new(),
            filter_mode: false,
            sort_mem: false,
            first: true,
        }
    }

    pub fn refresh(&mut self) {
        self.sys.refresh_processes(ProcessesToUpdate::All, true);
        // First refresh establishes CPU baselines (deltas read 0); second tick shows real %.
        if self.first {
            self.first = false;
            return;
        }
        let mut v: Vec<ProcInfo> = self
            .sys
            .processes()
            .iter()
            .map(|(pid, p)| ProcInfo {
                pid: pid.as_u32(),
                name: p.name().to_string_lossy().into_owned(),
                cpu: p.cpu_usage(),
                mem_bytes: p.memory(),
            })
            .collect();
        if self.sort_mem {
            v.sort_by_key(|p| std::cmp::Reverse(p.mem_bytes));
        } else {
            v.sort_by(|a, b| b.cpu.partial_cmp(&a.cpu).unwrap_or(std::cmp::Ordering::Equal));
        }
        self.procs = v;
        self.selected = self.selected.min(self.view_len().saturating_sub(1));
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
