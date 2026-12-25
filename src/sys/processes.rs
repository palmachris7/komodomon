// Phase 5: process list using two-tier /bin/ps + cached libc user lookup + selective libproc.
// No sudo, no kill — full visibility of root and macOS system daemons with minimal overhead.
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, c_void};
use std::io::Write;
use std::mem::MaybeUninit;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use ratatui::layout::Rect;

const PROC_HIST_LEN: usize = 16;
const INSPECT_HIST_LEN: usize = 120;
const NO_PID: u32 = u32::MAX;
const PS_PID_CHUNK: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortKey {
    Cpu,
    Mem,
    Time,
    User,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InspectField {
    Cmd,
    Exe,
    Cwd,
}

pub struct ProcRow<'a> {
    pub proc: &'a ProcInfo,
    pub tree_prefix: String,
    /// `Some(true)` = collapsed parent (`▸`), `Some(false)` = expanded parent (`▾`), `None` = leaf/flat.
    pub collapsed: Option<bool>,
    pub child_count: usize,
    pub eff_cpu: f32,
    pub eff_mem: u64,
    pub eff_time_ms: u64,
}

#[derive(Clone)]
pub struct ProcDetail {
    pub pid: u32,
    pub ppid: u32,
    pub name: String,
    pub status: String,
    pub run_time_secs: u64,
    pub io_read_bytes: Option<u64>,
    pub io_write_bytes: Option<u64>,
    pub parent_name: String,
    pub user: String,
    pub threads: Option<u32>,
    pub cpu: f32,
    pub mem_bytes: u64,
    pub full_cmd: String,
    pub exe_path: Option<String>,
    pub cwd: Option<String>,
    pub cwd_raw: Option<String>,
    pub ports: Vec<u16>,
    pub alive: bool,
}

#[derive(Clone)]
pub struct ProcInfo {
    pub pid: u32,
    pub ppid: u32,
    pub name: String,
    pub args: String,
    pub full_cmd: String,
    pub user: String,
    pub status: &'static str,
    pub run_time_secs: u64,
    pub cpu_time_ms: u64,
    pub cpu: f32,
    pub mem_bytes: u64,
}

struct CmdCacheEntry {
    ppid: u32,
    uid: u32,
    name: String,
    args: String,
    full_cmd: String,
}

#[derive(Debug, PartialEq)]
struct PsRow {
    pid: u32,
    ppid: u32,
    uid: u32,
    status: &'static str,
    run_time_secs: u64,
    cpu_time_ms: u64,
    cpu: f32,
    mem_bytes: u64,
}

struct UserCache {
    map: HashMap<u32, String>,
}

impl UserCache {
    /// Preload all macOS accounts (including `_windowserver`, `_driverkit`, etc. with `/false` shells).
    /// Must only be called from a single thread because `getpwent` is not thread-safe.
    fn new() -> Self {
        let mut map = HashMap::new();
        unsafe {
            libc::setpwent();
            loop {
                let pw = libc::getpwent();
                if pw.is_null() {
                    if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                        continue;
                    }
                    break;
                }
                let name_ptr = (*pw).pw_name;
                if !name_ptr.is_null() {
                    let uid = (*pw).pw_uid;
                    if let Ok(name) = CStr::from_ptr(name_ptr).to_str() {
                        map.entry(uid).or_insert_with(|| name.to_string());
                    }
                }
            }
            libc::endpwent();
        }
        Self { map }
    }

    fn resolve(&mut self, uid: u32) -> String {
        if let Some(name) = self.map.get(&uid) {
            return name.clone();
        }
        let name = unsafe {
            let pw = libc::getpwuid(uid);
            if !pw.is_null() && !(*pw).pw_name.is_null() {
                CStr::from_ptr((*pw).pw_name).to_string_lossy().into_owned()
            } else {
                uid.to_string()
            }
        };
        self.map.insert(uid, name.clone());
        name
    }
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

fn read_exe_path(pid: u32) -> Option<String> {
    let max_len = libc::PROC_PIDPATHINFO_MAXSIZE as usize;
    let mut buf = vec![0u8; max_len];
    let ret = unsafe {
        libc::proc_pidpath(
            pid as libc::c_int,
            buf.as_mut_ptr().cast::<c_void>(),
            max_len as u32,
        )
    };
    if ret > 0 {
        buf.truncate(ret as usize);
        Some(String::from_utf8_lossy(&buf).into_owned())
    } else {
        None
    }
}

fn read_disk_io(pid: u32) -> Option<(u64, u64)> {
    let mut ru = MaybeUninit::<libc::rusage_info_v2>::uninit();
    let ret = unsafe {
        libc::proc_pid_rusage(
            pid as libc::c_int,
            libc::RUSAGE_INFO_V2,
            ru.as_mut_ptr().cast(),
        )
    };
    if ret == 0 {
        let ru = unsafe { ru.assume_init() };
        Some((ru.ri_diskio_bytesread, ru.ri_diskio_byteswritten))
    } else {
        None
    }
}

pub fn shorten_home(path: &str, home: Option<&str>) -> String {
    if let Some(h) = home.map(|s| s.trim_end_matches('/')).filter(|s| !s.is_empty()) {
        if path == h {
            return "~".to_string();
        }
        if path.starts_with(h) && path.as_bytes().get(h.len()) == Some(&b'/') {
            return format!("~{}", &path[h.len()..]);
        }
    }
    path.to_string()
}

fn read_cwd_pair(pid: u32) -> (Option<String>, Option<String>) {
    let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
    let ret = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            (&mut info as *mut libc::proc_vnodepathinfo).cast(),
            size,
        )
    };
    if ret >= size && info.pvi_cdir.vip_vi.vi_stat.vst_dev != 0 && info.pvi_cdir.vip_path[0][0] != 0
    {
        let max_len = std::mem::size_of_val(&info.pvi_cdir.vip_path);
        let bytes = unsafe {
            std::slice::from_raw_parts(info.pvi_cdir.vip_path.as_ptr().cast::<u8>(), max_len)
        };
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(max_len);
        let raw = String::from_utf8_lossy(&bytes[..end]).into_owned();
        let home = std::env::var("HOME").ok();
        let short = shorten_home(&raw, home.as_deref());
        (Some(short), Some(raw))
    } else {
        (None, None)
    }
}

fn parse_lsof_ports(output: &str) -> Vec<u16> {
    let mut ports = Vec::new();
    for line in output.lines() {
        if let Some(addr) = line.strip_prefix('n')
            && let Some((_, port_s)) = addr.rsplit_once(':')
            && let Ok(port) = port_s.parse::<u16>()
        {
            ports.push(port);
        }
    }
    ports.sort_unstable();
    ports.dedup();
    ports
}

