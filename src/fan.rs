use crate::smc::{Smc, SmcError, fourcc_str};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FanMode {
    Auto,
    Manual,
    System,
}

#[derive(Clone)]
pub struct Fan {
    pub index: u32,
    pub name: String,
    pub min: f32,
    pub max: f32,
    pub actual: f32,
    pub target: f32,
    pub mode: FanMode,
    pub md_key: Option<String>,
}

fn key(index: u32, suffix: &str) -> String {
    format!("F{index}{suffix}")
}

fn read_rpm(smc: &Smc, k: &str) -> Option<f32> {
    smc.read(k)
        .ok()
        .and_then(|v| v.as_f32())
        .filter(|r| r.is_finite())
}

fn fan_name(smc: &Smc, index: u32, count: u32) -> String {
    if let Ok(v) = smc.read(&key(index, "ID"))
        && v.size >= 16 {
            let name: String = v.bytes[4..16]
                .iter()
                .take_while(|&&b| b != 0)
                .map(|&b| b as char)
                .filter(|c| c.is_ascii_graphic() || *c == ' ')
                .collect();
            let name = name.trim().to_string();
            if !name.is_empty() {
                return name;
            }
        }
    if count == 2 {
        return [String::from("Left Fan"), String::from("Right Fan")][index as usize].clone();
    }
    format!("Fan {}", index + 1)
}

fn probe_md_key(smc: &Smc, index: u32) -> Option<String> {
    [key(index, "md"), key(index, "Md")]
        .into_iter()
        .find(|k| smc.exists(k))
}

pub fn discover(smc: &Smc) -> Result<Vec<Fan>, SmcError> {
    let count = match smc.read("FNum") {
        Ok(v) => v.as_u32().unwrap_or(0),
        Err(SmcError::KeyNotFound) => 0,
        Err(e) => return Err(e),
    };
    let mut fans = Vec::new();
    for index in 0..count {
        let mut fan = Fan {
            index,
            name: fan_name(smc, index, count),
            min: read_rpm(smc, &key(index, "Mn")).unwrap_or(0.0),
            max: read_rpm(smc, &key(index, "Mx")).unwrap_or(6000.0),
            actual: 0.0,
            target: 0.0,
            mode: FanMode::Auto,
            md_key: probe_md_key(smc, index),
        };
        if !(fan.min >= 0.0 && fan.min < fan.max) {
            fan.min = 0.0;
            fan.max = 6000.0;
        }
        refresh(smc, &mut fan);
        fans.push(fan);
    }
    Ok(fans)
}

pub fn refresh(smc: &Smc, fan: &mut Fan) {
    if let Some(rpm) = read_rpm(smc, &key(fan.index, "Ac")) {
        fan.actual = rpm;
    }
    if let Some(rpm) = read_rpm(smc, &key(fan.index, "Tg")) {
        fan.target = rpm;
    }
    fan.mode = read_mode(smc, fan);
}

pub fn read_mode(smc: &Smc, fan: &Fan) -> FanMode {
    if let Some(md) = &fan.md_key {
        match smc.read(md).ok().and_then(|v| v.as_u32()) {
            Some(1) => FanMode::Manual,
            Some(0) | None => FanMode::Auto,
            Some(_) => FanMode::System,
        }
    } else if force_bits(smc).unwrap_or(0) & (1 << fan.index) != 0 {
        FanMode::Manual
    } else {
        FanMode::Auto
    }
}

// Write path: only reached from `set_target`/`set_auto`, both root-only.
pub fn write_mode(smc: &Smc, fan: &Fan, manual: bool) -> Result<(), SmcError> {
    match &fan.md_key {
        Some(md) => {
            let bytes = encode_num(smc, md, manual as u8 as f32)?;
            smc.write(md, &bytes)
        }
        None => set_force_bit(smc, fan.index, manual),
    }
}

/// Floor used when the firmware reports `Mn == 0`: a missing minimum is a
/// probe artefact, not a licence to stop the impeller.
const SAFE_FLOOR: f32 = 1000.0;
/// Clearing the setpoint on the way back to auto, as macfan's `fan_to_auto` does:
/// ten attempts, 50 ms apart.
const TG_CLEAR_ATTEMPTS: usize = 10;
const TG_CLEAR_DELAY: std::time::Duration = std::time::Duration::from_millis(50);

pub fn clamp_target(fan: &Fan, rpm: f32) -> f32 {
    let lo = if fan.min > 0.0 { fan.min } else { SAFE_FLOOR };
    let hi = fan.max.max(lo);
    rpm.clamp(lo, hi).round()
}

/// M3/M4 keep the fans owned by the thermal manager, which reads back as
/// `F0Md = 3` (SYSTEM) and turns them fully off while the machine is cool. Manual
/// mode is then rejected with SMC `0x82` until `Ftst = 1` makes it yield. Measured
/// on an M4 Pro: `Ftst` exists as `ui8`, so it takes one byte — mactop writes it as
/// a 4-byte float, fails, and calls the key absent.
const UNLOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(3);
/// `0x82` is the only retryable result: the manager is still holding the fans.
const REJECTED: u8 = 0x82;
const MODE_RETRY_ATTEMPTS: usize = 60;
const MODE_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(100);
static UNLOCKED: AtomicBool = AtomicBool::new(false);

/// Is the thermal manager currently held by us? Read by the helper on the way out
/// so a normal exit hands it back.
pub fn holds_manager() -> bool {
    UNLOCKED.load(Ordering::Relaxed)
}

pub fn release_manager(smc: &Smc) -> Result<(), SmcError> {
    if smc.exists("Ftst") {
        let bytes = encode_num(smc, "Ftst", 0.0)?;
        smc.write("Ftst", &bytes)?;
    }
    UNLOCKED.store(false, Ordering::Relaxed);
    Ok(())
}

