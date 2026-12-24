// Native Apple Silicon telemetry engine (no macmon wrapper, no system_profiler subprocess).
// Links directly against CoreFoundation, IOKit, and libIOReport.dylib using only `libc`.
use std::ffi::{CStr, CString, c_char, c_void};
use std::marker::{PhantomData, PhantomPinned};
use std::ptr::null;
use std::time::{Duration, Instant};

type CFAllocatorRef = *const c_void;
type CFTypeRef = *const c_void;
type CFStringRef = *const c_void;
type CFDictionaryRef = *const c_void;
type CFMutableDictionaryRef = *mut c_void;
type CFArrayRef = *const c_void;
type CFDataRef = *const c_void;
type CFNumberRef = *const c_void;
type MachPort = u32;

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_CF_NUMBER_SINT64_TYPE: isize = 4;

const CPU_FREQ_CORE_SUBG: &str = "CPU Core Performance States";
const GPU_FREQ_DICE_SUBG: &str = "GPU Performance States";

#[repr(C)]
#[derive(Clone, Copy)]
struct CFRange {
    location: isize,
    length: isize,
}

#[repr(C)]
struct IOReportSubscription {
    _data: [u8; 0],
    _phantom: PhantomData<(*mut u8, PhantomPinned)>,
}

type IOReportSubscriptionRef = *const IOReportSubscription;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFAllocatorDefault: CFAllocatorRef;
    static kCFAllocatorNull: CFAllocatorRef;
    fn CFRelease(cf: CFTypeRef);
    fn CFStringCreateWithBytesNoCopy(
        alloc: CFAllocatorRef,
        bytes: *const u8,
        num_bytes: isize,
        encoding: u32,
        is_external_representation: u8,
        contents_deallocator: CFAllocatorRef,
    ) -> CFStringRef;
    fn CFStringGetCString(
        the_string: CFStringRef,
        buffer: *mut c_char,
        buffer_size: isize,
        encoding: u32,
    ) -> u8;
    fn CFDictionaryGetCount(the_dict: CFDictionaryRef) -> isize;
    fn CFDictionaryGetValue(the_dict: CFDictionaryRef, key: *const c_void) -> *const c_void;
    fn CFDictionaryCreateMutableCopy(
        allocator: CFAllocatorRef,
        capacity: isize,
        the_dict: CFDictionaryRef,
    ) -> CFMutableDictionaryRef;
    fn CFArrayGetCount(the_array: CFArrayRef) -> isize;
    fn CFArrayGetValueAtIndex(the_array: CFArrayRef, idx: isize) -> *const c_void;
    fn CFDataGetLength(the_data: CFDataRef) -> isize;
    fn CFDataGetBytes(the_data: CFDataRef, range: CFRange, buffer: *mut u8);
    fn CFNumberGetValue(number: CFNumberRef, the_type: isize, value_ptr: *mut c_void) -> u8;
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> CFMutableDictionaryRef;
    fn IOServiceGetMatchingServices(
        main_port: MachPort,
        matching: CFDictionaryRef,
        existing: *mut MachPort,
    ) -> i32;
    fn IOIteratorNext(iterator: MachPort) -> MachPort;
    fn IORegistryEntryGetName(entry: MachPort, name: *mut c_char) -> i32;
    fn IORegistryEntryCreateCFProperties(
        entry: MachPort,
        properties: *mut CFMutableDictionaryRef,
        allocator: CFAllocatorRef,
        options: u32,
    ) -> i32;
    fn IOObjectRelease(object: MachPort) -> i32;
}

