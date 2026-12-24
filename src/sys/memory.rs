// Apple-style memory accounting (Activity Monitor math).
// macmon's ram_usage = active+inactive+wire+speculative+compressor-purgeable-external
// counts reclaimable file cache as "used", so it reads high vs Activity Monitor.
// Correct formula (see mactop native_stats.go activityMonitorMemoryUsed):
//   Used = App + Wired + Compressed, App = internal - purgeable
// Cached ≈ inactive + purgeable + speculative (reclaimable file cache).
use std::ffi::CString;

#[derive(Clone, Default)]
pub struct AppleMem {
    pub total: u64,
    pub used: u64,
    pub app: u64,
    pub wired: u64,
    pub compressed: u64,
    pub cached: u64,
    pub free: u64,
    pub swap_total: u64,
    pub swap_used: u64,
    /// kern.memorystatus_vm_pressure_level: 1 Normal, 2 Warning, 4 Critical, 0 unknown.
    pub pressure: i32,
}

impl AppleMem {
    pub fn used_pct(&self) -> f32 {
        if self.total == 0 {
            0.0
        } else {
            self.used as f32 / self.total as f32 * 100.0
        }
    }

    /// Continuous Apple Activity Monitor-style memory pressure (0..100).
    /// macOS's `kern.memorystatus_vm_pressure_level` only reports 3 discrete
    /// buckets (1 Normal, 2 Warning, 4 Critical), so we combine used,
    /// compressed and swap ratios within each bucket for a live curve.
    pub fn pressure_level(&self) -> f32 {
        let total = self.total.max(1) as f32;
        let used_r = (self.used as f32 / total).clamp(0.0, 1.0);
        let comp_r = (self.compressed as f32 / total).clamp(0.0, 1.0);
        let swap_r = if self.swap_total > 0 {
            (self.swap_used as f32 / self.swap_total as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let raw = ((used_r * 0.65) + (comp_r * 0.55) + (swap_r * 0.25)) * 100.0;
        match self.pressure {
            4 => raw.clamp(80.0, 100.0),
            2 => raw.clamp(55.0, 79.0),
            1 => raw.clamp(5.0, 54.0),
            _ => raw.clamp(0.0, 100.0),
        }
    }

    pub fn pressure_str(&self) -> &'static str {
        match self.pressure {
            1 => "Normal",
            2 => "Warning",
            4 => "Critical",
            _ => "Unknown",
        }
    }
}

fn page_size() -> u64 {
    unsafe { libc::sysconf(libc::_SC_PAGESIZE) as u64 }
}

fn sysctl_u64(mib: &mut [i32]) -> Option<u64> {
    unsafe {
        let mut val: u64 = 0;
        let mut size = std::mem::size_of::<u64>();
        if libc::sysctl(
            mib.as_mut_ptr(),
            mib.len() as _,
            &mut val as *mut _ as *mut _,
            &mut size,
            std::ptr::null_mut(),
            0,
        ) == 0
        {
            Some(val)
        } else {
            None
        }
    }
}

fn pressure_level() -> i32 {
    let name = CString::new("kern.memorystatus_vm_pressure_level").unwrap();
    unsafe {
        let mut level: i32 = 0;
        let mut size = std::mem::size_of::<i32>();
        if libc::sysctlbyname(
            name.as_ptr(),
            &mut level as *mut _ as *mut _,
            &mut size,
            std::ptr::null_mut(),
            0,
        ) == 0
        {
            level
        } else {
            0
        }
    }
}

pub fn read() -> Option<AppleMem> {
    let total = sysctl_u64(&mut [libc::CTL_HW, libc::HW_MEMSIZE])?;
    let ps = page_size();

    let (wire, comp, anon, purge, inact, spec, free) = unsafe {
        let mut count: u32 = libc::HOST_VM_INFO64_COUNT as _;
        let mut stats: libc::vm_statistics64 = std::mem::zeroed();
        #[allow(deprecated)]
        let rc = libc::host_statistics64(
            libc::mach_host_self(),
            libc::HOST_VM_INFO64,
            &mut stats as *mut _ as *mut _,
            &mut count,
        );
        if rc != 0 {
            return None;
        }
        (
            stats.wire_count as u64,
            stats.compressor_page_count as u64,
            stats.internal_page_count as u64,
            stats.purgeable_count as u64,
            stats.inactive_count as u64,
            stats.speculative_count as u64,
            stats.free_count as u64 * ps,
        )
    };

    let (swap_used, swap_total) = unsafe {
        let mut mib = [libc::CTL_VM, libc::VM_SWAPUSAGE];
        let mut xsw: libc::xsw_usage = std::mem::zeroed();
        let mut size = std::mem::size_of::<libc::xsw_usage>();
        if libc::sysctl(
            mib.as_mut_ptr(),
            mib.len() as _,
            &mut xsw as *mut _ as *mut _,
            &mut size,
            std::ptr::null_mut(),
            0,
        ) == 0
        {
            (xsw.xsu_used, xsw.xsu_total)
        } else {
            (0, 0)
        }
    };

    Some(compute(total, ps, wire, comp, anon, purge, inact, spec, free, swap_used, swap_total, pressure_level()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: f64 = 1e9;

    /// Fixture: real vm_stat from M4 Pro 24GB (page 16384).
    /// App=(638863-89370)*16k≈9.00G, Wired=150785*16k≈2.47G,
    /// Compressed(occupied)=96838*16k≈1.59G → Used≈13.06G ≈50.7%.
    #[test]
    fn activity_monitor_math_matches_fixture() {
        let m = compute(
            25769803776, 16384, 150785, 96838, 638863, 89370, 442799, 17369, 13239 * 16384, 0, 0, 1,
        );
        assert!((m.app as f64 / GB - 9.0).abs() < 0.05, "app={}", m.app);
        assert!((m.wired as f64 / GB - 2.47).abs() < 0.05, "wired={}", m.wired);
        assert!((m.compressed as f64 / GB - 1.59).abs() < 0.05, "compressed={}", m.compressed);
        assert!((m.used as f64 / GB - 13.06).abs() < 0.1, "used={}", m.used);
        assert!((m.used_pct() - 50.7).abs() < 0.5, "pct={}", m.used_pct());
        assert!((m.cached as f64 / GB - 9.0).abs() < 0.1, "cached={}", m.cached);
        assert!((m.free as f64 / GB - 0.2169).abs() < 0.001, "free={}", m.free);
    }

    #[test]
    fn guards_underflow_and_overflow() {
        // purgeable > anonymous → app saturates at 0, never underflows.
        let m = compute(16_000_000_000, 16384, 10, 10, 5, 100, 0, 0, 1, 0, 0, 1);
        assert_eq!(m.app, 0);
        // used never exceeds total.
        let m = compute(1_000, 16384, u64::MAX / 2, 0, 0, 0, 0, 0, 0, 0, 0, 1);
        assert_eq!(m.used, 1_000);
    }

    #[test]
    fn live_read_is_plausible() {
        let m = read().expect("must read vm stats on Apple Silicon");
        assert!(m.total > 0 && m.used > 0 && m.used <= m.total);
        assert!(m.pressure == 1 || m.pressure == 2 || m.pressure == 4);
        eprintln!(
            "live: used {:.2}/{:.2} GB ({:.1}%) app {:.2} wired {:.2} comp {:.2} cached {:.2} swap {:.2}/{:.2} pressure {}",
            m.used as f64 / GB, m.total as f64 / GB, m.used_pct(),
            m.app as f64 / GB, m.wired as f64 / GB, m.compressed as f64 / GB,
            m.cached as f64 / GB, m.swap_used as f64 / GB, m.swap_total as f64 / GB,
            m.pressure_str(),
        );
    }
}

/// Pure Activity Monitor math, unit-testable.
/// `comp` must be the OCCUPIED count (`compressor_page_count` = physical pages
/// holding compressed data), NOT `total_uncompressed_pages_in_compressor`
/// (logical size before compression).
#[allow(clippy::too_many_arguments)]
pub fn compute(
    total: u64,
    page: u64,
    wire: u64,
    comp: u64,
    anon: u64,
    purge: u64,
    inact: u64,
    spec: u64,
    free: u64,
    swap_used: u64,
    swap_total: u64,
    pressure: i32,
) -> AppleMem {
    let app = anon.saturating_sub(purge).saturating_mul(page);
    let wired = wire.saturating_mul(page);
    let compressed = comp.saturating_mul(page);
    let mut used = app.saturating_add(wired).saturating_add(compressed);
    if used > total {
        used = total;
    }
    let cached = inact.saturating_add(purge).saturating_add(spec).saturating_mul(page);
    AppleMem {
        total,
        used,
        app,
        wired,
        compressed,
        cached,
        free,
        swap_total,
        swap_used,
        pressure,
    }
}
