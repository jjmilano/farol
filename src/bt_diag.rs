//! Diagnóstico de fuentes de batería Bluetooth.
//!
//! Se usa desde `farol diag bt`: muestra qué ve Windows por cada vía (árbol
//! PnP, propiedades de association endpoint y GATT) para saber si un
//! dispositivo publica batería o simplemente no la reporta.

use windows::core::{HSTRING, Interface};
use windows::Devices::Bluetooth::BluetoothDevice;
use windows::Devices::Enumeration::{DeviceInformation, DeviceInformationKind};
use windows::Foundation::IReference;
use windows_collections::IIterable;

use crate::bt;
use crate::bt_gatt::read_battery;

#[derive(Clone)]
pub struct AepRow {
    pub name: String,
    pub address: String,
    pub battery: Option<u32>,
    pub connected: Option<bool>,
    pub keys: Vec<String>,
}

fn prop_u32(info: &DeviceInformation, key: &str) -> Option<u32> {
    let props = info.Properties().ok()?;
    let value = props.Lookup(&HSTRING::from(key)).ok()?;
    if std::env::var_os("FAROL_DEBUG").is_some() {
        if let Some(dbg) = debug_value(&value, key) { eprintln!("{dbg}"); }
    }
    let reference: IReference<u32> = value.cast().ok()?;
    reference.Value().ok()
}

/// Describe el tipo real de una propiedad (para el diagnóstico).
fn debug_value(value: &windows::core::IInspectable, key: &str) -> Option<String> {
    let class = value
        .GetRuntimeClassName()
        .map(|name| name.to_string())
        .unwrap_or_else(|_| "?".into());
    let as_u32 = value
        .cast::<IReference<u32>>()
        .ok()
        .and_then(|r| r.Value().ok());
    let as_u16 = value
        .cast::<IReference<u16>>()
        .ok()
        .and_then(|r| r.Value().ok());
    let as_u64 = value
        .cast::<IReference<u64>>()
        .ok()
        .and_then(|r| r.Value().ok());
    Some(format!(
        "      [{key}] clase={class} u32={as_u32:?} u16={as_u16:?} u64={as_u64:?}"
    ))
}

fn prop_bool(info: &DeviceInformation, key: &str) -> Option<bool> {
    let props = info.Properties().ok()?;
    let value = props.Lookup(&HSTRING::from(key)).ok()?;
    let reference: IReference<bool> = value.cast().ok()?;
    reference.Value().ok()
}

fn prop_string(_info: &DeviceInformation, _key: &str) -> Option<String> {
    // Las propiedades de texto llegan como HSTRING proyectado; para el
    // diagnóstico alcanza con la dirección que ya sale del árbol PnP.
    None
}

// Caché de consultas al servicio de descubrimiento de Windows.
static AEP_CACHE: std::sync::OnceLock<std::sync::Mutex<Option<(std::time::Instant, Vec<AepRow>)>>> =
    std::sync::OnceLock::new();

/// La actualización explícita del usuario solicita una lectura fresca.
pub fn invalidate_aep_cache() {
    if let Ok(mut cached) = AEP_CACHE.get_or_init(|| std::sync::Mutex::new(None)).lock() {
        *cached = None;
    }
}

/// Association endpoints de Bluetooth con lo que publica el sistema.
pub fn aep_rows() -> Vec<AepRow> {
    use std::time::{Duration, Instant};
    let cache = AEP_CACHE.get_or_init(|| std::sync::Mutex::new(None));
    // FindAllAsync puede activar descubrimiento de endpoints; no repetirlo
    // con cada ciclo de actualización de la interfaz.
    if let Ok(mut cached) = cache.lock() {
        if let Some((at, rows)) = cached.as_ref() {
            if at.elapsed() < Duration::from_secs(120) {
                return rows.clone();
            }
        }
        let rows = aep_rows_uncached();
        *cached = Some((Instant::now(), rows.clone()));
        return rows;
    }
    Vec::new()
}