fn read_listening_ports(pid: u32) -> Vec<u16> {
    let pid_s = pid.to_string();
    let Ok(out) = Command::new("/usr/sbin/lsof")
        .args(["-nP", "-a", "-p", &pid_s, "-iTCP", "-sTCP:LISTEN", "-Fn"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    parse_lsof_ports(&String::from_utf8_lossy(&out.stdout))
}

fn current_username() -> String {
    unsafe {
        let uid = libc::getuid();
        let pw = libc::getpwuid(uid);
        if !pw.is_null() && !(*pw).pw_name.is_null() {
            return CStr::from_ptr((*pw).pw_name).to_string_lossy().into_owned();
        }
    }
    std::env::var("USER").unwrap_or_default()
}

fn parse_state(s: &str) -> &'static str {
    match s.as_bytes().first().copied() {
        Some(b'R') => "Running",
        Some(b'S' | b'U') => "Sleeping",
        Some(b'I') => "Idle",
        Some(b'T') => "Stopped",
        Some(b'Z') => "Zombie",
        _ => "Other",
    }
}

/// Parse macOS `ps -o time=` format: `[D-]M:SS.cc`, `[D-]H:MM:SS`, or `[D-]H:MM:SS.cc`.
fn parse_cputime_ms(s: &str) -> u64 {
    let s = s.trim();
    if s.is_empty() {
        return 0;
    }
    let (days, rest) = match s.split_once('-') {
        Some((d, r)) => (d.parse::<u64>().unwrap_or(0), r),
        None => (0, s),
    };
    let (hms, frac) = match rest.split_once('.') {
        Some((main, f)) => (main, f),
        None => (rest, ""),
    };
    let mut parts = hms.split(':').rev();
    let secs = parts.next().and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    let mins = parts.next().and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    let hours = parts.next().and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    let frac_ms = if frac.is_empty() {
        0
    } else {
        let mut ms = 0u64;
        let mut scale = 100u64;
        for b in frac.bytes().take(3) {
            if !b.is_ascii_digit() {
                break;
            }
            ms += (b - b'0') as u64 * scale;
            scale /= 10;
        }
        ms
    };
    let total_secs = days
        .saturating_mul(86_400)
        .saturating_add(hours.saturating_mul(3_600))
        .saturating_add(mins.saturating_mul(60))
        .saturating_add(secs);
    total_secs.saturating_mul(1_000).saturating_add(frac_ms)
}

/// Parse macOS `ps -o etime=` format: `[[D-]HH:]MM:SS`.
fn parse_etime_secs(s: &str) -> u64 {
    let s = s.trim();
    if s.is_empty() {
        return 0;
    }
    let (days, rest) = match s.split_once('-') {
        Some((d, r)) => (d.parse::<u64>().unwrap_or(0), r),
        None => (0, s),
    };
    let mut parts = rest.split(':').rev();
    let secs = parts.next().and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    let mins = parts.next().and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    let hours = parts.next().and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    days.saturating_mul(86_400)
        .saturating_add(hours.saturating_mul(3_600))
        .saturating_add(mins.saturating_mul(60))
        .saturating_add(secs)
}

fn split_name_args(raw_cmd: &str, exe_path: Option<&str>) -> (String, String, String) {
    let full_cmd = raw_cmd.replace(['\n', '\r', '\t'], " ").trim().to_string();

    if let Some(exe) = exe_path.filter(|s| !s.is_empty())
        && let Some(exe_name) = exe.rsplit('/').next().filter(|s| !s.is_empty())
    {
        if full_cmd == exe {
            return (exe_name.to_string(), String::new(), full_cmd);
        }
        if full_cmd.starts_with(exe) && full_cmd.as_bytes().get(exe.len()) == Some(&b' ') {
            let args = full_cmd[exe.len()..].trim().to_string();
            return (exe_name.to_string(), args, full_cmd);
        }
        if full_cmd == exe_name {
            return (exe_name.to_string(), String::new(), full_cmd);
        }
        if full_cmd.starts_with(exe_name) && full_cmd.as_bytes().get(exe_name.len()) == Some(&b' ')
        {
            let args = full_cmd[exe_name.len()..].trim().to_string();
            return (exe_name.to_string(), args, full_cmd);
        }
        let needle = format!("/{exe_name}");
        if let Some(idx) = full_cmd.find(&needle) {
            let end = idx + needle.len();
            if end == full_cmd.len() || full_cmd.as_bytes().get(end) == Some(&b' ') {
                let args = full_cmd[end..].trim().to_string();
                return (exe_name.to_string(), args, full_cmd);
            }
        }
    }

    if full_cmd.is_empty() {
        let name = exe_path
            .and_then(|e| e.rsplit('/').next())
            .filter(|s| !s.is_empty())
            .unwrap_or("—")
            .to_string();
        return (name.clone(), String::new(), name);
    }

    let (first, rest) = match full_cmd.find(|c: char| c.is_ascii_whitespace()) {
        Some(idx) => (&full_cmd[..idx], full_cmd[idx..].trim()),
        None => (full_cmd.as_str(), ""),
    };
    let name = first
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(first)
        .to_string();
    (name, rest.to_string(), full_cmd)
}

fn next_ws_token(s: &str) -> Option<(&str, &str)> {
    let trimmed = s.trim_start_matches(|c: char| c.is_ascii_whitespace());
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.find(|c: char| c.is_ascii_whitespace()) {
        Some(idx) => Some((&trimmed[..idx], &trimmed[idx..])),
        None => Some((trimmed, "")),
    }
}

fn parse_ps_row(line: &str, with_cmd: bool) -> Option<(PsRow, Option<&str>)> {
    let (pid_s, rest) = next_ws_token(line)?;
    let (ppid_s, rest) = next_ws_token(rest)?;
    let (uid_s, rest) = next_ws_token(rest)?;
    let (state_s, rest) = next_ws_token(rest)?;
    let (etime_s, rest) = next_ws_token(rest)?;
    let (time_s, rest) = next_ws_token(rest)?;
    let (cpu_s, rest) = next_ws_token(rest)?;
    let (rss_s, rest) = next_ws_token(rest)?;

    let row = PsRow {
        pid: pid_s.parse().ok()?,
        ppid: ppid_s.parse().ok()?,
        uid: uid_s.parse().ok()?,
        status: parse_state(state_s),
        run_time_secs: parse_etime_secs(etime_s),
        cpu_time_ms: parse_cputime_ms(time_s),
        cpu: cpu_s.parse().unwrap_or(0.0),
        mem_bytes: rss_s.parse::<u64>().unwrap_or(0).saturating_mul(1024),
    };
    let cmd = with_cmd.then(|| rest.trim());
    Some((row, cmd))
}

fn parse_ps_cmd_line(line: &str) -> Option<(u32, &str)> {
    let (pid_s, rest) = next_ws_token(line)?;
    let pid = pid_s.parse().ok()?;
    Some((pid, rest.trim()))
}

fn run_ps(args: &[&str], require_success: bool) -> Option<(u32, String)> {
    let child = Command::new("/bin/ps")
        .args(args)
        .env("LC_ALL", "C")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let ps_pid = child.id();
    let out = child.wait_with_output().ok()?;
    if require_success && !out.status.success() {
        return None;
    }
    Some((ps_pid, String::from_utf8_lossy(&out.stdout).into_owned()))
}

fn collect_snapshot(
    cmd_cache: &mut HashMap<u32, CmdCacheEntry>,
    users: &mut UserCache,
) -> Option<Vec<ProcInfo>> {
    let rows: Vec<PsRow> = if cmd_cache.is_empty() {
        let (ps_pid, out) = run_ps(
            &[
                "-axww",
                "-o",
                "pid=,ppid=,uid=,state=,etime=,time=,%cpu=,rss=,command=",
            ],
            true,
        )?;
        let mut rows = Vec::new();
        for line in out.lines() {
            let Some((row, Some(cmd))) = parse_ps_row(line, true) else {
                continue;
            };
            if row.pid == ps_pid {
                continue;
            }
            let exe = read_exe_path(row.pid);
            let (name, args, full_cmd) = split_name_args(cmd, exe.as_deref());
            cmd_cache.insert(
                row.pid,
                CmdCacheEntry {
                    ppid: row.ppid,
                    uid: row.uid,
                    name,
                    args,
                    full_cmd,
                },
            );
            rows.push(row);
        }
        rows
    } else {
        let (ps_pid, out) = run_ps(
            &["-axo", "pid=,ppid=,uid=,state=,etime=,time=,%cpu=,rss="],
            true,
        )?;
        let mut rows = Vec::new();
        let mut active = HashSet::new();
        let mut new_pids: Vec<u32> = Vec::new();
        let mut meta_by_pid: HashMap<u32, (u32, u32)> = HashMap::new();

        for line in out.lines() {
            let Some((row, _)) = parse_ps_row(line, false) else {
                continue;
            };
            if row.pid == ps_pid {
                continue;
            }
            active.insert(row.pid);
            let needs_cmd = match cmd_cache.get(&row.pid) {
                Some(entry) => entry.ppid != row.ppid || entry.uid != row.uid,
                None => true,
            };
            if needs_cmd {
                meta_by_pid.insert(row.pid, (row.ppid, row.uid));
                new_pids.push(row.pid);
            }
            rows.push(row);
        }

        cmd_cache.retain(|pid, _| active.contains(pid));

        for chunk in new_pids.chunks(PS_PID_CHUNK) {
            let csv = chunk
                .iter()
                .map(|p| p.to_string())
                .collect::<Vec<_>>()
                .join(",");
            let Some((_, cmd_out)) = run_ps(&["-ww", "-p", &csv, "-o", "pid=,command="], false)
            else {
                continue;
            };
            for line in cmd_out.lines() {
                let Some((pid, cmd)) = parse_ps_cmd_line(line) else {
                    continue;
                };
                let Some(&(ppid, uid)) = meta_by_pid.get(&pid) else {
                    continue;
                };
                let exe = read_exe_path(pid);
                let (name, args, full_cmd) = split_name_args(cmd, exe.as_deref());
                cmd_cache.insert(
                    pid,
                    CmdCacheEntry {
                        ppid,
                        uid,
                        name,
                        args,
                        full_cmd,
                    },
                );
            }
        }
        rows
    };

    let mut procs = Vec::with_capacity(rows.len());
    for row in rows {
        let user = users.resolve(row.uid);
        let (name, args, full_cmd) = if let Some(entry) = cmd_cache.get(&row.pid) {
            (
                entry.name.clone(),
                entry.args.clone(),
                entry.full_cmd.clone(),
            )
        } else if let Some(exe) = read_exe_path(row.pid) {
            let name = exe
                .rsplit('/')
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or(&exe)
                .to_string();
            (name, String::new(), exe)
        } else {
            continue;
        };
        procs.push(ProcInfo {
            pid: row.pid,
            ppid: row.ppid,
            name,
            args,
            full_cmd,
            user,
            status: row.status,
            run_time_secs: row.run_time_secs,
            cpu_time_ms: row.cpu_time_ms,
            cpu: row.cpu,
            mem_bytes: row.mem_bytes,
        });
    }
    Some(procs)
}

fn compare_metrics(
    a_cpu: f32,
    a_mem: u64,
    a_time: u64,
    a_user: &str,
    a_pid: u32,
    b_cpu: f32,
    b_mem: u64,
    b_time: u64,
    b_user: &str,
    b_pid: u32,
    key: SortKey,
    desc: bool,
) -> std::cmp::Ordering {
    let ord = match key {
        SortKey::Cpu => a_cpu
            .partial_cmp(&b_cpu)
            .unwrap_or(std::cmp::Ordering::Equal),
        SortKey::Mem => a_mem.cmp(&b_mem),
        SortKey::Time => a_time.cmp(&b_time),
        SortKey::User => a_user.to_lowercase().cmp(&b_user.to_lowercase()),
    };
    let ord = if desc { ord.reverse() } else { ord };
    ord.then_with(|| a_pid.cmp(&b_pid))
}

fn build_tree_rows<'a>(
    procs: &[&'a ProcInfo],
    collapsed: &HashSet<u32>,
    sort_key: SortKey,
    sort_desc: bool,
) -> Vec<ProcRow<'a>> {
    let mut idx_by_pid: HashMap<u32, usize> = HashMap::with_capacity(procs.len());
    for (i, p) in procs.iter().enumerate() {
        idx_by_pid.insert(p.pid, i);
    }
    let mut children: HashMap<u32, Vec<usize>> = HashMap::new();
    let mut roots: Vec<usize> = Vec::new();
    for (i, p) in procs.iter().enumerate() {
        if p.ppid == 0 || p.ppid == p.pid || !idx_by_pid.contains_key(&p.ppid) {
            roots.push(i);
        } else {
            children.entry(p.ppid).or_default().push(i);
        }
    }

    type Rollup = (usize, f32, u64, u64);
    fn compute_rollup(
        idx: usize,
        procs: &[&ProcInfo],
        children: &HashMap<u32, Vec<usize>>,
        memo: &mut HashMap<usize, Rollup>,
        visiting: &mut HashSet<u32>,
    ) -> Rollup {
        if let Some(&cached) = memo.get(&idx) {
            return cached;
        }
        let p = procs[idx];
        if !visiting.insert(p.pid) {
            return (0, p.cpu, p.mem_bytes, p.cpu_time_ms);
        }
        let mut count = 0usize;
        let mut sum_cpu = p.cpu;
        let mut sum_mem = p.mem_bytes;
        let mut sum_time = p.cpu_time_ms;
        if let Some(ch) = children.get(&p.pid) {
            for &ci in ch {
                let (cc, cpu, mem, t) = compute_rollup(ci, procs, children, memo, visiting);
                count += 1 + cc;
                sum_cpu += cpu;
                sum_mem = sum_mem.saturating_add(mem);
                sum_time = sum_time.saturating_add(t);
            }
        }
        visiting.remove(&p.pid);
        let r = (count, sum_cpu, sum_mem, sum_time);
        memo.insert(idx, r);
        r
    }

    let mut memo: HashMap<usize, Rollup> = HashMap::with_capacity(procs.len());
    let mut visiting = HashSet::new();
    for i in 0..procs.len() {
        compute_rollup(i, procs, &children, &mut memo, &mut visiting);
    }

    let sort_indices = |list: &mut Vec<usize>| {
        list.sort_by(|&ai, &bi| {
            let a = procs[ai];
            let b = procs[bi];
            let (_, ac, am, at) = memo
                .get(&ai)
                .copied()
                .unwrap_or((0, a.cpu, a.mem_bytes, a.cpu_time_ms));
            let (_, bc, bm, bt) = memo
                .get(&bi)
                .copied()
                .unwrap_or((0, b.cpu, b.mem_bytes, b.cpu_time_ms));
            compare_metrics(
                ac, am, at, &a.user, a.pid, bc, bm, bt, &b.user, b.pid, sort_key, sort_desc,
            )
        });
    };

    sort_indices(&mut roots);
    for ch in children.values_mut() {
        sort_indices(ch);
    }

    struct EmitCtx<'a, 'b> {
        procs: &'b [&'a ProcInfo],
        children: &'b HashMap<u32, Vec<usize>>,
        collapsed: &'b HashSet<u32>,
        memo: &'b HashMap<usize, Rollup>,
        out: Vec<ProcRow<'a>>,
        emitted: HashSet<u32>,
    }

    fn emit(ctx: &mut EmitCtx<'_, '_>, idx: usize, prefix: &str, is_root: bool, is_last: bool) {
        let p = ctx.procs[idx];
        if !ctx.emitted.insert(p.pid) {
            return;
        }
        let tree_prefix = if is_root {
            String::new()
        } else if is_last {
            format!("{prefix}└─ ")
        } else {
            format!("{prefix}├─ ")
        };
        let has_children = ctx.children.get(&p.pid).is_some_and(|v| !v.is_empty());
        let is_collapsed = has_children && ctx.collapsed.contains(&p.pid);
        let (child_count, eff_cpu, eff_mem, eff_time_ms) = if is_collapsed {
            ctx.memo
                .get(&idx)
                .copied()
                .unwrap_or((0, p.cpu, p.mem_bytes, p.cpu_time_ms))
        } else {
            let cnt = ctx.memo.get(&idx).map(|r| r.0).unwrap_or(0);
            (cnt, p.cpu, p.mem_bytes, p.cpu_time_ms)
        };
        ctx.out.push(ProcRow {
            proc: p,
            tree_prefix,
            collapsed: has_children.then_some(is_collapsed),
            child_count,
            eff_cpu,
            eff_mem,
            eff_time_ms,
        });
        if has_children && !is_collapsed {
            let child_prefix = if is_root {
                String::new()
            } else if is_last {
                format!("{prefix}   ")
            } else {
                format!("{prefix}│  ")
            };
            if let Some(ch) = ctx.children.get(&p.pid) {
                let len = ch.len();
                for (pos, &ci) in ch.iter().enumerate() {
                    emit(ctx, ci, &child_prefix, false, pos + 1 == len);
                }
            }
        }
    }

    let mut ctx = EmitCtx {
        procs,
        children: &children,
        collapsed,
        memo: &memo,
        out: Vec::with_capacity(procs.len()),
        emitted: HashSet::with_capacity(procs.len()),
    };
    let root_len = roots.len();
    for (pos, ri) in roots.into_iter().enumerate() {
        emit(&mut ctx, ri, "", true, pos + 1 == root_len);
    }
    ctx.out
}