#[link(name = "IOReport", kind = "dylib")]
unsafe extern "C" {
    fn IOReportCopyChannelsInGroup(
        group: CFStringRef,
        subgroup: CFStringRef,
        a: u64,
        b: u64,
        c: u64,
    ) -> CFDictionaryRef;
    fn IOReportMergeChannels(a: CFDictionaryRef, b: CFDictionaryRef, nil: CFTypeRef);
    fn IOReportCreateSubscription(
        a: *const c_void,
        b: CFMutableDictionaryRef,
        c: *mut CFMutableDictionaryRef,
        d: u64,
        e: CFTypeRef,
    ) -> IOReportSubscriptionRef;
    fn IOReportCreateSamples(
        subs: IOReportSubscriptionRef,
        chan: CFMutableDictionaryRef,
        nil: CFTypeRef,
    ) -> CFDictionaryRef;
    fn IOReportCreateSamplesDelta(
        a: CFDictionaryRef,
        b: CFDictionaryRef,
        nil: CFTypeRef,
    ) -> CFDictionaryRef;
    fn IOReportChannelGetGroup(item: CFDictionaryRef) -> CFStringRef;
    fn IOReportChannelGetSubGroup(item: CFDictionaryRef) -> CFStringRef;
    fn IOReportChannelGetChannelName(item: CFDictionaryRef) -> CFStringRef;
    fn IOReportSimpleGetIntegerValue(item: CFDictionaryRef, idx: i32) -> i64;
    fn IOReportChannelGetUnitLabel(item: CFDictionaryRef) -> CFStringRef;
    fn IOReportStateGetCount(item: CFDictionaryRef) -> i32;
    fn IOReportStateGetNameForIndex(item: CFDictionaryRef, idx: i32) -> CFStringRef;
    fn IOReportStateGetResidency(item: CFDictionaryRef, idx: i32) -> i64;
}

/// Temporarily borrows a Rust `&str` as a `CFStringRef` and releases it on drop.
struct BorrowedCFString<'a> {
    ptr: CFStringRef,
    _borrow: PhantomData<&'a str>,
}

impl<'a> BorrowedCFString<'a> {
    fn new(s: &'a str) -> Self {
        let ptr = unsafe {
            CFStringCreateWithBytesNoCopy(
                kCFAllocatorDefault,
                s.as_ptr(),
                s.len() as isize,
                K_CF_STRING_ENCODING_UTF8,
                0,
                kCFAllocatorNull,
            )
        };
        Self {
            ptr,
            _borrow: PhantomData,
        }
    }
}

impl Drop for BorrowedCFString<'_> {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { CFRelease(self.ptr) };
        }
    }
}

fn from_cfstr(ptr: CFStringRef) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut buf = [0 as c_char; 256];
    let ok = unsafe {
        CFStringGetCString(
            ptr,
            buf.as_mut_ptr(),
            buf.len() as isize,
            K_CF_STRING_ENCODING_UTF8,
        )
    };
    if ok == 0 {
        return String::new();
    }
    unsafe { CStr::from_ptr(buf.as_ptr()) }
        .to_string_lossy()
        .into_owned()
}

fn cfdict_get_val(dict: CFDictionaryRef, key: &str) -> Option<CFTypeRef> {
    if dict.is_null() {
        return None;
    }
    let k = BorrowedCFString::new(key);
    if k.ptr.is_null() {
        return None;
    }
    let val = unsafe { CFDictionaryGetValue(dict, k.ptr) };
    if val.is_null() { None } else { Some(val) }
}

/// RAII wrapper for an IOKit object handle so entries never leak.
struct IOObject(MachPort);

impl Drop for IOObject {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { IOObjectRelease(self.0) };
        }
    }
}

struct IOServiceIter {
    iter: MachPort,
}

impl IOServiceIter {
    fn new(service_name: &str) -> Result<Self, String> {
        let cname = CString::new(service_name).map_err(|_| "invalid service name".to_string())?;
        let matching = unsafe { IOServiceMatching(cname.as_ptr()) };
        if matching.is_null() {
            return Err(format!("IOServiceMatching failed for {service_name}"));
        }
        let mut iter: MachPort = 0;
        let kr = unsafe { IOServiceGetMatchingServices(0, matching, &mut iter) };
        if kr != 0 {
            return Err(format!("{service_name} not found (kr={kr})"));
        }
        Ok(Self { iter })
    }
}

impl Drop for IOServiceIter {
    fn drop(&mut self) {
        if self.iter != 0 {
            unsafe { IOObjectRelease(self.iter) };
        }
    }
}

impl Iterator for IOServiceIter {
    type Item = (IOObject, String);

