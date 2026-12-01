//! Batería real de dispositivos Bluetooth LE vía GATT (servicio 0x180F).
//!
//! El árbol PnP no publica la batería de la mayoría de los aparatos: hay que
//! conectar al dispositivo y leer la característica `Battery Level` (0x2A19),
//! que es lo que hace la app de Configuración de Windows. Cada lectura corre
//! en su propio hilo con timeout, porque un aparato dormido puede colgar GATT.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use windows::Devices::Bluetooth::GenericAttributeProfile::{
    GattCharacteristicUuids, GattCommunicationStatus, GattServiceUuids,
};
use windows::Devices::Bluetooth::BluetoothLEDevice;
use windows::Storage::Streams::DataReader;

// Un timeout deja de esperar, pero no cancela la operación WinRT. No iniciar
// otra lectura para la misma MAC mientras la anterior siga en curso.
static IN_FLIGHT: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
fn claim(mac: &str) -> bool {
    IN_FLIGHT.get_or_init(Default::default).lock().map(|mut set| set.insert(mac.to_owned())).unwrap_or(false)
}
fn release(mac: &str) {
    if let Ok(mut set) = IN_FLIGHT.get_or_init(Default::default).lock() { set.remove(mac); }
}

const TIMEOUT: Duration = Duration::from_millis(2500);
const TTL_OK: Duration = Duration::from_secs(90);
const TTL_FAIL: Duration = Duration::from_secs(600);

fn mac_to_u64(mac: &str) -> Option<u64> {
    let clean: String = mac.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if clean.len() != 12 {
        return None;
    }
    u64::from_str_radix(&clean, 16).ok()
}

fn read_blocking(mac: &str) -> Option<u8> {
    let address = mac_to_u64(mac)?;
    // GATT necesita COM inicializado en este hilo.
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_MULTITHREADED,
        );
    }

    let device = BluetoothLEDevice::FromBluetoothAddressAsync(address)
        .ok()?
        .join()
        .ok()?;
    let services = device
        .GetGattServicesWithCacheModeAsync(windows::Devices::Bluetooth::BluetoothCacheMode::Uncached)
        .ok()?
        .join()
        .ok()?;
    if services.Status().ok()? != GattCommunicationStatus::Success {
        return None;
    }
    let all = services.Services().ok()?;
    let mut service = None;
    let battery_uuid = GattServiceUuids::Battery().ok()?;
    for index in 0..all.Size().unwrap_or(0) {
        if let Ok(candidate) = all.GetAt(index) {
            if candidate.Uuid().ok() == Some(battery_uuid) {
                service = Some(candidate);
                break;
            }
        }
    }
    let service = service?;
    if services.Status().ok()? != GattCommunicationStatus::Success {
        return None;
    }

    let characteristic_uuid = GattCharacteristicUuids::BatteryLevel().ok()?;
    let chars = service
        .GetCharacteristicsWithCacheModeAsync(
            windows::Devices::Bluetooth::BluetoothCacheMode::Uncached,
        )
        .ok()?
        .join()
        .ok()?;
    if chars.Status().ok()? != GattCommunicationStatus::Success {
        return None;
    }
    let list = chars.Characteristics().ok()?;
    let mut characteristic = None;
    for index in 0..list.Size().unwrap_or(0) {
        if let Ok(candidate) = list.GetAt(index) {
            if candidate.Uuid().ok() == Some(characteristic_uuid) {
                characteristic = Some(candidate);
                break;
            }
        }
    }
    let characteristic = characteristic?;

    let result = characteristic
        .ReadValueWithCacheModeAsync(windows::Devices::Bluetooth::BluetoothCacheMode::Uncached)
        .ok()?
        .join()
        .ok()?;
    if result.Status().ok()? != GattCommunicationStatus::Success {
        return None;
    }
    let buffer = result.Value().ok()?;
    let reader = DataReader::FromBuffer(&buffer).ok()?;
    let level = reader.ReadByte().ok()?;
    (level <= 100).then_some(level)
}

