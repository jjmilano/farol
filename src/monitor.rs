//! Pantallas: enumeración, nombres por EDID y backend de control por pantalla.

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Graphics::Gdi::{EnumDisplayDevicesW, DISPLAY_DEVICEW};
use windows_sys::Win32::System::Registry::{
    RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_BINARY,
};

use crate::ddc::{self, Ddc, Range};
use crate::wmib;

const EDD_GET_DEVICE_INTERFACE_NAME: u32 = 0x0000_0001;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    Ddc,
    Wmi,
    None,
}

impl Backend {
    pub fn label(self) -> &'static str {
        match self {
            Backend::Ddc => "DDC/CI",
            Backend::Wmi => "WMI · panel interno",
            Backend::None => "sin control",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Display {
    pub id: String,
    pub name: String,
    pub model: String,
    pub device: String,
    pub backend: Backend,
    pub internal: bool,
    pub primary: bool,
    pub width: u32,
    pub height: u32,
    pub brightness: Option<Range>,
    pub contrast: Option<Range>,
    pub volume: Option<Range>,
    pub inputs: Vec<InputOption>,
    pub current_input: Option<u32>,
    pub caps: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InputOption {
    pub code: u32,
    pub label: String,
}

enum Driver {
    Ddc(Ddc),
    Wmi,
    None,
}

fn wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

/// Lee la interfaz del monitor activo y devuelve (hardware_id, instancia).
fn device_interface(device_name: &str) -> Option<(String, String)> {
    let name: Vec<u16> = device_name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut dd: DISPLAY_DEVICEW = unsafe { std::mem::zeroed() };
    dd.cb = std::mem::size_of::<DISPLAY_DEVICEW>() as u32;
    if unsafe { EnumDisplayDevicesW(name.as_ptr(), 0, &mut dd, EDD_GET_DEVICE_INTERFACE_NAME) } == 0 {
        return None;
    }
    let id = wide(&dd.DeviceID);
    // "\\?\DISPLAY#IPS3400#5&189b8abb&0&UID4354#{guid}"
    let cleaned = id.trim_start_matches(r"\\?\");
    let parts: Vec<&str> = cleaned.split('#').collect();
    if parts.len() < 3 {
        return None;
    }
    Some((parts[1].to_string(), parts[2].to_string()))
}

fn read_edid(hardware_id: &str, instance: &str) -> Option<Vec<u8>> {
    let subkey = format!(
        "SYSTEM\\CurrentControlSet\\Enum\\DISPLAY\\{hardware_id}\\{instance}\\Device Parameters"
    );
    let subkey: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
    let value: Vec<u16> = "EDID".encode_utf16().chain(std::iter::once(0)).collect();
    let mut buf = [0u8; 512];
    let mut size = buf.len() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_BINARY,
            std::ptr::null_mut(),
            buf.as_mut_ptr() as *mut _,
            &mut size,
        )
    };
    if status != 0 || size < 128 {
        return None;
    }
    Some(buf[..size as usize].to_vec())
}

/// Nombre que el fabricante puso en el EDID (descriptor 0xFC).
pub fn edid_name(edid: &[u8]) -> Option<String> {
    for offset in [54usize, 72, 90, 108] {
        if edid.len() < offset + 18 {
            break;
        }
        let block = &edid[offset..offset + 18];
        if block[0] == 0 && block[1] == 0 && block[3] == 0xFC {
            let raw: Vec<u16> = block[5..18]
                .iter()
                .map(|b| *b as u16)
                .take_while(|c| *c != 0x0A && *c != 0)
                .collect();
            let name = String::from_utf16_lossy(&raw).trim().to_string();
            if !name.is_empty() {
                return Some(name);
            }
        }
    }
    None
}

pub fn edid_size_cm(edid: &[u8]) -> Option<(u32, u32)> {
    if edid.len() < 22 {
        return None;
    }
    let h = edid[21] as u32;
    let v = edid[22] as u32;
    if h > 2 && v > 2 {
        Some((h, v))
    } else {
        None
    }
}

pub struct Displays {
    pub items: Vec<Display>,
    drivers: Vec<Driver>,
}

impl Displays {
    pub fn scan() -> Self {
        let attached = ddc::attached_monitors();
        let has_wmi_panel = !wmib::panels().is_empty();
        let mut wmi_taken = false;
        let mut items = Vec::new();
        let mut drivers = Vec::new();

        for (index, phys) in attached.iter().enumerate() {
            let driver = Ddc::new(phys.handle);
            let brightness = driver.brightness().ok();
            let (mut backend, mut bright, mut contrast, mut volume, mut inputs, mut current_input) =
                (Backend::None, None, None, None, Vec::new(), None);
            let mut error = None;

            if let Some(range) = brightness {
                backend = Backend::Ddc;
                bright = Some(range);
                if let Ok(c) = driver.contrast() {
                    contrast = Some(c);
                }
                if let Ok(v) = driver.vcp(0x62) {
                    if v.cur <= v.max {
                        volume = Some(v);
                    }
                }
                if let Ok(range) = driver.vcp(0x60) {
                    current_input = Some(range.cur);
                }
                if let Some(caps) = driver.capabilities() {
                    for code in ddc::parse_inputs(&caps) {
                        let label = ddc::input_name(code);
                        inputs.push(InputOption {
                            code,
                            label: if label.is_empty() {
                                format!("Entrada 0x{code:02X}")
                            } else {
                                label.to_string()
                            },
                        });
                    }
                    if !caps.is_empty() {
                        // Guardamos sólo el bloque de VCP: la cadena completa pesa.
                        inputs.shrink_to_fit();
                        let _ = &caps;
                    }
                }
            } else if has_wmi_panel && !wmi_taken {
                backend = Backend::Wmi;
                wmi_taken = true;
                bright = wmib::current().map(|cur| Range {
                    cur: cur as u32,
                    min: 0,
                    max: 100,
                });
            } else {
                error = Some(
                    "no responde a DDC/CI (monitor apagado, cable sólo-DP o DDC desactivado en el OSD)"
                        .to_string(),
                );
            }

            let interface = device_interface(&phys.device);
            let (model, edid) = match &interface {
                Some((hw, inst)) => (hw.clone(), read_edid(hw, inst)),
                None => (String::new(), None),
            };
            let edid_label = edid.as_deref().and_then(edid_name);
            let desc = if phys.desc.is_empty() || phys.desc.contains("Generic PnP") || phys.desc.contains("PnP") {
                String::new()
            } else {
                phys.desc.clone()
            };
            let name = edid_label
                .clone()
                .or_else(|| (!desc.is_empty()).then(|| desc.clone()))
                .unwrap_or_else(|| format!("Pantalla {}", index + 1));

            let (left, top, right, bottom) = phys.rect;
            let id = match &interface {
                Some((hw, inst)) => format!("{hw}#{inst}"),
                None => phys.device.clone(),
            };

            items.push(Display {
                id,
                name,
                model: if model.is_empty() {
                    desc
                } else {
                    format!("{model} · {}", Backend::label_str(backend))
                },
                device: phys.device.clone(),
                backend,
                internal: backend == Backend::Wmi,
                primary: phys.primary,
                width: (right - left).max(0) as u32,
                height: (bottom - top).max(0) as u32,
                brightness: bright,
                contrast,
                volume,
                inputs,
                current_input,
                caps: None,
                error,
            });
            drivers.push(match backend {
                Backend::Ddc => Driver::Ddc(driver),
                Backend::Wmi => Driver::Wmi,
                Backend::None => Driver::None,
            });
        }

        // El panel primario primero, después por nombre.
        let mut order: Vec<usize> = (0..items.len()).collect();
        order.sort_by_key(|i| (!items[*i].primary, items[*i].name.to_lowercase()));
        let mut sorted_items = Vec::with_capacity(items.len());
        let mut sorted_drivers = Vec::with_capacity(drivers.len());
        for i in order {
            sorted_drivers.push(std::mem::replace(&mut drivers[i], Driver::None));
            sorted_items.push(items[i].clone());
        }

        Displays {
            items: sorted_items,
            drivers: sorted_drivers,
        }
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Vuelve a leer brillo/contraste/volumen/entrada sin reenumerar monitores.
    pub fn refresh(&mut self) {
        for (i, driver) in self.drivers.iter().enumerate() {
            match driver {
                Driver::Ddc(d) => {
                    if let Ok(b) = d.brightness() {
                        self.items[i].brightness = Some(b);
                    }
                    if let Ok(c) = d.contrast() {
                        self.items[i].contrast = Some(c);
                    }
                    if let Ok(v) = d.vcp(0x62) {
                        self.items[i].volume = Some(v);
                    }
                    if let Ok(v) = d.vcp(0x60) {
                        self.items[i].current_input = Some(v.cur);
                    }
                }
                Driver::Wmi => {
                    if let Some(cur) = wmib::current() {
                        self.items[i].brightness = Some(Range {
                            cur: cur as u32,
                            min: 0,
                            max: 100,
                        });
                    }
                }
                Driver::None => {}
            }
        }
    }

    pub fn set_brightness(&mut self, index: usize, pct: u8) -> Result<(), String> {
        let result = match self.drivers.get(index) {
            Some(Driver::Ddc(d)) => d.set_brightness(pct).map_err(|e| e.to_string()),
            Some(Driver::Wmi) => wmib::set(pct),
            _ => return Err("esa pantalla no acepta cambios de brillo".to_string()),
        };
        if result.is_ok() {
            if let Some(range) = self.items[index].brightness.as_mut() {
                range.cur = range.from_percent(pct);
            }
        }
        result
    }

    pub fn set_contrast(&mut self, index: usize, pct: u8) -> Result<(), String> {
        match self.drivers.get(index) {
            Some(Driver::Ddc(d)) => {
                d.set_contrast(pct).map_err(|e| e.to_string())?;
                if let Some(range) = self.items[index].contrast.as_mut() {
                    range.cur = range.from_percent(pct);
                }
                Ok(())
            }
            _ => Err("esa pantalla no expone contraste por DDC/CI".to_string()),
        }
    }

    pub fn set_volume(&mut self, index: usize, pct: u8) -> Result<(), String> {
        let pct = pct.min(100) as u32;
        match self.drivers.get(index) {
            Some(Driver::Ddc(d)) => {
                d.set_vcp(0x62, pct).map_err(|e| e.to_string())?;
                if let Some(range) = self.items[index].volume.as_mut() {
                    range.cur = pct;
                    range.min = 0;
                    range.max = 100;
                }
                Ok(())
            }
            _ => Err("esa pantalla no expone volumen por DDC/CI".to_string()),
        }
    }

    pub fn set_input(&mut self, index: usize, code: u32) -> Result<(), String> {
        match self.drivers.get(index) {
            Some(Driver::Ddc(d)) => {
                d.set_vcp(0x60, code).map_err(|e| e.to_string())?;
                self.items[index].current_input = Some(code);
                Ok(())
            }
            _ => Err("esa pantalla no permite cambiar de entrada por DDC/CI".to_string()),
        }
    }

    /// Reaplica los brillos guardados en la configuración.
    pub fn restore_saved(&mut self, cfg: &crate::config::Config) -> Vec<String> {
        let mut log = Vec::new();
        for i in 0..self.items.len() {
            let prefs = cfg.prefs(&self.items[i].id);
            if let Some(pct) = prefs.brightness {
                match self.set_brightness(i, pct) {
                    Ok(()) => log.push(format!("{} → {pct}%", self.items[i].name)),
                    Err(e) => log.push(format!("{}: {e}", self.items[i].name)),
                }
            }
        }
        log
    }
}

impl Backend {
    fn label_str(self) -> &'static str {
        self.label()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_edid_name() {
        let mut edid = vec![0u8; 128];
        edid[54] = 0;
        edid[55] = 0;
        edid[56] = 0;
        edid[57] = 0xFC;
        for (i, ch) in "34UP6500C".bytes().enumerate() {
            edid[59 + i] = ch;
        }
        edid[59 + 9] = 0x0A;
        assert_eq!(edid_name(&edid).as_deref(), Some("34UP6500C"));
    }

    #[test]
    fn scan_finds_displays() {
        let displays = Displays::scan();
        for d in &displays.items {
            println!(
                "{} | {} | {} | {}x{} | brillo {:?} | backend {:?}",
                d.name, d.id, d.device, d.width, d.height,
                d.brightness.map(|r| r.percent()),
                d.backend
            );
        }
        assert!(!displays.items.is_empty());
    }
}