fn build_detail(procs: &[ProcInfo], target: u32, ports: Vec<u16>) -> Option<ProcDetail> {
    let p = procs.iter().find(|p| p.pid == target)?;
    let parent_name = procs
        .iter()
        .find(|x| x.pid == p.ppid)
        .map(|x| x.name.clone())
        .unwrap_or_else(|| "—".to_string());
    let (io_read_bytes, io_write_bytes) = match read_disk_io(target) {
        Some((r, w)) => (Some(r), Some(w)),
        None => (None, None),
    };
    let (cwd, cwd_raw) = read_cwd_pair(target);
    Some(ProcDetail {
        pid: p.pid,
        ppid: p.ppid,
        name: p.name.clone(),
        status: p.status.to_string(),
        run_time_secs: p.run_time_secs,
        io_read_bytes,
        io_write_bytes,
        parent_name,
        user: p.user.clone(),
        threads: read_thread_count(target),
        cpu: p.cpu,
        mem_bytes: p.mem_bytes,
        full_cmd: p.full_cmd.clone(),
        exe_path: read_exe_path(target),
        cwd,
        cwd_raw,
        ports,
        alive: true,
    })
}

pub struct ProcessState {
    pub procs: Vec<ProcInfo>,
    cpu_hist: HashMap<u32, Vec<f32>>,
    pub inspected: Option<ProcDetail>,
    pub inspected_cpu_hist: Vec<f32>,
    inspected_pid: Arc<AtomicU32>,
    pub selected: usize,
    pub scroll: Cell<usize>,
    pub table_rect: Cell<Rect>,
    pub user_col_x: Cell<u16>,
    pub time_col_x: Cell<u16>,
    pub cpu_col_x: Cell<u16>,
    pub mem_col_x: Cell<u16>,
    pub parent_rect: Cell<Rect>,
    pub cmd_row_rect: Cell<Rect>,
    pub exe_row_rect: Cell<Rect>,
    pub cwd_row_rect: Cell<Rect>,
    pub inspector_rect: Cell<Rect>,
    pub inspect_val_w: Cell<usize>,
    pub overview_rect: Cell<Rect>,
    pub overview_scroll: Cell<usize>,
    pub filter: String,
    pub filter_mode: bool,
    pub sort_key: SortKey,
    pub sort_desc: bool,
    pub paused: bool,
    paused_flag: Arc<AtomicBool>,
    pub follow_pid: Option<u32>,
    pub only_mine: bool,
    pub current_user: String,
    pub tree_mode: bool,
    pub collapsed: HashSet<u32>,
    pub inspect_field: InspectField,
    pub inspect_hscroll: usize,
    pub confirm_kill: Option<(u32, String)>,
    notice: Option<(String, bool, Instant)>,
    wake_seq: Arc<AtomicU64>,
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
        let wake_seq = Arc::new(AtomicU64::new(0));
        let wake_c = wake_seq.clone();
        let paused_flag = Arc::new(AtomicBool::new(false));
        let paused_c = paused_flag.clone();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut users = UserCache::new();
            let mut cmd_cache: HashMap<u32, CmdCacheEntry> = HashMap::new();
            let mut last_inspected = NO_PID;
            let mut last_wake = wake_c.load(Ordering::Relaxed);
            let mut cached_ports_pid = NO_PID;
            let mut cached_ports: Vec<u16> = Vec::new();
            let mut ticks_since_ports = 0u8;