/// Lectura con timeout duro: si el aparato no responde, devolvemos `None`
/// en vez de dejar la UI esperando.
pub fn read_battery(mac: &str, timeout: Duration) -> Option<u8> {
    if !claim(mac) { return None; }
    let (tx, rx) = mpsc::channel();
    let target = mac.to_string();
    std::thread::Builder::new()
        .name("farol-gatt".into())
        .spawn(move || {
            let result = read_blocking(&target);
            release(&target);
            let _ = tx.send(result);
        })
        .map_err(|_| release(mac)).ok()?;
    rx.recv_timeout(timeout).ok().flatten()
}

#[derive(Default)]
pub struct BatteryCache {
    entries: HashMap<String, (Instant, Option<u8>)>,
}
impl BatteryCache {
    /// Devuelve la batería cacheada o la lee del dispositivo si toca.
    pub fn get(&mut self, mac: &str, live: bool) -> Option<u8> {
        if let Some((at, value)) = self.entries.get(mac) {
            let ttl = if value.is_some() { TTL_OK } else { TTL_FAIL };
            if at.elapsed() < ttl {
                return *value;
            }
            if !live {
                return *value;
            }
        } else if !live {
            return None;
        }
        let value = read_battery(mac, TIMEOUT);
        self.entries.insert(mac.to_string(), (Instant::now(), value));
        value
    }

    /// Lee en paralelo sólo los valores cuyo plazo de caché venció. También
    /// cachea fallos y timeouts para evitar reintentos continuos.
    pub fn read_many(&mut self, macs: &[String], deadline: Duration) -> HashMap<String, (u8, u64)> {
        let mut out = HashMap::new();
        let mut pending = Vec::new();
        for mac in macs {
            match self.entries.get(mac) {
                Some((at, value)) if at.elapsed() < if value.is_some() { TTL_OK } else { TTL_FAIL } => {
                    if let Some(level) = value { out.insert(mac.clone(), (*level, at.elapsed().as_secs())); }
                }
                _ => pending.push(mac.clone()),
            }
        }
        let now = Instant::now();
        for mac in &pending { self.entries.insert(mac.clone(), (now, None)); }
        for (mac, level) in read_batteries(&pending, deadline) {
            self.entries.insert(mac.clone(), (Instant::now(), Some(level)));
            out.insert(mac, (level, 0));
        }
        out
    }

    pub fn forget(&mut self, mac: &str) {
        self.entries.remove(mac);
    }
}

/// Lee la batería de varios aparatos en paralelo y devuelve sólo los que
/// contestaron antes del deadline: así la UI no espera de a uno.
pub fn read_batteries(macs: &[String], deadline: Duration) -> HashMap<String, u8> {
    let mut out = HashMap::new();
    if macs.is_empty() {
        return out;
    }
    let (tx, rx) = mpsc::channel();
    for mac in macs {
        if !claim(mac) { continue; }
        let tx = tx.clone();
        let target = mac.clone();
        let cleanup = target.clone();
        if std::thread::Builder::new()
            .name("farol-gatt".into())
            .spawn(move || {
                let value = read_blocking(&target);
                release(&target);
                let _ = tx.send((target, value));
            }).is_err() { release(&cleanup); }
    }
    drop(tx);
    let until = Instant::now() + deadline;
    while let Ok((mac, value)) = rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
        if let Some(level) = value {
            out.insert(mac, level);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_cache_returns_fresh_value_and_preserves_failed_attempt() {
        let mut cache = BatteryCache::default();
        cache.entries.insert("known".into(), (Instant::now(), Some(73)));
        cache.entries.insert("failed".into(), (Instant::now(), None));
        let found = cache.read_many(&["known".into(), "failed".into()], Duration::ZERO);
        assert_eq!(found.get("known").map(|v| v.0), Some(73));
        assert!(!found.contains_key("failed"));
        assert!(cache.entries.get("failed").unwrap().1.is_none());
    }

    #[test]
    fn parses_mac_address() {
        assert_eq!(mac_to_u64("d3c221960531"), Some(0xD3C221960531));
        assert_eq!(mac_to_u64("D3:C2:21:96:05:31"), Some(0xD3C221960531));
        assert_eq!(mac_to_u64("nope"), None);
    }

    #[test]
    fn live_battery_probe() {
        // No falla si no hay dispositivos BLE con batería: sólo reporta.
        let mut cache = BatteryCache::default();
        for device in crate::bt::devices() {
            if !device.connected {
                continue;
            }
            let level = cache.get(&device.mac, true);
            eprintln!("{} → {:?}", device.name, level);
        }
    }
}
