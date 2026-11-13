//! DDC/CI sobre `dxva2.dll`, cargado en runtime (sin lib de importación).
//!
//! Es la vía que usa Monitorian para hablar con monitores externos: brillo,
//! contraste, volumen, entrada y capacidades MCCS.

#![allow(non_snake_case)]

use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::Foundation::{LPARAM, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

type Bool = i32;

#[repr(C)]
pub struct PhysicalMonitor {
    pub handle: *mut c_void,
    pub desc: [u16; 128],
}

type FnCountFromHmon = unsafe extern "system" fn(HMONITOR, *mut u32) -> Bool;
type FnGetFromHmon = unsafe extern "system" fn(HMONITOR, u32, *mut PhysicalMonitor) -> Bool;
type FnDestroy = unsafe extern "system" fn(*mut c_void) -> Bool;
type FnGetCaps = unsafe extern "system" fn(*mut c_void, *mut u32, *mut u32) -> Bool;
type FnGetTriple =
    unsafe extern "system" fn(*mut c_void, *mut u32, *mut u32, *mut u32) -> Bool;
type FnSetValue = unsafe extern "system" fn(*mut c_void, u32) -> Bool;
type FnGetVcp = unsafe extern "system" fn(*mut c_void, u8, *mut i32, *mut u32, *mut u32) -> Bool;
type FnSetVcp = unsafe extern "system" fn(*mut c_void, u8, u32) -> Bool;
type FnCapsLen = unsafe extern "system" fn(*mut c_void, *mut u32) -> Bool;
type FnCapsReply = unsafe extern "system" fn(*mut c_void, *mut u8, u32) -> Bool;

pub struct Dxva2 {
    count_from_hmon: FnCountFromHmon,
    get_from_hmon: FnGetFromHmon,
    pub destroy: FnDestroy,
    get_caps: FnGetCaps,
    get_brightness: FnGetTriple,
    set_brightness: FnSetValue,
    get_contrast: FnGetTriple,
    set_contrast: FnSetValue,
    get_vcp: FnGetVcp,
    set_vcp: FnSetVcp,
    caps_len: FnCapsLen,
    caps_reply: FnCapsReply,
}

static DXVA2: OnceLock<Option<Dxva2>> = OnceLock::new();

fn load() -> Option<Dxva2> {
    unsafe {
        let wide: Vec<u16> = "dxva2.dll\0".encode_utf16().collect();
        let module = LoadLibraryW(wide.as_ptr());
        if module.is_null() {
            return None;
        }
        let sym = |name: &str| -> Option<*mut c_void> {
            let cname: Vec<u8> = name.bytes().chain(std::iter::once(0)).collect();
            let p = GetProcAddress(module, cname.as_ptr())?;
            Some(p as *mut c_void)
        };
        macro_rules! pick {
            ($name:literal, $ty:ty) => {
                std::mem::transmute::<*mut c_void, $ty>(sym($name)?)
            };
        }
        Some(Dxva2 {
            count_from_hmon: pick!("GetNumberOfPhysicalMonitorsFromHMONITOR", FnCountFromHmon),
            get_from_hmon: pick!("GetPhysicalMonitorsFromHMONITOR", FnGetFromHmon),
            destroy: pick!("DestroyPhysicalMonitor", FnDestroy),
            get_caps: pick!("GetMonitorCapabilities", FnGetCaps),
            get_brightness: pick!("GetMonitorBrightness", FnGetTriple),
            set_brightness: pick!("SetMonitorBrightness", FnSetValue),
            get_contrast: pick!("GetMonitorContrast", FnGetTriple),
            set_contrast: pick!("SetMonitorContrast", FnSetValue),
            get_vcp: pick!("GetVCPFeatureAndVCPFeatureReply", FnGetVcp),
            set_vcp: pick!("SetVCPFeature", FnSetVcp),
            caps_len: pick!("GetCapabilitiesStringLength", FnCapsLen),
            caps_reply: pick!("CapabilitiesRequestAndCapabilitiesReply", FnCapsReply),
        })
    }
}

pub fn dxva2() -> Option<&'static Dxva2> {
    DXVA2.get_or_init(load).as_ref()
}

/// Serializa todas las llamadas DDC: el driver no tolera consultas concurrentes.
pub static DDC_LOCK: Mutex<()> = Mutex::new(());

/// Monitor físico tal como lo ve Windows (un HMONITOR por salida activa).
pub struct Attached {
    pub hmon: HMONITOR,
    pub device: String,
    pub desc: String,
    pub rect: (i32, i32, i32, i32),
    pub primary: bool,
    pub handle: *mut c_void,
}

unsafe impl Send for Attached {}

struct Collect {
    out: Vec<Attached>,
}