fn aep_rows_uncached() -> Vec<AepRow> {
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_MULTITHREADED,
        );
    }
    let selector = match BluetoothDevice::GetDeviceSelector() {
        Ok(selector) => selector,
        Err(_) => return Vec::new(),
    };
    let properties: IIterable<HSTRING> = vec![
        HSTRING::from("System.Devices.Aep.DeviceAddress"),
        HSTRING::from("System.Devices.Aep.IsConnected"),
        HSTRING::from("System.Devices.BatteryPlusCharging"),
        HSTRING::from("System.Devices.BatteryLife"),
        HSTRING::from("System.Devices.Aep.SignalStrength"),
        HSTRING::from("System.Devices.Aep.Bluetooth.Battery"),
        HSTRING::from("System.Devices.Aep.Bluetooth.LastSeenTime"),
        HSTRING::from("System.ItemNameDisplay"),
    ]
    .into();
    let collection = match DeviceInformation::FindAllAsyncWithKindAqsFilterAndAdditionalProperties(
        &selector,
        &properties,
        DeviceInformationKind::AssociationEndpoint,
    )
    .ok()
    .and_then(|op| op.join().ok())
    {
        Some(collection) => collection,
        None => return Vec::new(),
    };
    let mut rows = Vec::new();
    let count = collection.Size().unwrap_or(0);
    for index in 0..count {
        let info = match collection.GetAt(index) {
            Ok(info) => info,
            Err(_) => continue,
        };
        let mut keys = Vec::new();
        let mut battery_from_map: Option<u32> = None;
        if let Ok(props) = info.Properties() {
            if let Ok(iter) = props.First() {
                while iter.HasCurrent().unwrap_or(false) {
                    let entry = match iter.Current() {
                        Ok(pair) => pair,
                        Err(_) => break,
                    };
                    let key = match entry.Key() {
                        Ok(key) => key.to_string(),
                        Err(_) => break,
                    };
                    let lower = key.to_ascii_lowercase();
                    if lower.contains("batt") || lower.contains("signal") || lower.contains("itemname") {
                        let value = match entry.Value() {
                            Ok(value) => value,
                            Err(_) => break,
                        };
                        if std::env::var_os("FAROL_DEBUG").is_some() {
                            if let Some(line) = debug_value(&value, &key) { eprintln!("{line}"); }
                        }
                        let as_u32 = value
                            .cast::<IReference<u32>>()
                            .ok()
                            .and_then(|r| r.Value().ok());
                        let as_u16 = value
                            .cast::<IReference<u16>>()
                            .ok()
                            .and_then(|r| r.Value().ok());
                        let as_u64 = value
                            .cast::<IReference<u64>>()
                            .ok()
                            .and_then(|r| r.Value().ok());
                        // Sólo propiedades explícitas de batería; intensidad de
                        // señal u otras cifras no son porcentajes de batería.
                        if lower == "system.devices.batterylife"
                            || lower == "system.devices.aep.bluetooth.battery"
                        {
                            battery_from_map = as_u32
                                .or_else(|| as_u16.map(u32::from))
                                .or_else(|| as_u64.and_then(|v| u32::try_from(v).ok()))
                                .filter(|v| *v <= 100)
                                .or(battery_from_map);
                        }
                        keys.push(key);
                    } else if lower.contains("address") {
                        keys.push(key);
                    }
                    if iter.MoveNext().is_err() {
                        break;
                    }
                }
            }
        }
        let battery = battery_from_map
            .or_else(|| prop_u32(&info, "System.Devices.BatteryLife").filter(|v| *v <= 100));
        rows.push(AepRow {
            name: info.Name().map(|n| n.to_string()).unwrap_or_default(),
            address: prop_string(&info, "System.Devices.Aep.DeviceAddress").unwrap_or_default(),
            battery,
            connected: prop_bool(&info, "System.Devices.Aep.IsConnected"),
            keys,
        });
    }
    rows
}

/// Volcado completo de las propiedades de un association endpoint: sirve para
/// encontrar la clave exacta con la que Windows publica la batería.
pub fn aep_props(name_filter: &str) -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_MULTITHREADED,
        );
    }
    let selector = match BluetoothDevice::GetDeviceSelector() {
        Ok(selector) => selector,
        Err(_) => return out,
    };
    let collection = match DeviceInformation::FindAllAsyncAqsFilter(&selector)
        .ok()
        .and_then(|op| op.join().ok())
    {
        Some(collection) => collection,
        None => return out,
    };
    for index in 0..collection.Size().unwrap_or(0) {
        let info = match collection.GetAt(index) {
            Ok(info) => info,
            Err(_) => continue,
        };
        let name = info.Name().map(|n| n.to_string()).unwrap_or_default();
        if !name_filter.is_empty() && !name.eq_ignore_ascii_case(name_filter) {
            continue;
        }
        out.push(format!("== {name} =="));
        let props = match info.Properties() {
            Ok(props) => props,
            Err(_) => continue,
        };
        let iter = match props.First() {
            Ok(iter) => iter,
            Err(_) => continue,
        };
        while iter.HasCurrent().unwrap_or(false) {
            let entry = match iter.Current() {
                Ok(entry) => entry,
                Err(_) => break,
            };
            let key = match entry.Key() {
                Ok(key) => key.to_string(),
                Err(_) => break,
            };
            if let Ok(value) = entry.Value() {
                let class = value
                    .GetRuntimeClassName()
                    .map(|c| c.to_string())
                    .unwrap_or_default();
                let as_u32 = value
                    .cast::<IReference<u32>>()
                    .ok()
                    .and_then(|r| r.Value().ok());
                let as_bool = value
                    .cast::<IReference<bool>>()
                    .ok()
                    .and_then(|r| r.Value().ok());
                let rendered = match (as_u32, as_bool) {
                    (Some(number), _) => format!("{number}"),
                    (_, Some(flag)) => format!("{flag}"),
                    _ => String::new(),
                };
                out.push(format!("  {key} [{class}] {rendered}"));
            } else {
                out.push(format!("  {key} [sin valor]"));
            }
            if iter.MoveNext().is_err() {
                break;
            }
        }
    }
    out
}

/// Volcado combinado para `farol diag bt`.
pub fn diagnose() -> String {
    let mut out = String::new();
    out.push_str("== nodos PnP con batería ==\n");
    let mut any = false;
    for (instance, name, container, battery) in bt::raw_dump() {
        if let Some(level) = battery {
            any = true;
            out.push_str(&format!(
                "  {name} · {level}% · {instance} · container {}\n",
                container.unwrap_or_default()
            ));
        }
    }
    if !any {
        out.push_str("  (ninguno)\n");
    }

    out.push_str("\n== association endpoints ==\n");
    let rows = aep_rows();
    if rows.is_empty() {
        out.push_str("  (ninguno)\n");
    }
    for row in &rows {
        out.push_str(&format!(
            "  {:<32} addr={:<16} conectado={:?} batería={:?} claves={:?}\n",
            row.name, row.address, row.connected, row.battery, row.keys
        ));
    }

    out.push_str("\n== GATT (lectura directa de 0x2A19) ==\n");
    for device in bt::devices() {
        if !device.connected {
            continue;
        }
        let level = read_battery(&device.mac, std::time::Duration::from_millis(1500));
        out.push_str(&format!("  {:<32} {:?}\n", device.name, level));
    }
    out
}