    fn next(&mut self) -> Option<Self::Item> {
        let next = unsafe { IOIteratorNext(self.iter) };
        if next == 0 {
            return None;
        }
        let obj = IOObject(next);
        let mut name = [0 as c_char; 128];
        if unsafe { IORegistryEntryGetName(obj.0, name.as_mut_ptr()) } != 0 {
            return None;
        }
        let name_str = unsafe { CStr::from_ptr(name.as_ptr()) }
            .to_string_lossy()
            .into_owned();
        Some((obj, name_str))
    }
}

struct CFDictGuard(CFDictionaryRef);

impl Drop for CFDictGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

fn entry_props(entry: MachPort) -> Option<CFDictGuard> {
    let mut props: CFMutableDictionaryRef = std::ptr::null_mut();
    let kr = unsafe { IORegistryEntryCreateCFProperties(entry, &mut props, kCFAllocatorDefault, 0) };
    if kr != 0 || props.is_null() {
        return None;
    }
    Some(CFDictGuard(props as CFDictionaryRef))
}

fn sysctl_str(name: &str) -> Option<String> {
    let cname = CString::new(name).ok()?;
    let mut buf = [0u8; 256];
    let mut size = buf.len();
    let rc = unsafe {
        libc::sysctlbyname(
            cname.as_ptr(),
            buf.as_mut_ptr() as *mut c_void,
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 || size == 0 {
        return None;
    }
    let end = size.min(buf.len());
    let s = &buf[..end];
    let len = s.iter().position(|&b| b == 0).unwrap_or(s.len());
    std::str::from_utf8(&s[..len]).ok().map(|v| v.trim().to_string())
}

fn sysctl_u32(name: &str) -> Option<u32> {
    let cname = CString::new(name).ok()?;
    let mut val: u32 = 0;
    let mut size = std::mem::size_of::<u32>();
    let rc = unsafe {
        libc::sysctlbyname(
            cname.as_ptr(),
            &mut val as *mut u32 as *mut c_void,
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc == 0 { Some(val) } else { None }
}

fn get_dvfs_freqs(dict: CFDictionaryRef, key: &str, scale: u32) -> Option<Vec<u32>> {
    let obj = cfdict_get_val(dict, key)? as CFDataRef;
    let len = unsafe { CFDataGetLength(obj) };
    if len < 8 {
        return None;
    }
    let mut bytes = vec![0u8; len as usize];
    unsafe {
        CFDataGetBytes(
            obj,
            CFRange {
                location: 0,
                length: len,
            },
            bytes.as_mut_ptr(),
        );
    }
    let denom = scale.max(1);
    let freqs: Vec<u32> = bytes
        .chunks_exact(8)
        .map(|chunk| u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) / denom)
        .collect();
    if freqs.is_empty() { None } else { Some(freqs) }
}

fn parse_acc_clusters(data: &[u8]) -> Option<(String, String)> {
    let mut clusters: Vec<(u8, String)> = data
        .chunks_exact(8)
        .map(|chunk| (chunk[1], format!("voltage-states{}-sram", chunk[0])))
        .collect();
    clusters.sort_by_key(|c| c.0);
    if clusters.len() < 2 {
        return None;
    }
    let ecpu_key = clusters[clusters.len() - 2].1.clone();
    let pcpu_key = clusters.last()?.1.clone();
    Some((ecpu_key, pcpu_key))
}

fn read_acc_cluster_keys(dict: CFDictionaryRef) -> Option<(String, String)> {
    let obj = cfdict_get_val(dict, "acc-clusters")? as CFDataRef;
    let len = unsafe { CFDataGetLength(obj) };
    if len < 8 {
        return None;
    }
    let mut bytes = vec![0u8; len as usize];
    unsafe {
        CFDataGetBytes(
            obj,
            CFRange {
                location: 0,
                length: len,
            },
            bytes.as_mut_ptr(),
        );
    }
    parse_acc_clusters(&bytes)
}

fn read_cpu_freqs(dict: CFDictionaryRef, key: &str, is_ecpu: bool, scale: u32) -> Option<Vec<u32>> {
    if let Some(f) = get_dvfs_freqs(dict, key, scale) {
        return Some(f);
    }
    let (ecpu_key, pcpu_key) = read_acc_cluster_keys(dict)?;
    let fallback_key = if is_ecpu { ecpu_key } else { pcpu_key };
    get_dvfs_freqs(dict, &fallback_key, scale)
}

fn read_gpu_cores() -> u8 {
    let Ok(iter) = IOServiceIter::new("AGXAccelerator") else {
        return 0;
    };
    for (entry, _) in iter {
        let Some(props) = entry_props(entry.0) else {
            continue;
        };
        if let Some(num) = cfdict_get_val(props.0, "gpu-core-count") {
            let mut count: i64 = 0;
            let ok = unsafe {
                CFNumberGetValue(
                    num as CFNumberRef,
                    K_CF_NUMBER_SINT64_TYPE,
                    &mut count as *mut i64 as *mut c_void,
                )
            };
            if ok != 0 && count > 0 {
                return count.min(u8::MAX as i64) as u8;
            }
        }
    }
    0
}

fn tier_label(name: Option<String>, fallback: &str) -> String {
    name.and_then(|s| s.chars().next())
        .map(|c| c.to_ascii_uppercase().to_string())
        .unwrap_or_else(|| fallback.to_string())
}

#[derive(Debug, Default, Clone)]
pub struct SocInfo {
    pub chip_name: String,
    pub ecpu_cores: u8,
    pub pcpu_cores: u8,
    pub ecpu_label: String,
    pub pcpu_label: String,
    pub ecpu_freqs: Vec<u32>,
    pub pcpu_freqs: Vec<u32>,
    pub gpu_cores: u8,
    pub gpu_freqs: Vec<u32>,
}

impl SocInfo {
    /// Detect Apple Silicon topology and DVFS tables via `sysctl` and IOKit (< 2ms).
    pub fn detect() -> Result<Self, String> {
        let chip_name = sysctl_str("machdep.cpu.brand_string")
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "unable to read CPU brand string".to_string())?;
        if !chip_name.contains("Apple") {
            return Err(format!("not Apple Silicon: {chip_name}"));
        }

        let pcpu_cores = sysctl_u32("hw.perflevel0.physicalcpu").unwrap_or(0) as u8;
        let ecpu_cores = sysctl_u32("hw.perflevel1.physicalcpu").unwrap_or(0) as u8;
        let pcpu_label = tier_label(sysctl_str("hw.perflevel0.name"), "P");
        let ecpu_label = tier_label(sysctl_str("hw.perflevel1.name"), "E");
        let gpu_cores = read_gpu_cores();

        let before_m4 =
            chip_name.contains("M1") || chip_name.contains("M2") || chip_name.contains("M3");
        let cpu_scale: u32 = if before_m4 { 1_000_000 } else { 1_000 };
        let gpu_scale: u32 = 1_000_000;

        let mut ecpu_freqs = Vec::new();
        let mut pcpu_freqs = Vec::new();
        let mut gpu_freqs = Vec::new();

        for (entry, name) in IOServiceIter::new("AppleARMIODevice")? {
            if name != "pmgr" {
                continue;
            }
            let Some(props) = entry_props(entry.0) else {
                continue;
            };
            if let Some(f) = read_cpu_freqs(props.0, "voltage-states1-sram", true, cpu_scale) {
                ecpu_freqs = f;
            }
            if let Some(f) = read_cpu_freqs(props.0, "voltage-states5-sram", false, cpu_scale) {
                pcpu_freqs = f;
            }
            if let Some(f) = get_dvfs_freqs(props.0, "voltage-states9", gpu_scale) {
                gpu_freqs = f;
            }
            break;
        }

        if ecpu_freqs.is_empty() && pcpu_freqs.is_empty() {
            return Err("no CPU DVFS frequency tables found in pmgr".to_string());
        }

        Ok(Self {
            chip_name,
            ecpu_cores,
            pcpu_cores,
            ecpu_label,
            pcpu_label,
            ecpu_freqs,
            pcpu_freqs,
            gpu_cores,
            gpu_freqs,
        })
    }
}

#[derive(Debug, Default, Clone)]
pub struct TempMetrics {
    pub cpu_temp_avg: f32,
    pub gpu_temp_avg: f32,
}

#[derive(Debug, Default, Clone)]
pub struct HardwareMetrics {
    pub temp: TempMetrics,
    pub ecpu_usage: (u32, f32),
    pub pcpu_usage: (u32, f32),
    pub cpu_usage_pct: f32,
    pub gpu_usage: (u32, f32),
    pub cpu_power: f32,
    pub gpu_power: f32,
    pub ane_power: f32,
    pub all_power: f32,
    pub sys_power: f32,
}

fn zero_div(a: f32, b: f32) -> f32 {
    if b == 0.0 { 0.0 } else { a / b }
}

fn cfio_watts(item: CFDictionaryRef, unit: &str, duration_ms: u64) -> Option<f32> {
    let raw = unsafe { IOReportSimpleGetIntegerValue(item, 0) } as f32;
    let secs = duration_ms.max(1) as f32 / 1000.0;
    let w = match unit {
        "mJ" => raw / secs / 1e3,
        "uJ" => raw / secs / 1e6,
        "nJ" => raw / secs / 1e9,
        _ => return None,
    };
    if w.is_finite() && w >= 0.0 { Some(w) } else { None }
}

fn calc_freq(item: CFDictionaryRef, freqs: &[u32]) -> (u32, f32) {
    if freqs.is_empty() {
        return (0, 0.0);
    }
    let state_count = unsafe { IOReportStateGetCount(item) };
    if state_count <= 0 {
        return (0, 0.0);
    }
    let mut items: Vec<(String, i64)> = Vec::with_capacity(state_count as usize);
    for i in 0..state_count {
        let name = from_cfstr(unsafe { IOReportStateGetNameForIndex(item, i) });
        let val = unsafe { IOReportStateGetResidency(item, i) }.max(0);
        items.push((name, val));
    }
    let Some(offset) = items
        .iter()
        .position(|(n, _)| n != "IDLE" && n != "DOWN" && n != "OFF")
    else {
        return (0, 0.0);
    };
    let count = freqs.len().min(items.len().saturating_sub(offset));
    if count == 0 {
        return (0, 0.0);
    }
    let usage: f64 = items[offset..].iter().map(|(_, v)| *v as f64).sum();
    let total: f64 = items.iter().map(|(_, v)| *v as f64).sum();
    if usage <= 0.0 || total <= 0.0 {
        return (*freqs.first().unwrap_or(&0), 0.0);
    }
    let mut avg_freq = 0.0f64;
    for i in 0..count {
        let share = items[offset + i].1 as f64 / usage;
        avg_freq += share * freqs[i] as f64;
    }
    let usage_ratio = usage / total;
    let min_freq = *freqs.first().unwrap_or(&0) as f64;
    let max_freq = (*freqs.last().unwrap_or(&1)).max(1) as f64;
    let pct = ((avg_freq.max(min_freq) * usage_ratio) / max_freq).clamp(0.0, 1.0);
    (avg_freq as u32, pct as f32)
}

fn calc_freq_avg(items: &[(u32, f32)], freqs: &[u32]) -> (u32, f32) {
    let min_freq = freqs.first().copied().unwrap_or(0) as f32;
    if items.is_empty() {
        return (min_freq as u32, 0.0);
    }
    let n = items.len() as f32;
    let avg_freq = items.iter().map(|(f, _)| *f as f32).sum::<f32>() / n;
    let avg_pct = items.iter().map(|(_, p)| *p).sum::<f32>() / n;
    (avg_freq.max(min_freq) as u32, avg_pct)
}

fn build_channels(specs: &[(&str, Option<&str>)]) -> Result<CFMutableDictionaryRef, String> {
    let mut list: Vec<CFDictionaryRef> = Vec::with_capacity(specs.len());
    for &(group, subgroup) in specs {
        let g = BorrowedCFString::new(group);
        let s = subgroup.map(BorrowedCFString::new);
        let s_ptr = s.as_ref().map_or(null(), |x| x.ptr);
        let ch = unsafe { IOReportCopyChannelsInGroup(g.ptr, s_ptr, 0, 0, 0) };
        if !ch.is_null() {
            list.push(ch);
        }
    }
    if list.is_empty() {
        return Err("no IOReport channels available".to_string());
    }
    let base = list[0];
    for &extra in &list[1..] {
        unsafe { IOReportMergeChannels(base, extra, null()) };
    }
    let size = unsafe { CFDictionaryGetCount(base) };
    let merged = unsafe { CFDictionaryCreateMutableCopy(kCFAllocatorDefault, size, base) };
    for ch in list {
        unsafe { CFRelease(ch) };
    }
    if merged.is_null() || cfdict_get_val(merged as CFDictionaryRef, "IOReportChannels").is_none() {
        if !merged.is_null() {
            unsafe { CFRelease(merged as CFTypeRef) };
        }
        return Err("failed to merge IOReport channels".to_string());
    }
    Ok(merged)
}

/// Native single-sample-per-tick IOReport reader (no SMC, no RAM, no CF leaks).
pub struct IoReportSampler {
    subs: IOReportSubscriptionRef,
    sub_chan: CFMutableDictionaryRef,
    chan: CFMutableDictionaryRef,
    prev: Option<(CFDictionaryRef, Instant)>,
}

impl IoReportSampler {
    pub fn new() -> Result<Self, String> {
        let specs = [
            ("Energy Model", None),
            ("CPU Stats", Some(CPU_FREQ_CORE_SUBG)),
            ("GPU Stats", Some(GPU_FREQ_DICE_SUBG)),
        ];
        let chan = build_channels(&specs)?;
        let mut sub_chan: CFMutableDictionaryRef = std::ptr::null_mut();
        let subs = unsafe { IOReportCreateSubscription(null(), chan, &mut sub_chan, 0, null()) };
        if subs.is_null() || sub_chan.is_null() {
            if !sub_chan.is_null() {
                unsafe { CFRelease(sub_chan as CFTypeRef) };
            }
            if !subs.is_null() {
                unsafe { CFRelease(subs as CFTypeRef) };
            }
            unsafe { CFRelease(chan as CFTypeRef) };
            return Err("IOReportCreateSubscription failed".to_string());
        }
        Ok(Self {
            subs,
            sub_chan,
            chan,
            prev: None,
        })
    }

    fn raw_sample(&self) -> (CFDictionaryRef, Instant) {
        let snap = unsafe { IOReportCreateSamples(self.subs, self.sub_chan, null()) };
        (snap, Instant::now())
    }

    /// Take 1 delta sample over `duration_ms` and decode CPU/GPU freqs and Energy Model watts.
    pub fn sample(&mut self, soc: &SocInfo, duration_ms: u64) -> HardwareMetrics {
        let prev = match self.prev.take() {
            Some(p) => p,
            None => self.raw_sample(),
        };
        std::thread::sleep(Duration::from_millis(duration_ms.max(1)));
        let next = self.raw_sample();
        if prev.0.is_null() || next.0.is_null() {
            if !prev.0.is_null() {
                unsafe { CFRelease(prev.0) };
            }
            self.prev = if next.0.is_null() { None } else { Some(next) };
            return HardwareMetrics::default();
        }
        let diff = unsafe { IOReportCreateSamplesDelta(prev.0, next.0, null()) };
        unsafe { CFRelease(prev.0) };
        let elapsed_ms = next.1.duration_since(prev.1).as_millis() as u64;
        self.prev = Some(next);

        if diff.is_null() {
            return HardwareMetrics::default();
        }
        let _diff_guard = CFDictGuard(diff);

        let Some(items_ref) = cfdict_get_val(diff, "IOReportChannels") else {
            return HardwareMetrics::default();
        };
        let items = items_ref as CFArrayRef;
        let items_len = unsafe { CFArrayGetCount(items) };

        let mut ecpu_usages = Vec::new();
        let mut pcpu_usages = Vec::new();
        let mut rs = HardwareMetrics::default();

        for i in 0..items_len {
            let item = unsafe { CFArrayGetValueAtIndex(items, i) } as CFDictionaryRef;
            if item.is_null() {
                continue;
            }
            let group = from_cfstr(unsafe { IOReportChannelGetGroup(item) });
            if group == "Energy Model" {
                let channel = from_cfstr(unsafe { IOReportChannelGetChannelName(item) });
                let unit = from_cfstr(unsafe { IOReportChannelGetUnitLabel(item) });
                let unit = unit.trim();
                let watts = || cfio_watts(item, unit, elapsed_ms).unwrap_or(0.0);
                if channel == "GPU Energy" {
                    rs.gpu_power += watts();
                } else if channel.ends_with("CPU Energy") {
                    rs.cpu_power += watts();
                } else if channel.starts_with("ANE") {
                    rs.ane_power += watts();
                }
                continue;
            }
            if group == "CPU Stats" {
                let subgroup = from_cfstr(unsafe { IOReportChannelGetSubGroup(item) });
                if subgroup != CPU_FREQ_CORE_SUBG {
                    continue;
                }
                let channel = from_cfstr(unsafe { IOReportChannelGetChannelName(item) });
                if channel.starts_with("PCPU") {
                    pcpu_usages.push(calc_freq(item, &soc.pcpu_freqs));
                } else if channel.starts_with("ECPU") || channel.starts_with("MCPU") {
                    ecpu_usages.push(calc_freq(item, &soc.ecpu_freqs));
                }
                continue;
            }
            if group == "GPU Stats" {
                let subgroup = from_cfstr(unsafe { IOReportChannelGetSubGroup(item) });
                if subgroup == GPU_FREQ_DICE_SUBG {
                    let channel = from_cfstr(unsafe { IOReportChannelGetChannelName(item) });
                    if channel == "GPUPH" && soc.gpu_freqs.len() > 1 {
                        rs.gpu_usage = calc_freq(item, &soc.gpu_freqs[1..]);
                    }
                }
            }
        }

        ecpu_usages.retain(|&(_, pct)| pct > 0.0);
        rs.ecpu_usage = calc_freq_avg(&ecpu_usages, &soc.ecpu_freqs);
        rs.pcpu_usage = calc_freq_avg(&pcpu_usages, &soc.pcpu_freqs);

        let ecores = soc.ecpu_cores as f32;
        let pcores = soc.pcpu_cores as f32;
        rs.cpu_usage_pct = zero_div(
            rs.ecpu_usage.1 * ecores + rs.pcpu_usage.1 * pcores,
            ecores + pcores,
        );
        rs.all_power = rs.cpu_power + rs.gpu_power + rs.ane_power;
        rs
    }
}

impl Drop for IoReportSampler {
    fn drop(&mut self) {
        if let Some((ptr, _)) = self.prev.take()
            && !ptr.is_null()
        {
            unsafe { CFRelease(ptr) };
        }
        if !self.sub_chan.is_null() {
            unsafe { CFRelease(self.sub_chan as CFTypeRef) };
        }
        if !self.chan.is_null() {
            unsafe { CFRelease(self.chan as CFTypeRef) };
        }
        if !self.subs.is_null() {
            unsafe { CFRelease(self.subs as CFTypeRef) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_acc_clusters_picks_top_two_tiers() {
        // 3 tiers: index 1 type 0 (E), index 5 type 1 (P), index 9 type 2 (S).
        let bytes: [u8; 24] = [
            1, 0, 0, 0, 0, 0, 0, 0, // E
            9, 2, 0, 0, 0, 0, 0, 0, // S (unsorted)
            5, 1, 0, 0, 0, 0, 0, 0, // P
        ];
        assert_eq!(
            parse_acc_clusters(&bytes),
            Some((
                "voltage-states5-sram".to_string(),
                "voltage-states9-sram".to_string()
            ))
        );
    }

    #[test]
    fn detect_soc_info_live() {
        let soc = SocInfo::detect().expect("must detect Apple Silicon SoC");
        assert!(soc.chip_name.contains("Apple"), "chip={}", soc.chip_name);
        assert!(soc.ecpu_cores + soc.pcpu_cores > 0);
        assert!(!soc.ecpu_freqs.is_empty() || !soc.pcpu_freqs.is_empty());
        assert!(soc.gpu_cores > 0);
    }

    #[test]
    fn ioreport_single_sample_live() {
        let soc = SocInfo::detect().expect("soc");
        let mut sampler = IoReportSampler::new().expect("ioreport init");
        let m = sampler.sample(&soc, 250);
        assert!(m.cpu_usage_pct.is_finite() && (0.0..=1.0).contains(&m.cpu_usage_pct));
        assert!(m.gpu_usage.1.is_finite() && (0.0..=1.0).contains(&m.gpu_usage.1));
        assert!(m.all_power.is_finite() && m.all_power >= 0.0);
    }
}