unsafe extern "system" fn enum_cb(
    hmon: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    data: LPARAM,
) -> Bool {
    let collect = &mut *(data as *mut Collect);
    let api = match dxva2() {
        Some(api) => api,
        None => return 1,
    };

    let mut info: MONITORINFOEXW = std::mem::zeroed();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    let mut device = String::new();
    let mut rect = (0, 0, 0, 0);
    let mut primary = false;
    if GetMonitorInfoW(hmon, &mut info as *mut _ as *mut _) != 0 {
        device = wide_to_string(&info.szDevice);
        rect = (
            info.monitorInfo.rcMonitor.left,
            info.monitorInfo.rcMonitor.top,
            info.monitorInfo.rcMonitor.right,
            info.monitorInfo.rcMonitor.bottom,
        );
        primary = info.monitorInfo.dwFlags & 1 != 0;
    }

    let mut count: u32 = 0;
    if (api.count_from_hmon)(hmon, &mut count) == 0 || count == 0 {
        collect.out.push(Attached {
            hmon,
            device,
            desc: String::new(),
            rect,
            primary,
            handle: std::ptr::null_mut(),
        });
        return 1;
    }
    let mut list: Vec<PhysicalMonitor> = (0..count)
        .map(|_| PhysicalMonitor {
            handle: std::ptr::null_mut(),
            desc: [0; 128],
        })
        .collect();
    if (api.get_from_hmon)(hmon, count, list.as_mut_ptr()) == 0 {
        return 1;
    }
    for (i, mon) in list.iter().enumerate() {
        collect.out.push(Attached {
            hmon,
            device: device.clone(),
            desc: wide_to_string(&mon.desc),
            rect,
            primary: primary && i == 0,
            handle: mon.handle,
        });
    }
    1
}

pub fn attached_monitors() -> Vec<Attached> {
    let mut collect = Collect { out: Vec::new() };
    unsafe {
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(enum_cb),
            &mut collect as *mut Collect as LPARAM,
        );
    }
    collect.out
}

pub fn wide_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

/// Valores MCCS leídos de un monitor por DDC/CI.
#[derive(Clone, Copy, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Range {
    pub cur: u32,
    pub min: u32,
    pub max: u32,
}

impl Range {
    pub fn percent(&self) -> u8 {
        if self.max <= self.min {
            return 0;
        }
        let span = (self.max - self.min) as f32;
        let v = ((self.cur.saturating_sub(self.min)) as f32 / span) * 100.0;
        v.round().clamp(0.0, 100.0) as u8
    }

    pub fn from_percent(&self, pct: u8) -> u32 {
        if self.max <= self.min {
            return pct as u32;
        }
        let span = (self.max - self.min) as f32;
        self.min + (span * (pct.min(100) as f32 / 100.0)).round() as u32
    }
}

pub enum DdcError {
    Unsupported,
    Failed(u32),
    NoDxva2,
}

impl std::fmt::Display for DdcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DdcError::Unsupported => write!(f, "el monitor no soporta esa función por DDC/CI"),
            DdcError::Failed(code) => write!(f, "DDC/CI falló (error {code})"),
            DdcError::NoDxva2 => write!(f, "no pude cargar dxva2.dll"),
        }
    }
}

pub struct Ddc {
    handle: *mut c_void,
}

unsafe impl Send for Ddc {}

impl Ddc {
    pub fn new(handle: *mut c_void) -> Self {
        Ddc { handle }
    }

    fn caps_supported(&self) -> (bool, bool, bool) {
        let api = match dxva2() {
            Some(api) => api,
            None => return (false, false, false),
        };
        let _guard = DDC_LOCK.lock();
        let mut caps: u32 = 0;
        let mut color: u32 = 0;
        if unsafe { (api.get_caps)(self.handle, &mut caps, &mut color) } == 0 {
            return (false, false, false);
        }
        // MC_CAPS_BRIGHTNESS = 0x1, MC_CAPS_CONTRAST = 0x2 (dentro de los bits bajos)
        const MC_CAPS_BRIGHTNESS: u32 = 0x0000_0002;
        const MC_CAPS_CONTRAST: u32 = 0x0000_0004;
        let brightness = caps & MC_CAPS_BRIGHTNESS != 0;
        let contrast = caps & MC_CAPS_CONTRAST != 0;
        (brightness, contrast, brightness || contrast)
    }

    pub fn supports_ddc(&self) -> bool {
        self.caps_supported().2
    }

    pub fn brightness(&self) -> Result<Range, DdcError> {
        let api = dxva2().ok_or(DdcError::NoDxva2)?;
        let _guard = DDC_LOCK.lock();
        let (mut min, mut cur, mut max) = (0u32, 0u32, 0u32);
        if unsafe { (api.get_brightness)(self.handle, &mut min, &mut cur, &mut max) } == 0 {
            return Err(DdcError::Unsupported);
        }
        Ok(Range { cur, min, max })
    }

    pub fn set_brightness(&self, pct: u8) -> Result<(), DdcError> {
        let api = dxva2().ok_or(DdcError::NoDxva2)?;
        let range = self.brightness()?;
        let _guard = DDC_LOCK.lock();
        if unsafe { (api.set_brightness)(self.handle, range.from_percent(pct)) } == 0 {
            return Err(DdcError::Failed(unsafe { last_error() }));
        }
        Ok(())
    }

