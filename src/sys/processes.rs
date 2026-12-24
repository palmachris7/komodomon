// Phase 5: process list (htop format). No kill yet — list/filter/sort first.
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;
use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System, UpdateKind, Users};

const PROC_HIST_LEN: usize = 16;
const INSPECT_HIST_LEN: usize = 120;
const NO_PID: u32 = u32::MAX;

#[derive(Clone)]
pub struct ProcDetail {
    pub pid: u32,
    pub name: String,
    pub status: String,
    pub run_time_secs: u64,
    pub io_read_bytes: u64,
    pub io_write_bytes: u64,
    pub parent_name: String,
    pub user: String,
    pub threads: Option<u32>,
    pub cpu: f32,
    pub mem_bytes: u64,
    pub full_cmd: String,
    pub alive: bool,
}

fn read_thread_count(pid: u32) -> Option<u32> {
    let mut info: libc::proc_taskinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_taskinfo>() as libc::c_int;
    let ret = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDTASKINFO,
            0,
            (&mut info as *mut libc::proc_taskinfo).cast(),
            size,
        )
    };
    if ret >= size && info.pti_threadnum >= 0 {
        Some(info.pti_threadnum as u32)
    } else {
        None
    }
}

fn fmt_status(s: ProcessStatus) -> &'static str {
    match s {
        ProcessStatus::Run => "Running",
        ProcessStatus::Sleep => "Sleeping",
        ProcessStatus::Idle => "Idle",
        ProcessStatus::Stop => "Stopped",
        ProcessStatus::Zombie => "Zombie",
        ProcessStatus::Dead => "Dead",
        _ => "Other",
    }
}

#[derive(Clone)]
pub struct ProcInfo {
    pub pid: u32,
    pub name: String,
    pub args: String,
    pub user: String,
    pub cpu_time_ms: u64,
    pub cpu: f32,
    pub mem_bytes: u64,
}

pub struct ProcessState {
    pub procs: Vec<ProcInfo>,
    cpu_hist: HashMap<u32, Vec<f32>>,
    pub inspected: Option<ProcDetail>,
    pub inspected_cpu_hist: Vec<f32>,
    inspected_pid: Arc<AtomicU32>,
    pub selected: usize,
    pub scroll: Cell<usize>,
    pub filter: String,
    pub filter_mode: bool,
    pub sort_mem: bool,
    rx: mpsc::Receiver<(Vec<ProcInfo>, Option<ProcDetail>)>,
    running: Arc<AtomicBool>,
    interval_ms: Arc<AtomicU64>,
}

