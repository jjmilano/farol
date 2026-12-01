//! Dispositivos Bluetooth emparejados y su batería, leyendo el árbol PnP.
//!
//! Windows expone la batería de los dispositivos inalámbricos como propiedad
//! del nodo de dispositivo (`DEVPKEY_Device_BatteryLevel`). Los auriculares
//! clásicos no la publican; en ese caso el dispositivo aparece sin dato, nunca
//! con un número inventado.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
    SetupDiGetDeviceInstanceIdW, SetupDiGetDevicePropertyW, SetupDiGetDeviceRegistryPropertyW,
    DIGCF_ALLCLASSES, DIGCF_PRESENT, HDEVINFO, SP_DEVINFO_DATA,
};
use windows_sys::Win32::Devices::Properties::DEVPROPKEY;

const SPDRP_FRIENDLYNAME: u32 = 12;

/// `{10497BDB-AC7D-11E5-B2A9-0002A5D5C51B}` pid 2 → DEVPKEY_Device_BatteryLevel
const DEVPKEY_DEVICE_BATTERY_LEVEL: DEVPROPKEY = DEVPROPKEY {
    fmtid: windows_sys::core::GUID::from_u128(0x10497bdb_ac7d_11e5_b2a9_0002a5d5c51b),
    pid: 2,
};

/// `{104EA319-6EE2-4701-BD47-8DDBF425BBE5}` pid 2: nivel que el perfil
/// manos libres (HFP, nodo "Hands-Free AG") recibe del auricular. Es de donde
/// Configuración saca la batería de auriculares clásicos como los HAYLOU.
const DEVPKEY_BLUETOOTH_HFP_BATTERY: DEVPROPKEY = DEVPROPKEY {
    fmtid: windows_sys::core::GUID::from_u128(0x104ea319_6ee2_4701_bd47_8ddbf425bbe5),
    pid: 2,
};

const DEVPKEY_DEVICE_CONTAINER_ID: DEVPROPKEY = DEVPROPKEY {
    fmtid: windows_sys::core::GUID::from_u128(0x8c7ed206_3f8a_4827_b3ab_ae9e1faefc6c),
    pid: 2,
};

#[derive(Clone, Debug)]
struct RawNode {
    instance_id: String,
    name: String,
    container: Option<String>,
    battery: Option<u8>,
}

fn wide_string(buf: &[u8]) -> String {
    let units: Vec<u16> = buf
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|c| *c != 0)
        .collect();
    String::from_utf16_lossy(&units).trim().to_string()
}

/// Lee `DEVPKEY_Device_BatteryLevel` sin asumir el tipo: el driver la publica
/// como BYTE, UINT16 o UINT32 según el aparato.
unsafe fn battery_of(set: HDEVINFO, info: &SP_DEVINFO_DATA) -> Option<u8> {
    read_level(set, info, &DEVPKEY_DEVICE_BATTERY_LEVEL)
        .or_else(|| read_level(set, info, &DEVPKEY_BLUETOOTH_HFP_BATTERY))
}

unsafe fn read_level(set: HDEVINFO, info: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<u8> {
    let mut kind = 0u32;
    let mut needed = 0u32;
    SetupDiGetDevicePropertyW(
        set,
        info,
        key,
        &mut kind,
        std::ptr::null_mut(),
        0,
        &mut needed,
        0,
    );
    if needed == 0 || needed > 8 {
        return None;
    }
    let mut buf = [0u8; 8];
    if SetupDiGetDevicePropertyW(
        set,
        info,
        key,
        &mut kind,
        buf.as_mut_ptr(),
        needed,
        &mut needed,
        0,
    ) == 0
    {
        return None;
    }
    let value = match kind {
        0x3 => buf[0] as u32,
        0x5 => u16::from_le_bytes([buf[0], buf[1]]) as u32,
        0x7 => u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]),
        0x9 => u64::from_le_bytes(buf) as u32,
        _ => return None,
    };
    (value <= 100).then_some(value as u8)
}