            let mut fetch_ports = |target: u32| -> Vec<u16> {
                if target == NO_PID {
                    cached_ports_pid = NO_PID;
                    cached_ports.clear();
                    ticks_since_ports = 0;
                    return Vec::new();
                }
                if target != cached_ports_pid || ticks_since_ports >= 2 {
                    cached_ports_pid = target;
                    cached_ports = read_listening_ports(target);
                    ticks_since_ports = 0;
                } else {
                    ticks_since_ports += 1;
                }
                cached_ports.clone()
            };

            // Collect and send an initial snapshot immediately on startup.
            if let Some(v) = collect_snapshot(&mut cmd_cache, &mut users) {
                let target = insp_c.load(Ordering::Relaxed);
                last_inspected = target;
                let detail = (target != NO_PID)
                    .then(|| {
                        let ports = fetch_ports(target);
                        build_detail(&v, target, ports)
                    })
                    .flatten();
                if tx.send((v, detail)).is_err() {
                    return;
                }
            }

            while rc.load(Ordering::Relaxed) {
                let mut waited = 0u64;
                while rc.load(Ordering::Relaxed) {
                    if paused_c.load(Ordering::Relaxed) {
                        thread::sleep(Duration::from_millis(100));
                        continue;
                    }
                    if waited >= ic.load(Ordering::Relaxed).max(500) {
                        break;
                    }
                    if insp_c.load(Ordering::Relaxed) != last_inspected
                        || wake_c.load(Ordering::Relaxed) != last_wake
                    {
                        break;
                    }
                    let sleep_ms = ic.load(Ordering::Relaxed).max(500);
                    let step = sleep_ms.saturating_sub(waited).min(100);
                    if step == 0 {
                        break;
                    }
                    thread::sleep(Duration::from_millis(step));
                    waited += step;
                }
                if !rc.load(Ordering::Relaxed) {
                    break;
                }
                last_wake = wake_c.load(Ordering::Relaxed);
                let Some(v) = collect_snapshot(&mut cmd_cache, &mut users) else {
                    continue;
                };
                let target = insp_c.load(Ordering::Relaxed);
                last_inspected = target;
                let detail = (target != NO_PID)
                    .then(|| {
                        let ports = fetch_ports(target);
                        build_detail(&v, target, ports)
                    })
                    .flatten();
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
            table_rect: Cell::new(Rect::default()),
            user_col_x: Cell::new(0),
            time_col_x: Cell::new(0),
            cpu_col_x: Cell::new(0),
            mem_col_x: Cell::new(0),
            parent_rect: Cell::new(Rect::default()),
            cmd_row_rect: Cell::new(Rect::default()),
            exe_row_rect: Cell::new(Rect::default()),
            cwd_row_rect: Cell::new(Rect::default()),
            inspector_rect: Cell::new(Rect::default()),
            inspect_val_w: Cell::new(0),
            overview_rect: Cell::new(Rect::default()),
            overview_scroll: Cell::new(0),
            filter: String::new(),
            filter_mode: false,
            sort_key: SortKey::Cpu,
            sort_desc: true,
            paused: false,
            paused_flag,
            follow_pid: None,
            only_mine: false,
            current_user: current_username(),
            tree_mode: false,
            collapsed: HashSet::new(),
            inspect_field: InspectField::Cmd,
            inspect_hscroll: 0,
            confirm_kill: None,
            notice: None,
            wake_seq,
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

    pub fn sort_label(&self) -> &'static str {
        match self.sort_key {
            SortKey::Cpu => "CPU",
            SortKey::Mem => "MEM",
            SortKey::Time => "TIME",
            SortKey::User => "USER",
        }
    }

    pub fn set_sort(&mut self, key: SortKey) {
        if self.sort_key == key {
            self.sort_desc = !self.sort_desc;
        } else {
            self.sort_key = key;
            self.sort_desc = !matches!(key, SortKey::User);
        }
        self.sort_now();
    }

    pub fn cycle_sort(&mut self) {
        let next = match self.sort_key {
            SortKey::Cpu => SortKey::Mem,
            SortKey::Mem => SortKey::Time,
            SortKey::Time => SortKey::User,
            SortKey::User => SortKey::Cpu,
        };
        self.sort_key = next;
        self.sort_desc = !matches!(next, SortKey::User);
        self.sort_now();
    }

    pub fn sort_now(&mut self) {
        let key = self.sort_key;
        let desc = self.sort_desc;
        self.procs.sort_by(|a, b| {
            compare_metrics(
                a.cpu,
                a.mem_bytes,
                a.cpu_time_ms,
                &a.user,
                a.pid,
                b.cpu,
                b.mem_bytes,
                b.cpu_time_ms,
                &b.user,
                b.pid,
                key,
                desc,
            )
        });
        self.sync_follow();
    }