impl ProcessState {
    pub fn new(interval_ms: u64) -> Self {
        let running = Arc::new(AtomicBool::new(true));
        let rc = running.clone();
        let interval = Arc::new(AtomicU64::new(interval_ms.max(500)));
        let ic = interval.clone();
        let insp_pid_arc = Arc::new(AtomicU32::new(NO_PID));
        let insp_c = insp_pid_arc.clone();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut sys = System::new();
            let users = Users::new_with_refreshed_list();
            let proc_kind = ProcessRefreshKind::nothing()
                .with_cpu()
                .with_memory()
                .with_cmd(UpdateKind::OnlyIfNotSet)
                .with_user(UpdateKind::OnlyIfNotSet);
            // First refresh establishes CPU baselines (deltas read 0); subsequent ticks show real %.
            sys.refresh_processes_specifics(ProcessesToUpdate::All, true, proc_kind);
            let mut last_inspected = NO_PID;
            while rc.load(Ordering::Relaxed) {
                let sleep_ms = ic.load(Ordering::Relaxed).max(500);
                let mut waited = 0u64;
                while waited < sleep_ms && rc.load(Ordering::Relaxed) {
                    if insp_c.load(Ordering::Relaxed) != last_inspected {
                        break;
                    }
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
                    .map(|(pid, p)| {
                        let args = p
                            .cmd()
                            .get(1..)
                            .unwrap_or(&[])
                            .iter()
                            .map(|s| s.to_string_lossy())
                            .collect::<Vec<_>>()
                            .join(" ")
                            .replace(['\n', '\r', '\t'], " ")
                            .trim()
                            .to_string();
                        let user = p
                            .user_id()
                            .map(|uid| {
                                users
                                    .get_user_by_id(uid)
                                    .map(|u| u.name().to_string())
                                    .unwrap_or_else(|| uid.to_string())
                            })
                            .unwrap_or_else(|| "—".to_string());
                        ProcInfo {
                            pid: pid.as_u32(),
                            name: p.name().to_string_lossy().into_owned(),
                            args,
                            user,
                            cpu_time_ms: p.accumulated_cpu_time(),
                            cpu: p.cpu_usage(),
                            mem_bytes: p.memory(),
                        }
                    })
                    .collect();

                let target = insp_c.load(Ordering::Relaxed);
                last_inspected = target;
                let detail = if target != NO_PID {
                    let tpid = Pid::from_u32(target);
                    sys.refresh_processes_specifics(
                        ProcessesToUpdate::Some(&[tpid]),
                        false,
                        ProcessRefreshKind::nothing()
                            .with_disk_usage()
                            .with_exe(UpdateKind::OnlyIfNotSet),
                    );
                    sys.process(tpid).map(|p| {
                        let du = p.disk_usage();
                        let parent_name = p
                            .parent()
                            .and_then(|pp| sys.process(pp))
                            .map(|pp| pp.name().to_string_lossy().into_owned())
                            .unwrap_or_else(|| "—".to_string());
                        let user = p
                            .user_id()
                            .map(|uid| {
                                users
                                    .get_user_by_id(uid)
                                    .map(|u| u.name().to_string())
                                    .unwrap_or_else(|| uid.to_string())
                            })
                            .unwrap_or_else(|| "—".to_string());
                        let cmd_joined = p
                            .cmd()
                            .iter()
                            .map(|s| s.to_string_lossy())
                            .collect::<Vec<_>>()
                            .join(" ")
                            .replace(['\n', '\r', '\t'], " ")
                            .trim()
                            .to_string();
                        let full_cmd = if !cmd_joined.is_empty() {
                            cmd_joined
                        } else if let Some(exe) = p.exe() {
                            exe.to_string_lossy().into_owned()
                        } else {
                            p.name().to_string_lossy().into_owned()
                        };
                        ProcDetail {
                            pid: target,
                            name: p.name().to_string_lossy().into_owned(),
                            status: fmt_status(p.status()).to_string(),
                            run_time_secs: p.run_time(),
                            io_read_bytes: du.total_read_bytes,
                            io_write_bytes: du.total_written_bytes,
                            parent_name,
                            user,
                            threads: read_thread_count(target),
                            cpu: p.cpu_usage(),
                            mem_bytes: p.memory(),
                            full_cmd,
                            alive: true,
                        }
                    })
                } else {
                    None
                };

                if tx.send((v, detail)).is_err() {
                    break;
                }
            }
        });
        Self {
            procs: Vec::new(),
            cpu_hist: HashMap::new(),
            inspected: None,
            inspected_cpu_hist: Vec::new(),
            inspected_pid: insp_pid_arc,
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

    pub fn history(&self, pid: u32) -> &[f32] {
        self.cpu_hist.get(&pid).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn is_inspecting(&self) -> bool {
        self.inspected.is_some()
    }

    pub fn toggle_inspect_selected(&mut self) {
        let Some(p) = self.view().get(self.selected).copied().cloned() else {
            return;
        };
        if self.inspected.as_ref().is_some_and(|d| d.pid == p.pid) {
            self.close_inspector();
            return;
        }
        self.inspected_cpu_hist = self.history(p.pid).to_vec();
        self.inspected = Some(ProcDetail {
            pid: p.pid,
            name: p.name.clone(),
            status: "…".to_string(),
            run_time_secs: 0,
            io_read_bytes: 0,
            io_write_bytes: 0,
            parent_name: "…".to_string(),
            user: p.user.clone(),
            threads: read_thread_count(p.pid),
            cpu: p.cpu,
            mem_bytes: p.mem_bytes,
            full_cmd: if p.args.is_empty() {
                p.name.clone()
            } else {
                format!("{} {}", p.name, p.args)
            },
            alive: true,
        });
        self.inspected_pid.store(p.pid, Ordering::Relaxed);
    }

    pub fn close_inspector(&mut self) {
        self.inspected_pid.store(NO_PID, Ordering::Relaxed);
        self.inspected = None;
        self.inspected_cpu_hist.clear();
    }

    pub fn poll(&mut self) {
        let mut latest = None;
        while let Ok(msg) = self.rx.try_recv() {
            latest = Some(msg);
        }
        if let Some((v, detail)) = latest {
            self.procs = v;
            let active: HashSet<u32> = self.procs.iter().map(|p| p.pid).collect();
            self.cpu_hist.retain(|pid, _| active.contains(pid));
            for p in &self.procs {
                let hist = self
                    .cpu_hist
                    .entry(p.pid)
                    .or_insert_with(|| Vec::with_capacity(PROC_HIST_LEN));
                if hist.len() >= PROC_HIST_LEN {
                    hist.remove(0);
                }
                hist.push(p.cpu);
            }

            let target = self.inspected_pid.load(Ordering::Relaxed);
            if target != NO_PID {
                if let Some(d) = detail
                    && d.pid == target
                {
                    if self.inspected_cpu_hist.len() >= INSPECT_HIST_LEN {
                        self.inspected_cpu_hist.remove(0);
                    }
                    self.inspected_cpu_hist.push(d.cpu);
                    self.inspected = Some(d);
                } else if let Some(ref mut cur) = self.inspected
                    && cur.pid == target
                    && !active.contains(&target)
                {
                    cur.alive = false;
                    cur.status = "Exited".to_string();
                    cur.cpu = 0.0;
                    if self.inspected_cpu_hist.len() >= INSPECT_HIST_LEN {
                        self.inspected_cpu_hist.remove(0);
                    }
                    self.inspected_cpu_hist.push(0.0);
                }
            }

            self.sort_now();
            self.selected = self.selected.min(self.view_len().saturating_sub(1));
        }
    }

    pub fn view(&self) -> Vec<&ProcInfo> {
        if self.filter.is_empty() {
            return self.procs.iter().collect();
        }
        let q = self.filter.to_lowercase();
        self.procs
            .iter()
            .filter(|p| p.name.to_lowercase().contains(&q) || p.args.to_lowercase().contains(&q))
            .collect()
    }

    pub fn view_len(&self) -> usize {
        if self.filter.is_empty() {
            return self.procs.len();
        }
        let q = self.filter.to_lowercase();
        self.procs
            .iter()
            .filter(|p| p.name.to_lowercase().contains(&q) || p.args.to_lowercase().contains(&q))
            .count()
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