unsafe fn container_of(set: HDEVINFO, info: &SP_DEVINFO_DATA) -> Option<String> {
    let mut kind = 0u32;
    let mut guid = [0u8; 16];
    let mut needed = 0u32;
    if SetupDiGetDevicePropertyW(
        set,
        info,
        &DEVPKEY_DEVICE_CONTAINER_ID,
        &mut kind,
        guid.as_mut_ptr(),
        16,
        &mut needed,
        0,
    ) == 0
    {
        return None;
    }
    // GUID en memoria: Data1 u32 LE, Data2 u16 LE, Data3 u16 LE, resto bytes.
    let d1 = u32::from_le_bytes([guid[0], guid[1], guid[2], guid[3]]);
    let d2 = u16::from_le_bytes([guid[4], guid[5]]);
    let d3 = u16::from_le_bytes([guid[6], guid[7]]);
    Some(format!(
        "{d1:08X}-{d2:04X}-{d3:04X}-{}-{}",
        hex(&guid[8..10]),
        hex(&guid[10..16])
    ))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

fn enumerate(present_only: bool) -> Vec<RawNode> {
    let mut out = Vec::new();
    let flags = DIGCF_ALLCLASSES | if present_only { DIGCF_PRESENT } else { 0 };
    unsafe {
        let set = SetupDiGetClassDevsW(
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null_mut(),
            flags,
        );
        if set == 0 || set == -1 {
            return out;
        }
        let mut index = 0u32;
        loop {
            let mut info: SP_DEVINFO_DATA = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<SP_DEVINFO_DATA>() as u32;
            if SetupDiEnumDeviceInfo(set, index, &mut info) == 0 {
                break;
            }
            index += 1;

            let mut idbuf = [0u16; 512];
            let mut required = 0u32;
            let instance_id = if SetupDiGetDeviceInstanceIdW(
                set,
                &info,
                idbuf.as_mut_ptr(),
                idbuf.len() as u32,
                &mut required,
            ) != 0
            {
                let end = idbuf.iter().position(|c| *c == 0).unwrap_or(0);
                String::from_utf16_lossy(&idbuf[..end])
            } else {
                continue;
            };

            let mut namebuf = [0u8; 1024];
            let mut regtype = 0u32;
            let mut needed = 0u32;
            let name = if SetupDiGetDeviceRegistryPropertyW(
                set,
                &info,
                SPDRP_FRIENDLYNAME,
                &mut regtype,
                namebuf.as_mut_ptr(),
                namebuf.len() as u32,
                &mut needed,
            ) != 0
            {
                wide_string(&namebuf)
            } else {
                String::new()
            };

            out.push(RawNode {
                instance_id,
                name,
                container: container_of(set, &info),
                battery: battery_of(set, &info),
            });
        }
        SetupDiDestroyDeviceInfoList(set);
    }
    out
}

/// Volcado crudo de nodos PnP relacionados con Bluetooth (para diagnóstico).
pub fn raw_dump() -> Vec<(String, String, Option<String>, Option<u8>)> {
    enumerate(false)
        .into_iter()
        .filter(|n| {
            n.battery.is_some()
                || n.instance_id.to_ascii_uppercase().starts_with("BTHENUM")
                || n.instance_id.to_ascii_uppercase().starts_with("BTHLE")
        })
        .map(|n| (n.instance_id, n.name, n.container, n.battery))
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Audio,
    Input,
    Gamepad,
    Phone,
    Other,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Audio => "Audio",
            Kind::Input => "Teclado / mouse",
            Kind::Gamepad => "Control",
            Kind::Phone => "Teléfono",
            Kind::Other => "Dispositivo",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BtDevice {
    pub id: String,
    pub name: String,
    pub mac: String,
    pub connected: bool,
    /// False cuando Windows no confirmó el estado de conexión.
    #[serde(default)]
    pub connection_known: bool,
    pub battery: Option<u8>,
    pub kind: Kind,
    /// De dónde salió la batería: driver, windows, gatt o cache.
    #[serde(default)]
    pub source: Option<String>,
    /// Antigüedad del dato cuando viene de caché (segundos).
    #[serde(default)]
    pub battery_age_s: Option<u64>,
}

impl BtDevice {
    /// El estado solo se conoce cuando Windows lo confirma explícitamente.
    pub fn set_connection(&mut self, state: Option<bool>) {
        self.connection_known = state.is_some();
        self.connected = state.unwrap_or(false);
    }

    pub fn mac_pretty(&self) -> String {
        let m = &self.mac;
        if m.len() != 12 {
            return m.clone();
        }
        m.as_bytes()
            .chunks(2)
            .map(|c| String::from_utf8_lossy(c).to_uppercase())
            .collect::<Vec<_>>()
            .join(":")
    }
}

fn mac_from_instance(instance: &str) -> Option<String> {
    let lower = instance.to_ascii_lowercase();
    let idx = lower.find("dev_")?;
    let rest = &lower[idx + 4..];
    let mac: String = rest.chars().take_while(|c| c.is_ascii_hexdigit()).collect();
    if mac.len() == 12 {
        Some(mac)
    } else {
        None
    }
}

/// Nombres de nodos de servicio (`A2DP SNK`, `Hands-Free AG`, ...) que no
/// representan al aparato en sí.
fn is_service_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    const WORDS: [&str; 10] = [
        "a2dp",
        "avrcp",
        "hands-free",
        "handsfree",
        " hf",
        "snk",
        "service",
        "enumerator",
        "transport",
        "peripheral device",
    ];
    WORDS.iter().any(|w| n.contains(w))
}

fn kind_from(name: &str, nodes: &str) -> Kind {
    let n = name.to_ascii_lowercase();
    let audio_words = [
        "airpods", "headphone", "headset", "auricular", "buds", "speaker", "parlante", "haylou",
        "jabra", "wh-1000", "bose", "soundcore",
    ];
    let phone_words = [
        "iphone", "galaxy", "pixel", "s24", "s23", "s22", "ultra", "moto ", "xiaomi", "redmi",
        "phone", "teléfono",
    ];
    let game_words = ["joy-con", "joycon", "controller", "dualsense", "dualshock", "xbox"];
    let input_words = [
        "keychron", "keyboard", "teclado", "mouse", "basilisk", "logitech", " mx ", "magic",
    ];

    if game_words.iter().any(|w| n.contains(w)) {
        return Kind::Gamepad;
    }
    if audio_words.iter().any(|w| n.contains(w)) || nodes.contains("media\\") {
        return Kind::Audio;
    }
    if phone_words.iter().any(|w| n.contains(w)) {
        return Kind::Phone;
    }
    if input_words.iter().any(|w| n.contains(w)) || nodes.contains("hid\\") {
        return Kind::Input;
    }
    Kind::Other
}

/// Lista de dispositivos Bluetooth emparejados (conectados y no conectados).
pub fn devices() -> Vec<BtDevice> {
    let present = enumerate(true);
    let absent = enumerate(false);

    // Batería y clases por container y por nombre, de todos los nodos presentes.
    let mut battery_by_container: BTreeMap<String, u8> = BTreeMap::new();
    let mut battery_by_name: BTreeMap<String, u8> = BTreeMap::new();
    let mut classes_by_container: BTreeMap<String, String> = BTreeMap::new();
    for node in present.iter() {
        let name_key = node.name.to_ascii_lowercase();
        if let Some(level) = node.battery {
            if let Some(container) = &node.container {
                battery_by_container
                    .entry(container.clone())
                    .and_modify(|old| *old = (*old).max(level))
                    .or_insert(level);
            }
            if !name_key.is_empty() {
                battery_by_name
                    .entry(name_key)
                    .and_modify(|old| *old = (*old).max(level))
                    .or_insert(level);
            }
        }
        if let Some(container) = &node.container {
            let prefix = node
                .instance_id
                .split('\\')
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            classes_by_container
                .entry(container.clone())
                .or_default()
                .push_str(&format!("{prefix}\\"));
        }
    }

    struct Acc {
        name: String,
        mac: String,
        battery: Option<u8>,
        kind: Kind,
    }

    let mut groups: BTreeMap<String, Acc> = BTreeMap::new();
    for nodes in [&present, &absent] {
        for node in nodes.iter() {
            let lower = node.instance_id.to_ascii_lowercase();
            if !(lower.starts_with("bthenum\\dev_") || lower.starts_with("bthle\\dev_")) {
                continue;
            }
            let mac = match mac_from_instance(&node.instance_id) {
                Some(mac) => mac,
                None => continue,
            };
            let name = node
                .name
                .trim_start_matches("Bluetooth LE ")
                .trim_start_matches("Bluetooth ")
                .trim()
                .to_string();
            if name.is_empty() || is_service_name(&name) {
                continue;
            }
            let key = node
                .container
                .clone()
                .unwrap_or_else(|| format!("mac:{mac}"));
            let classes = node
                .container
                .as_ref()
                .and_then(|c| classes_by_container.get(c))
                .cloned()
                .unwrap_or_default();
            let battery = node
                .container
                .as_ref()
                .and_then(|c| battery_by_container.get(c))
                .copied()
                .or_else(|| battery_by_name.get(&name.to_ascii_lowercase()).copied());
            let kind = kind_from(&name, &classes);

            match groups.get_mut(&key) {
                Some(acc) => {
                    if acc.battery.is_none() {
                        acc.battery = battery;
                    }
                    if name.len() < acc.name.len() {
                        acc.name = name.clone();
                    }
                    if acc.kind == Kind::Other && kind != Kind::Other {
                        acc.kind = kind;
                    }
                }
                None => {
                    groups.insert(
                        key,
                        Acc {
                            name,
                            mac,
                            battery,
                            kind,
                        },
                    );
                }
            }
        }
    }

    let mut list: Vec<BtDevice> = groups
        .into_iter()
        .map(|(id, acc)| BtDevice {
            id,
            name: acc.name,
            mac: acc.mac,
            connected: false,
            connection_known: false,
            battery: acc.battery,
            kind: acc.kind,
            source: acc.battery.map(|_| "driver".to_string()),
            battery_age_s: None,
        })
        .collect();
    list.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then(a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_connection_is_not_reported_connected() {
        let mut d = BtDevice { id: "1".into(), name: "Mouse".into(), mac: "aabbccddeeff".into(),
            connected: false, connection_known: false, battery: None, kind: Kind::Input,
            source: None, battery_age_s: None };
        d.set_connection(Some(true));
        assert!(d.connected && d.connection_known);
        d.set_connection(None);
        assert!(!d.connected && !d.connection_known);
        let mut value = serde_json::to_value(&d).unwrap();
        value.as_object_mut().unwrap().remove("connection_known");
        assert!(!serde_json::from_value::<BtDevice>(value).unwrap().connection_known);
    }

    #[test]
    fn extracts_mac() {
        assert_eq!(
            mac_from_instance(r"BTHENUM\Dev_AABBCCDDEEFF\7&1b2c3d&0&BLUETOOTH#9").as_deref(),
            Some("aabbccddeeff")
        );
        assert_eq!(mac_from_instance(r"BTHENUM\Dev_AABBCCDDEEF\7&1"), None);
    }

    #[test]
    fn classifies_by_name() {
        assert_eq!(kind_from("HAYLOU S40", ""), Kind::Audio);
        assert_eq!(kind_from("Keychron K2", ""), Kind::Input);
        assert_eq!(kind_from("Joy-Con (L)", ""), Kind::Gamepad);
        assert_eq!(kind_from("S24 Ultra de Jose", ""), Kind::Phone);
        assert_eq!(kind_from("Cosas", "hid\\"), Kind::Input);
    }

    #[test]
    fn filters_service_names() {
        assert!(is_service_name("S24 Ultra de Jose A2DP SNK"));
        assert!(is_service_name("HAYLOU S40 Hands-Free AG"));
        assert!(!is_service_name("HAYLOU S40"));
    }

    #[test]
    fn live_enumeration_smoke() {
        let list = devices();
        for d in &list {
            assert!(!d.name.is_empty());
            assert_eq!(d.mac.len(), 12);
        }
        eprintln!("dispositivos BT detectados: {}", list.len());
        for d in &list {
            eprintln!(
                "  {} | {} | {:?} | {}",
                d.name,
                d.kind.label(),
                d.battery,
                if d.connected { "conectado" } else { "desconectado" }
            );
        }
    }
}