    fn sync_follow(&mut self) {
        if let Some(pid) = self.follow_pid
            && let Some(pos) = self.rows().iter().position(|r| r.proc.pid == pid)
        {
            self.selected = pos;
        }
    }

    pub fn toggle_pause(&mut self) {
        self.paused = !self.paused;
        self.paused_flag.store(self.paused, Ordering::Relaxed);
        if !self.paused {
            self.wake_seq.fetch_add(1, Ordering::Relaxed);
            self.set_notice("Resumed", false);
        }
    }

    pub fn toggle_follow(&mut self) {
        if self.follow_pid.is_some() {
            self.follow_pid = None;
            self.set_notice("Follow off", false);
        } else if let Some((pid, name)) = self.selected_proc().map(|p| (p.pid, p.name.clone())) {
            self.follow_pid = Some(pid);
            self.set_notice(format!("Following {name} ({pid})"), false);
        }
    }

    pub fn toggle_only_mine(&mut self) {
        let keep_pid = self.follow_pid.or_else(|| self.selected_proc().map(|p| p.pid));
        self.only_mine = !self.only_mine;
        self.selected = 0;
        if let Some(pid) = keep_pid
            && let Some(pos) = self.rows().iter().position(|r| r.proc.pid == pid)
        {
            self.selected = pos;
        }
        let msg = if self.only_mine {
            format!("Filter: only {}", self.current_user)
        } else {
            "Filter: all users".to_string()
        };
        self.set_notice(msg, false);
    }

    pub fn toggle_tree(&mut self) {
        let keep_pid = self.selected_proc().map(|p| p.pid);
        self.tree_mode = !self.tree_mode;
        if let Some(pid) = keep_pid
            && let Some(pos) = self.rows().iter().position(|r| r.proc.pid == pid)
        {
            self.selected = pos;
        } else {
            self.selected = self.selected.min(self.view_len().saturating_sub(1));
        }
        let msg = if self.tree_mode {
            "Tree view (←/→ collapse/expand)"
        } else {
            "List view"
        };
        self.set_notice(msg, false);
    }

    pub fn toggle_collapse_pid(&mut self, pid: u32) {
        if !self.collapsed.remove(&pid) {
            self.collapsed.insert(pid);
        }
        if let Some(pos) = self.rows().iter().position(|r| r.proc.pid == pid) {
            self.selected = pos;
        } else {
            self.selected = self.selected.min(self.view_len().saturating_sub(1));
        }
    }

    pub fn collapse_selected(&mut self) {
        if !self.tree_mode {
            return;
        }
        let (pid, ppid, collapsed) = {
            let rows = self.rows();
            let Some(row) = rows.get(self.selected) else {
                return;
            };
            (row.proc.pid, row.proc.ppid, row.collapsed)
        };
        if collapsed == Some(false) {
            self.collapsed.insert(pid);
            if let Some(pos) = self.rows().iter().position(|r| r.proc.pid == pid) {
                self.selected = pos;
            }
        } else if ppid > 0
            && let Some(pos) = self.rows().iter().position(|r| r.proc.pid == ppid)
        {
            self.selected = pos;
        }
    }

    pub fn expand_selected(&mut self) {
        if !self.tree_mode {
            return;
        }
        let (pid, collapsed) = {
            let rows = self.rows();
            let Some(row) = rows.get(self.selected) else {
                return;
            };
            (row.proc.pid, row.collapsed)
        };
        if collapsed == Some(true) {
            self.collapsed.remove(&pid);
            if let Some(pos) = self.rows().iter().position(|r| r.proc.pid == pid) {
                self.selected = pos;
            }
        }
    }

    fn has_distinct_exe(d: &ProcDetail) -> bool {
        d.exe_path
            .as_deref()
            .is_some_and(|exe| !exe.is_empty() && !d.full_cmd.starts_with(exe))
    }

    fn inspect_field_text(&self, field: InspectField) -> Option<String> {
        let d = self.inspected.as_ref()?;
        match field {
            InspectField::Cmd => Some(d.full_cmd.clone()),
            InspectField::Exe => d.exe_path.as_deref().map(|exe| {
                let home = std::env::var("HOME").ok();
                shorten_home(exe, home.as_deref())
            }),
            InspectField::Cwd => Some(d.cwd.clone().unwrap_or_else(|| "—".to_string())),
        }
    }

    fn active_inspect_max_hscroll(&self) -> usize {
        let val_w = self.inspect_val_w.get();
        if val_w == 0 {
            return 0;
        }
        let Some(text) = self.inspect_field_text(self.inspect_field) else {
            return 0;
        };
        let len = text.chars().count();
        if len <= val_w {
            0
        } else {
            len.saturating_sub(val_w.saturating_sub(1))
        }
    }

    pub fn cycle_inspect_field(&mut self) {
        let has_exe = self.inspected.as_ref().is_some_and(Self::has_distinct_exe);
        self.inspect_field = match self.inspect_field {
            InspectField::Cmd => {
                if has_exe {
                    InspectField::Exe
                } else {
                    InspectField::Cwd
                }
            }
            InspectField::Exe => InspectField::Cwd,
            InspectField::Cwd => InspectField::Cmd,
        };
        self.inspect_hscroll = 0;
    }

    pub fn set_inspect_field(&mut self, field: InspectField) {
        self.inspect_field = field;
        self.inspect_hscroll = 0;
    }

    pub fn scroll_inspect_x(&mut self, delta: isize) {
        let next = (self.inspect_hscroll as isize + delta).max(0) as usize;
        if self.inspect_val_w.get() > 0 {
            self.inspect_hscroll = next.min(self.active_inspect_max_hscroll());
        } else {
            self.inspect_hscroll = next;
        }
    }

    pub fn scroll_inspector_wheel(&mut self, down: bool) {
        let Some(d) = self.inspected.as_ref() else {
            return;
        };
        let fields: &[InspectField] = if Self::has_distinct_exe(d) {
            &[InspectField::Cmd, InspectField::Exe, InspectField::Cwd]
        } else {
            &[InspectField::Cmd, InspectField::Cwd]
        };
        let cur_idx = fields
            .iter()
            .position(|&f| f == self.inspect_field)
            .unwrap_or(0);
        let max_h = self.active_inspect_max_hscroll();
        const STEP: usize = 12;
        if down {
            if self.inspect_hscroll < max_h {
                self.inspect_hscroll = (self.inspect_hscroll + STEP).min(max_h);
            } else if cur_idx + 1 < fields.len() {
                self.inspect_field = fields[cur_idx + 1];
                self.inspect_hscroll = 0;
            }
        } else if self.inspect_hscroll > 0 {
            self.inspect_hscroll = self.inspect_hscroll.saturating_sub(STEP);
        } else if cur_idx > 0 {
            self.inspect_field = fields[cur_idx - 1];
            self.inspect_hscroll = 0;
        }
    }

    #[cfg(test)]
    fn new_for_test() -> Self {
        let (_tx, rx) = mpsc::channel();
        Self {
            procs: Vec::new(),
            cpu_hist: HashMap::new(),
            inspected: None,
            inspected_cpu_hist: Vec::new(),
            inspected_pid: Arc::new(AtomicU32::new(NO_PID)),
            selected: 0,
            scroll: Cell::new(0),
            table_rect: Cell::new(Rect::default()),
            user_col_x: Cell::new(0),
            time_col_x: Cell::new(0),
            cpu_col_x: Cell::new(0),
            mem_col_x: Cell::new(0),
            parent_rect: Cell::new(Rect::default()),
            cmd_row_rect: Cell::new(Rect::default()),
            exe_row_rect: Cell::new(Rect::default()),
            cwd_row_rect: Cell::new(Rect::default()),
            inspector_rect: Cell::new(Rect::default()),
            inspect_val_w: Cell::new(0),
            overview_rect: Cell::new(Rect::default()),
            overview_scroll: Cell::new(0),
            filter: String::new(),
            filter_mode: false,
            sort_key: SortKey::Cpu,
            sort_desc: true,
            paused: false,
            paused_flag: Arc::new(AtomicBool::new(false)),
            follow_pid: None,
            only_mine: false,
            current_user: String::new(),
            tree_mode: false,
            collapsed: HashSet::new(),
            inspect_field: InspectField::Cmd,
            inspect_hscroll: 0,
            confirm_kill: None,
            notice: None,
            wake_seq: Arc::new(AtomicU64::new(0)),
            rx,
            running: Arc::new(AtomicBool::new(false)),
            interval_ms: Arc::new(AtomicU64::new(1000)),
        }
    }