/// Take the fans away from the thermal manager. Blocks for `UNLOCK_WAIT`, because
/// the firmware needs that long to let go.
fn hold_test_mode(smc: &Smc) -> Result<(), SmcError> {
    if !smc.exists("Ftst") {
        return Ok(());
    }
    let bytes = encode_num(smc, "Ftst", 1.0)?;
    smc.write("Ftst", &bytes)?;
    std::thread::sleep(UNLOCK_WAIT);
    UNLOCKED.store(true, Ordering::Relaxed);
    Ok(())
}

/// Try the requested mode straight away first: it just works on M1, and on M3/M4
/// whenever the manager is not actively asserting mode 3. Only a rejection pays
/// for the unlock, then the mode write is retried while `0x82` keeps coming back.
/// Both directions need this, not just manual: giving a fan back is also a mode
/// write, and the manager rejects those for exactly the same reason.
fn force_mode(smc: &Smc, fan: &Fan, manual: bool) -> Result<(), SmcError> {
    let mut last = match write_mode(smc, fan, manual) {
        Ok(()) => return Ok(()),
        Err(e) => e,
    };
    if !matches!(last, SmcError::SmcResult(REJECTED)) {
        return Err(last);
    }
    if !UNLOCKED.load(Ordering::Relaxed) {
        hold_test_mode(smc)?;
    }
    for _ in 0..MODE_RETRY_ATTEMPTS {
        std::thread::sleep(MODE_RETRY_DELAY);
        match write_mode(smc, fan, manual) {
            Ok(()) => return Ok(()),
            Err(e @ SmcError::SmcResult(REJECTED)) => last = e,
            Err(e) => return Err(e),
        }
    }
    Err(last)
}

/// Manual target for one fan. Mode first, then the target, so the hardware never
/// accepts a new RPM while still in auto.
pub fn set_target(smc: &Smc, fan: &Fan, rpm: f32) -> Result<f32, SmcError> {
    let rpm = clamp_target(fan, rpm);
    force_mode(smc, fan, true)?;
    let k = tg_key(fan);
    let bytes = encode_num(smc, &k, rpm)?;
    smc.write(&k, &bytes)?;
    Ok(rpm)
}

pub fn set_auto(smc: &Smc, fan: &Fan) -> Result<(), SmcError> {
    force_mode(smc, fan, false)?;
    // The firmware keeps a fan manual while its setpoint is still dialled in, so
    // free the dial as well. Insist like macfan's `fan_to_auto`: a setpoint that
    // refuses once leaves the fan stuck manual, so it gets ten tries. A failure
    // here never undoes the mode change that already landed.
    let tg = tg_key(fan);
    if let Ok(bytes) = encode_num(smc, &tg, 0.0) {
        for _ in 0..TG_CLEAR_ATTEMPTS {
            if smc.write(&tg, &bytes).is_ok() {
                break;
            }
            std::thread::sleep(TG_CLEAR_DELAY);
        }
    }
    Ok(())
}

fn force_bits(smc: &Smc) -> Result<u16, SmcError> {
    let v = smc.read("FS! ")?;
    if v.size < 2 {
        return Err(SmcError::BadData);
    }
    Ok(u16::from_be_bytes([v.bytes[0], v.bytes[1]]))
}

fn set_force_bit(smc: &Smc, index: u32, on: bool) -> Result<(), SmcError> {
    let bits = force_bits(smc)?;
    let new = if on {
        bits | (1 << index)
    } else {
        bits & !(1 << index)
    };
    smc.write("FS! ", &new.to_be_bytes())
}

/// Encode a value for key `k` using the type that key declares. Reads already
/// spoke `flt `, `fpe2`, `ui8 ` and `ui16`; writes used to speak only the first
/// two, and fan mode was pushed as a raw byte — which fails outright when the
/// key is a 4-byte float, as `F<n>Md` is on some Apple Silicon.
pub fn encode_num(smc: &Smc, k: &str, v: f32) -> Result<Vec<u8>, SmcError> {
    let info = smc.key_info(crate::smc::fourcc(k)?)?;
    match fourcc_str(info.data_type).as_str() {
        "flt " => Ok(v.to_le_bytes().to_vec()),
        "fpe2" => Ok(((v.clamp(0.0, 16383.0) * 4.0) as u16).to_be_bytes().to_vec()),
        "ui8 " => Ok(vec![v.clamp(0.0, 255.0) as u8]),
        "ui16" => Ok((v.clamp(0.0, 65535.0) as u16).to_be_bytes().to_vec()),
        // ponytail: unknown SMC type, refuse rather than guess a byte layout.
        _ => Err(SmcError::BadData),
    }
}

pub fn tg_key(fan: &Fan) -> String {
    key(fan.index, "Tg")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fan(min: f32, max: f32) -> Fan {
        Fan {
            index: 0,
            name: "Left Fan".into(),
            min,
            max,
            actual: 2000.0,
            target: 2000.0,
            mode: FanMode::Auto,
            md_key: None,
        }
    }

    #[test]
    fn clamp_stays_inside_the_firmware_band() {
        let f = fan(1300.0, 6000.0);
        assert_eq!(clamp_target(&f, 500.0), 1300.0);
        assert_eq!(clamp_target(&f, 9999.0), 6000.0);
        assert_eq!(clamp_target(&f, 3000.4), 3000.0);
    }

    #[test]
    fn clamp_never_stops_the_fan_on_a_zero_minimum() {
        assert_eq!(clamp_target(&fan(0.0, 6000.0), 0.0), 1000.0);
        assert_eq!(clamp_target(&fan(0.0, 800.0), 0.0), 1000.0);
    }
}