    pub fn contrast(&self) -> Result<Range, DdcError> {
        let api = dxva2().ok_or(DdcError::NoDxva2)?;
        let _guard = DDC_LOCK.lock();
        let (mut min, mut cur, mut max) = (0u32, 0u32, 0u32);
        if unsafe { (api.get_contrast)(self.handle, &mut min, &mut cur, &mut max) } == 0 {
            return Err(DdcError::Unsupported);
        }
        Ok(Range { cur, min, max })
    }

    pub fn set_contrast(&self, pct: u8) -> Result<(), DdcError> {
        let api = dxva2().ok_or(DdcError::NoDxva2)?;
        let range = self.contrast()?;
        let _guard = DDC_LOCK.lock();
        if unsafe { (api.set_contrast)(self.handle, range.from_percent(pct)) } == 0 {
            return Err(DdcError::Failed(unsafe { last_error() }));
        }
        Ok(())
    }

    /// Lee un código VCP (0x10 brillo, 0x12 contraste, 0x62 volumen, 0x60 entrada).
    pub fn vcp(&self, code: u8) -> Result<Range, DdcError> {
        let api = dxva2().ok_or(DdcError::NoDxva2)?;
        let _guard = DDC_LOCK.lock();
        let mut kind: i32 = 0;
        let mut cur: u32 = 0;
        let mut max: u32 = 0;
        if unsafe { (api.get_vcp)(self.handle, code, &mut kind, &mut cur, &mut max) } == 0 {
            return Err(DdcError::Unsupported);
        }
        Ok(Range {
            cur,
            min: 0,
            max: if max == 0 { 100 } else { max },
        })
    }

    pub fn set_vcp(&self, code: u8, value: u32) -> Result<(), DdcError> {
        let api = dxva2().ok_or(DdcError::NoDxva2)?;
        let _guard = DDC_LOCK.lock();
        if unsafe { (api.set_vcp)(self.handle, code, value) } == 0 {
            return Err(DdcError::Failed(unsafe { last_error() }));
        }
        Ok(())
    }

    pub fn capabilities(&self) -> Option<String> {
        let api = dxva2()?;
        let _guard = DDC_LOCK.lock();
        let mut len: u32 = 0;
        if unsafe { (api.caps_len)(self.handle, &mut len) } == 0 || len == 0 {
            return None;
        }
        let mut buf = vec![0u8; len as usize + 1];
        if unsafe { (api.caps_reply)(self.handle, buf.as_mut_ptr(), len) } == 0 {
            return None;
        }
        let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
        Some(String::from_utf8_lossy(&buf[..end]).to_string())
    }
}

unsafe fn last_error() -> u32 {
    windows_sys::Win32::Foundation::GetLastError()
}

/// Nombres conocidos de códigos de entrada MCCS (VCP 0x60).
pub fn input_name(code: u32) -> &'static str {
    match code {
        0x01 => "Analógico 1",
        0x02 => "Analógico 2",
        0x03 => "DVI 1",
        0x04 => "DVI 2",
        0x05 => "Compuesto 1",
        0x06 => "Compuesto 2",
        0x07 => "S-Video 1",
        0x08 => "S-Video 2",
        0x09 => "Tuner 1",
        0x0A => "Tuner 2",
        0x0B => "Tuner 3",
        0x0C => "Componente 1",
        0x0D => "Componente 2",
        0x0F => "DisplayPort 1",
        0x10 => "DisplayPort 2",
        0x11 => "HDMI 1",
        0x12 => "HDMI 2",
        0x13 => "HDMI 3",
        0x14 => "HDMI 4",
        0x1B => "USB-C",
        0x1C => "Thunderbolt",
        _ => "",
    }
}

/// Extrae las entradas soportadas del bloque `60(...)` de la cadena MCCS.
pub fn parse_inputs(caps: &str) -> Vec<u32> {
    let lower = caps.to_ascii_lowercase();
    let idx = match lower.find("60(") {
        Some(i) => i,
        None => return Vec::new(),
    };
    let rest = &caps[idx + 3..];
    let end = rest.find(')').unwrap_or(rest.len());
    let mut out = Vec::new();
    for tok in rest[..end].split_whitespace() {
        if let Ok(v) = u32::from_str_radix(tok.trim(), 16) {
            if !out.contains(&v) {
                out.push(v);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentages_roundtrip() {
        let r = Range {
            cur: 50,
            min: 0,
            max: 100,
        };
        assert_eq!(r.percent(), 50);
        assert_eq!(r.from_percent(50), 50);
        let r = Range {
            cur: 128,
            min: 0,
            max: 255,
        };
        assert_eq!(r.percent(), 50);
        assert_eq!(r.from_percent(100), 255);
    }

    #[test]
    fn parses_inputs_from_caps() {
        let caps = "(prot(monitor)type(lcd)model(UP6500)cmds(01 02 03 0C E3 F3)vcp(02 04 10 12 60(0F 11 12 1B) 62))";
        assert_eq!(parse_inputs(caps), vec![0x0F, 0x11, 0x12, 0x1B]);
    }

    #[test]
    fn missing_inputs_is_empty() {
        assert!(parse_inputs("(prot(monitor)vcp(10 12))").is_empty());
    }
}