    pub fn history(&self, pid: u32) -> &[f32] {
        self.cpu_hist.get(&pid).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn is_inspecting(&self) -> bool {
        self.inspected.is_some()
    }

    pub fn selected_proc(&self) -> Option<&ProcInfo> {
        self.rows().get(self.selected).map(|r| r.proc)
    }

    pub fn active_notice(&self) -> Option<(&str, bool)> {
        self.notice.as_ref().and_then(|(msg, is_err, ts)| {
            (ts.elapsed() < Duration::from_millis(2500)).then_some((msg.as_str(), *is_err))
        })
    }

    pub fn set_notice(&mut self, msg: impl Into<String>, is_err: bool) {
        self.notice = Some((msg.into(), is_err, Instant::now()));
    }

    pub fn request_kill_selected(&mut self) {
        let Some((pid, name)) = self.selected_proc().map(|p| (p.pid, p.name.clone())) else {
            return;
        };
        if pid <= 1 || pid == std::process::id() {
            self.set_notice("Protected process", true);
            return;
        }
        self.confirm_kill = Some((pid, name));
    }

    pub fn cancel_kill(&mut self) {
        self.confirm_kill = None;
    }

    pub fn execute_kill(&mut self, force: bool) {
        let Some((pid, name)) = self.confirm_kill.take() else {
            return;
        };
        let (sig, label) = if force {
            (libc::SIGKILL, "SIGKILL")
        } else {
            (libc::SIGTERM, "SIGTERM")
        };
        let ret = unsafe { libc::kill(pid as libc::pid_t, sig) };
        if ret == 0 {
            self.wake_seq.fetch_add(1, Ordering::Relaxed);
            self.set_notice(format!("Sent {label} to {name} ({pid})"), false);
        } else {
            match std::io::Error::last_os_error().raw_os_error() {
                Some(libc::EPERM) => self.set_notice("Permission denied (requires sudo)", true),
                Some(libc::ESRCH) => {
                    self.set_notice(format!("{name} ({pid}) already exited"), true);
                }
                _ => self.set_notice("Kill failed", true),
            }
        }
    }

    pub fn copy_selected(&mut self) {
        let (text, label) = if let Some(ref d) = self.inspected {
            match self.inspect_field {
                InspectField::Cmd => (d.full_cmd.clone(), "Copied CMD"),
                InspectField::Exe => (
                    d.exe_path
                        .clone()
                        .unwrap_or_else(|| d.full_cmd.clone()),
                    "Copied EXE",
                ),
                InspectField::Cwd => match d.cwd_raw.clone() {
                    Some(cwd) => (cwd, "Copied CWD"),
                    None => {
                        self.set_notice("CWD unavailable", true);
                        return;
                    }
                },
            }
        } else {
            let Some((pid, name, full_cmd)) = self
                .selected_proc()
                .map(|p| (p.pid, p.name.clone(), p.full_cmd.clone()))
            else {
                return;
            };
            let t = if !full_cmd.is_empty() {
                full_cmd
            } else {
                read_exe_path(pid).unwrap_or(name)
            };
            (t, "Copied command to clipboard")
        };
        let ok = Command::new("/usr/bin/pbcopy")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .and_then(|mut child| {
                if let Some(mut stdin) = child.stdin.take() {
                    stdin.write_all(text.as_bytes())?;
                }
                child.wait()
            })
            .is_ok_and(|s| s.success());
        if ok {
            self.set_notice(label, false);
        } else {
            self.set_notice("Clipboard copy failed", true);
        }
    }

    pub fn reveal_selected_in_finder(&mut self) {
        if let Some(ref d) = self.inspected
            && self.inspect_field == InspectField::Cwd
        {
            let Some(dir) = d.cwd_raw.clone().filter(|p| Path::new(p).exists()) else {
                self.set_notice("CWD unavailable", true);
                return;
            };
            let ok = Command::new("/usr/bin/open")
                .arg(&dir)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .is_ok();
            if ok {
                self.set_notice("Opened CWD in Finder", false);
            } else {
                self.set_notice("Failed to open Finder", true);
            }
            return;
        }
        let Some(pid) = self.selected_proc().map(|p| p.pid) else {
            return;
        };
        let Some(path) = read_exe_path(pid).filter(|p| Path::new(p).exists()) else {
            self.set_notice("Executable path unavailable", true);
            return;
        };
        let ok = Command::new("/usr/bin/open")
            .args(["-R", &path])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok();
        if ok {
            self.set_notice("Revealed in Finder", false);
        } else {
            self.set_notice("Failed to open Finder", true);
        }
    }

    pub fn inspect_pid(&mut self, pid: u32) {
        let Some(p) = self.procs.iter().find(|p| p.pid == pid).cloned() else {
            return;
        };
        if let Some(pos) = self.rows().iter().position(|r| r.proc.pid == pid) {
            self.selected = pos;
        }
        self.inspected_cpu_hist = self.history(p.pid).to_vec();
        let parent_name = self
            .procs
            .iter()
            .find(|x| x.pid == p.ppid)
            .map(|x| x.name.clone())
            .unwrap_or_else(|| "—".to_string());
        let (io_read_bytes, io_write_bytes) = match read_disk_io(p.pid) {
            Some((r, w)) => (Some(r), Some(w)),
            None => (None, None),
        };
        let (cwd, cwd_raw) = read_cwd_pair(p.pid);
        self.inspected = Some(ProcDetail {
            pid: p.pid,
            ppid: p.ppid,
            name: p.name,
            status: p.status.to_string(),
            run_time_secs: p.run_time_secs,
            io_read_bytes,
            io_write_bytes,
            parent_name,
            user: p.user,
            threads: read_thread_count(p.pid),
            cpu: p.cpu,
            mem_bytes: p.mem_bytes,
            full_cmd: p.full_cmd,
            exe_path: read_exe_path(p.pid),
            cwd,
            cwd_raw,
            ports: Vec::new(),
            alive: true,
        });
        self.follow_pid = Some(p.pid);
        self.inspect_field = InspectField::Cmd;
        self.inspect_hscroll = 0;
        self.inspected_pid.store(p.pid, Ordering::Relaxed);
    }

    pub fn toggle_inspect_selected(&mut self) {
        let Some(pid) = self.selected_proc().map(|p| p.pid) else {
            return;
        };
        if self.inspected.as_ref().is_some_and(|d| d.pid == pid) {
            self.close_inspector();
            return;
        }
        self.inspect_pid(pid);
    }

    pub fn inspect_parent(&mut self) {
        let ppid = self
            .inspected
            .as_ref()
            .map(|d| d.ppid)
            .or_else(|| self.selected_proc().map(|p| p.ppid))
            .unwrap_or(0);
        if ppid == 0 || !self.procs.iter().any(|p| p.pid == ppid) {
            self.set_notice("Parent process not found", true);
            return;
        }
        if let Some(parent) = self.procs.iter().find(|p| p.pid == ppid)
            && self.only_mine
            && parent.user != self.current_user
        {
            self.only_mine = false;
        }
        // Expand any collapsed ancestors so the parent becomes visible in tree mode.
        let mut cur = ppid;
        let mut guard = 0usize;
        while cur > 0 && guard < 64 {
            guard += 1;
            self.collapsed.remove(&cur);
            if let Some(next) = self.procs.iter().find(|p| p.pid == cur).map(|p| p.ppid) {
                if next == cur {
                    break;
                }
                cur = next;
            } else {
                break;
            }
        }
        self.inspect_pid(ppid);
    }

    pub fn close_inspector(&mut self) {
        self.inspected_pid.store(NO_PID, Ordering::Relaxed);
        self.inspected = None;
        self.inspected_cpu_hist.clear();
        self.follow_pid = None;
        self.inspect_hscroll = 0;
    }

    pub fn poll(&mut self) {
        let mut latest = None;
        while let Ok(msg) = self.rx.try_recv() {
            latest = Some(msg);
        }
        if self.paused {
            return;
        }
        if let Some((v, detail)) = latest {
            self.procs = v;
            let active: HashSet<u32> = self.procs.iter().map(|p| p.pid).collect();
            self.cpu_hist.retain(|pid, _| active.contains(pid));
            self.collapsed.retain(|pid| active.contains(pid));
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
            self.sync_follow();
            self.selected = self.selected.min(self.view_len().saturating_sub(1));
        }
    }

    pub fn view(&self) -> Vec<&ProcInfo> {
        let q = (!self.filter.is_empty()).then(|| self.filter.to_lowercase());
        self.procs
            .iter()
            .filter(|p| {
                if self.only_mine && p.user != self.current_user {
                    return false;
                }
                match q.as_deref() {
                    Some(q) => {
                        p.name.to_lowercase().contains(q)
                            || p.args.to_lowercase().contains(q)
                            || p.user.to_lowercase().contains(q)
                    }
                    None => true,
                }
            })
            .collect()
    }

    pub fn rows(&self) -> Vec<ProcRow<'_>> {
        let filtered = self.view();
        if !self.tree_mode {
            return filtered
                .into_iter()
                .map(|p| ProcRow {
                    proc: p,
                    tree_prefix: String::new(),
                    collapsed: None,
                    child_count: 0,
                    eff_cpu: p.cpu,
                    eff_mem: p.mem_bytes,
                    eff_time_ms: p.cpu_time_ms,
                })
                .collect();
        }
        build_tree_rows(&filtered, &self.collapsed, self.sort_key, self.sort_desc)
    }

    pub fn view_len(&self) -> usize {
        self.rows().len()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_cputime_ms_handles_mac_ps_formats() {
        assert_eq!(parse_cputime_ms("0:00.00"), 0);
        assert_eq!(parse_cputime_ms("1:05.43"), 65_430);
        assert_eq!(parse_cputime_ms("76:21.88"), 4_581_880);
        assert_eq!(parse_cputime_ms("1:01:01"), 3_661_000);
        assert_eq!(parse_cputime_ms("2-01:02:03"), 176_523_000);
        assert_eq!(parse_cputime_ms("0:01.5"), 1_500);
        assert_eq!(parse_cputime_ms("0:01.09"), 1_090);
    }

    #[test]
    fn parse_etime_secs_handles_mac_ps_formats() {
        assert_eq!(parse_etime_secs("00:03"), 3);
        assert_eq!(parse_etime_secs("34:28"), 2_068);
        assert_eq!(parse_etime_secs("05:44:51"), 20_691);
        assert_eq!(parse_etime_secs("2-05:44:51"), 193_491);
    }

    #[test]
    fn parse_state_maps_leading_flag() {
        assert_eq!(parse_state("Ss"), "Sleeping");
        assert_eq!(parse_state("R+"), "Running");
        assert_eq!(parse_state("I"), "Idle");
        assert_eq!(parse_state("T"), "Stopped");
        assert_eq!(parse_state("Z"), "Zombie");
        assert_eq!(parse_state(""), "Other");
    }

    #[test]
    fn split_name_args_handles_spaces_symlinks_bare_and_fallback() {
        // Exact app path containing spaces + arguments
        let (name, args, full) = split_name_args(
            "/Applications/Visual Studio Code.app/Contents/Frameworks/Code Helper (Renderer).app/Contents/MacOS/Code Helper (Renderer) --type=renderer --lang=en-US",
            Some("/Applications/Visual Studio Code.app/Contents/Frameworks/Code Helper (Renderer).app/Contents/MacOS/Code Helper (Renderer)"),
        );
        assert_eq!(name, "Code Helper (Renderer)");
        assert_eq!(args, "--type=renderer --lang=en-US");
        assert!(full.starts_with("/Applications/Visual Studio Code.app"));

        // Symlinked argv[0] for WindowServer
        let (name, args, _) = split_name_args(
            "/System/Library/PrivateFrameworks/SkyLight.framework/Resources/WindowServer -daemon",
            Some("/System/Library/PrivateFrameworks/SkyLight.framework/Versions/A/Resources/WindowServer"),
        );
        assert_eq!(name, "WindowServer");
        assert_eq!(args, "-daemon");

        // Bare argv[0]
        let (name, args, _) = split_name_args(
            "endpointsecurityd",
            Some("/usr/libexec/endpointsecurityd"),
        );
        assert_eq!(name, "endpointsecurityd");
        assert_eq!(args, "");

        // Fallback without exe_path
        let (name, args, _) = split_name_args("-zsh", None);
        assert_eq!(name, "-zsh");
        assert_eq!(args, "");

        let (name, args, _) = split_name_args("/opt/homebrew/bin/herdr server", None);
        assert_eq!(name, "herdr");
        assert_eq!(args, "server");
    }

    #[test]
    fn parse_ps_row_with_and_without_cmd() {
        let line_no_cmd = "  428     1    88 Ss   05:34:01  76:06.56   8.0 177760";
        let (row, cmd) = parse_ps_row(line_no_cmd, false).unwrap();
        assert_eq!(
            row,
            PsRow {
                pid: 428,
                ppid: 1,
                uid: 88,
                status: "Sleeping",
                run_time_secs: 20_041,
                cpu_time_ms: 4_566_560,
                cpu: 8.0,
                mem_bytes: 177_760 * 1024,
            }
        );
        assert_eq!(cmd, None);

        let line_with_cmd =
            " 2650  2637   501 S    05:32:42   6:36.87   0.0  92944 /Applications/Visual Studio Code.app/Contents/MacOS/Code --flag one";
        let (row, cmd) = parse_ps_row(line_with_cmd, true).unwrap();
        assert_eq!(row.pid, 2650);
        assert_eq!(row.ppid, 2637);
        assert_eq!(row.uid, 501);
        assert_eq!(row.mem_bytes, 92_944 * 1024);
        assert_eq!(
            cmd,
            Some("/Applications/Visual Studio Code.app/Contents/MacOS/Code --flag one")
        );
    }

    #[test]
    fn shorten_home_abbreviates_prefix_cleanly() {
        assert_eq!(shorten_home("/Users/palmachris7", Some("/Users/palmachris7")), "~");
        assert_eq!(
            shorten_home("/Users/palmachris7/Projects", Some("/Users/palmachris7")),
            "~/Projects"
        );
        assert_eq!(
            shorten_home("/Users/palmachris7/Projects", Some("/Users/palmachris7/")),
            "~/Projects"
        );
        assert_eq!(
            shorten_home("/Users/palmachris72/foo", Some("/Users/palmachris7")),
            "/Users/palmachris72/foo"
        );
        assert_eq!(
            shorten_home("/opt/homebrew/bin", Some("/Users/palmachris7")),
            "/opt/homebrew/bin"
        );
        assert_eq!(shorten_home("/Users/palmachris7/Projects", None), "/Users/palmachris7/Projects");
    }

    #[test]
    fn parse_lsof_ports_extracts_unique_sorted_ports() {
        let sample = "p679\nf33\nn*:7000\nf34\nn*:7000\nn127.0.0.1:3000\nn[::1]:3000\nn*:5000\n";
        assert_eq!(parse_lsof_ports(sample), vec![3000, 5000, 7000]);
        assert_eq!(parse_lsof_ports(""), Vec::<u16>::new());
    }

    #[test]
    fn build_tree_rows_rolls_up_collapsed_family_metrics() {
        let parent = ProcInfo {
            pid: 100,
            ppid: 1,
            name: "Code".into(),
            args: String::new(),
            full_cmd: "Code".into(),
            user: "me".into(),
            status: "Sleeping",
            run_time_secs: 60,
            cpu_time_ms: 1000,
            cpu: 1.5,
            mem_bytes: 100,
        };
        let c1 = ProcInfo {
            pid: 101,
            ppid: 100,
            name: "Helper A".into(),
            args: String::new(),
            full_cmd: "Helper A".into(),
            user: "me".into(),
            status: "Sleeping",
            run_time_secs: 50,
            cpu_time_ms: 2000,
            cpu: 3.0,
            mem_bytes: 250,
        };
        let c2 = ProcInfo {
            pid: 102,
            ppid: 100,
            name: "Helper B".into(),
            args: String::new(),
            full_cmd: "Helper B".into(),
            user: "me".into(),
            status: "Sleeping",
            run_time_secs: 50,
            cpu_time_ms: 500,
            cpu: 0.5,
            mem_bytes: 150,
        };
        let list = vec![&parent, &c1, &c2];

        let expanded = build_tree_rows(&list, &HashSet::new(), SortKey::Cpu, true);
        assert_eq!(expanded.len(), 3);
        assert_eq!(expanded[0].collapsed, Some(false));
        assert_eq!(expanded[0].eff_cpu, 1.5);
        assert_eq!(expanded[1].proc.pid, 101);
        assert_eq!(expanded[1].tree_prefix, "├─ ");
        assert_eq!(expanded[2].proc.pid, 102);
        assert_eq!(expanded[2].tree_prefix, "└─ ");

        let mut collapsed_set = HashSet::new();
        collapsed_set.insert(100);
        let collapsed = build_tree_rows(&list, &collapsed_set, SortKey::Cpu, true);
        assert_eq!(collapsed.len(), 1);
        assert_eq!(collapsed[0].collapsed, Some(true));
        assert_eq!(collapsed[0].child_count, 2);
        assert_eq!(collapsed[0].eff_cpu, 5.0);
        assert_eq!(collapsed[0].eff_mem, 500);
        assert_eq!(collapsed[0].eff_time_ms, 3500);
    }

    #[test]
    fn compare_metrics_supports_all_sort_keys_and_direction() {
        assert_eq!(
            compare_metrics(1.0, 200, 10, "root", 1, 2.0, 100, 20, "alice", 2, SortKey::Cpu, true),
            std::cmp::Ordering::Greater
        );
        assert_eq!(
            compare_metrics(1.0, 200, 10, "root", 1, 2.0, 100, 20, "alice", 2, SortKey::Mem, true),
            std::cmp::Ordering::Less
        );
        assert_eq!(
            compare_metrics(1.0, 200, 10, "root", 1, 2.0, 100, 20, "alice", 2, SortKey::Time, true),
            std::cmp::Ordering::Greater
        );
        assert_eq!(
            compare_metrics(1.0, 200, 10, "root", 1, 2.0, 100, 20, "alice", 2, SortKey::User, false),
            std::cmp::Ordering::Greater
        );
        assert_eq!(
            compare_metrics(1.0, 200, 10, "root", 1, 2.0, 100, 20, "alice", 2, SortKey::User, true),
            std::cmp::Ordering::Less
        );
    }

    #[test]
    fn build_tree_rows_keeps_order_stable_when_expanding_or_collapsing() {
        let herdr = ProcInfo {
            pid: 10,
            ppid: 1,
            name: "herdr".into(),
            args: String::new(),
            full_cmd: "herdr".into(),
            user: "me".into(),
            status: "Sleeping",
            run_time_secs: 60,
            cpu_time_ms: 1000,
            cpu: 0.1,
            mem_bytes: 100,
        };
        let worker = ProcInfo {
            pid: 11,
            ppid: 10,
            name: "worker".into(),
            args: String::new(),
            full_cmd: "worker".into(),
            user: "me".into(),
            status: "Running",
            run_time_secs: 50,
            cpu_time_ms: 2000,
            cpu: 9.0,
            mem_bytes: 200,
        };
        let other = ProcInfo {
            pid: 20,
            ppid: 1,
            name: "other".into(),
            args: String::new(),
            full_cmd: "other".into(),
            user: "me".into(),
            status: "Running",
            run_time_secs: 50,
            cpu_time_ms: 500,
            cpu: 3.0,
            mem_bytes: 150,
        };
        let list = vec![&herdr, &worker, &other];

        let mut collapsed_set = HashSet::new();
        collapsed_set.insert(10);
        let collapsed = build_tree_rows(&list, &collapsed_set, SortKey::Cpu, true);
        assert_eq!(collapsed[0].proc.pid, 10);
        assert_eq!(collapsed[1].proc.pid, 20);

        let expanded = build_tree_rows(&list, &HashSet::new(), SortKey::Cpu, true);
        assert_eq!(expanded[0].proc.pid, 10);
        assert_eq!(expanded[1].proc.pid, 11);
        assert_eq!(expanded[2].proc.pid, 20);
    }

    #[test]
    fn scroll_inspector_wheel_scrolls_long_field_then_switches_fields() {
        let mut st = ProcessState::new_for_test();
        st.inspected = Some(ProcDetail {
            pid: 10,
            ppid: 1,
            name: "foo".into(),
            status: "Running".into(),
            run_time_secs: 10,
            io_read_bytes: None,
            io_write_bytes: None,
            parent_name: "launchd".into(),
            user: "me".into(),
            threads: Some(2),
            cpu: 1.0,
            mem_bytes: 1024,
            full_cmd: "a".repeat(30),
            exe_path: Some("/usr/bin/foo".into()),
            cwd: Some("~/Projects/very-long-directory-name-here".into()),
            cwd_raw: None,
            ports: Vec::new(),
            alive: true,
        });
        st.inspect_val_w.set(16);

        assert_eq!(st.inspect_field, InspectField::Cmd);
        assert_eq!(st.inspect_hscroll, 0);

        st.scroll_inspector_wheel(true);
        assert_eq!(st.inspect_field, InspectField::Cmd);
        assert_eq!(st.inspect_hscroll, 12);

        st.scroll_inspector_wheel(true);
        assert_eq!(st.inspect_field, InspectField::Cmd);
        assert_eq!(st.inspect_hscroll, 15);

        st.scroll_inspector_wheel(true);
        assert_eq!(st.inspect_field, InspectField::Exe);
        assert_eq!(st.inspect_hscroll, 0);

        // Exe fits within 16 chars (max_h = 0), so next down switches directly to Cwd.
        st.scroll_inspector_wheel(true);
        assert_eq!(st.inspect_field, InspectField::Cwd);
        assert_eq!(st.inspect_hscroll, 0);

        // Scroll Cwd horizontally and verify clamping with no wrap.
        st.scroll_inspector_wheel(true);
        assert_eq!(st.inspect_field, InspectField::Cwd);
        assert_eq!(st.inspect_hscroll, 12);

        st.scroll_inspector_wheel(true);
        assert_eq!(st.inspect_field, InspectField::Cwd);
        assert_eq!(st.inspect_hscroll, 24);

        st.scroll_inspector_wheel(true);
        assert_eq!(st.inspect_field, InspectField::Cwd);
        assert_eq!(st.inspect_hscroll, 25);

        st.scroll_inspector_wheel(true);
        assert_eq!(st.inspect_field, InspectField::Cwd);
        assert_eq!(st.inspect_hscroll, 25);

        // Scroll up unwinds Cwd hscroll, then switches Cwd -> Exe -> Cmd without wrapping.
        st.scroll_inspector_wheel(false);
        assert_eq!(st.inspect_field, InspectField::Cwd);
        assert_eq!(st.inspect_hscroll, 13);

        st.scroll_inspector_wheel(false);
        assert_eq!(st.inspect_field, InspectField::Cwd);
        assert_eq!(st.inspect_hscroll, 1);

        st.scroll_inspector_wheel(false);
        assert_eq!(st.inspect_field, InspectField::Cwd);
        assert_eq!(st.inspect_hscroll, 0);

        st.scroll_inspector_wheel(false);
        assert_eq!(st.inspect_field, InspectField::Exe);
        assert_eq!(st.inspect_hscroll, 0);

        st.scroll_inspector_wheel(false);
        assert_eq!(st.inspect_field, InspectField::Cmd);
        assert_eq!(st.inspect_hscroll, 0);

        st.scroll_inspector_wheel(false);
        assert_eq!(st.inspect_field, InspectField::Cmd);
        assert_eq!(st.inspect_hscroll, 0);
    }
}
