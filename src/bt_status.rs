//! Estado real de conexión de cada dispositivo Bluetooth.
//!
//! El árbol PnP deja nodos viejos "presentes" aunque el aparato esté apagado,
//! y el association endpoint de Windows a veces devuelve la lista vacía. La
//! verdad la da `BluetoothDevice.ConnectionStatus` (clásico) y
//! `BluetoothLEDevice.ConnectionStatus` (BLE), consultados por dirección.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use windows::Devices::Bluetooth::{
    BluetoothConnectionStatus, BluetoothDevice, BluetoothLEDevice,
};

// Limita las consultas WinRT por dirección, que pueden disparar descubrimiento.
// También cacheamos los fallos para evitar reintentos rápidos de equipos apagados.
static STATES: OnceLock<Mutex<HashMap<String, (Instant, Option<bool>)>>> = OnceLock::new();
const STATE_TTL: Duration = Duration::from_secs(120);

/// Descarta resultados previos cuando el usuario pide actualizar.
pub fn invalidate_cache() {
    if let Ok(mut states) = STATES.get_or_init(Default::default).lock() {
        states.clear();
    }
}

static IN_FLIGHT: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
fn claim(mac: &str) -> bool {
    IN_FLIGHT.get_or_init(Default::default).lock().map(|mut set| set.insert(mac.to_owned())).unwrap_or(false)
}
fn release(mac: &str) {
    if let Ok(mut set) = IN_FLIGHT.get_or_init(Default::default).lock() { set.remove(mac); }
}

fn address(mac: &str) -> Option<u64> {
    let clean: String = mac.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if clean.len() != 12 {
        return None;
    }
    u64::from_str_radix(&clean, 16).ok()
}

fn classic_connected(address: u64) -> Option<bool> {
    let device = BluetoothDevice::FromBluetoothAddressAsync(address).ok()?.join().ok()?;
    let status = device.ConnectionStatus().ok()?;
    Some(status == BluetoothConnectionStatus::Connected)
}

fn le_connected(address: u64) -> Option<bool> {
    let device = BluetoothLEDevice::FromBluetoothAddressAsync(address)
        .ok()?
        .join()
        .ok()?;
    let status = device.ConnectionStatus().ok()?;
    Some(status == BluetoothConnectionStatus::Connected)
}

fn one(mac: &str) -> Option<bool> {
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_MULTITHREADED,
        );
    }
    let address = address(mac)?;
    let classic = classic_connected(address);
    if classic == Some(true) {
        return classic;
    }
    match le_connected(address) {
        Some(true) => Some(true),
        other => classic.or(other),
    }
}

/// Consulta la conexión de varios aparatos en paralelo.
pub fn connected_map(macs: &[String], deadline: Duration) -> HashMap<String, bool> {
    let mut out = HashMap::new();
    if macs.is_empty() {
        return out;
    }
    let (tx, rx) = mpsc::channel();
    for mac in macs {
        let cached = STATES.get_or_init(Default::default).lock().ok()
            .and_then(|states| states.get(mac).copied())
            .filter(|(at, _)| at.elapsed() < STATE_TTL);
        if let Some((_, state)) = cached {
            if let Some(state) = state { out.insert(mac.clone(), state); }
            continue;
        }
        if !claim(mac) { continue; }
        let tx = tx.clone();
        let target = mac.clone();
        let cleanup = target.clone();
        if std::thread::Builder::new()
            .name("farol-btstate".into())
            .spawn(move || {
                let state = one(&target);
                if let Ok(mut states) = STATES.get_or_init(Default::default).lock() {
                    states.insert(target.clone(), (Instant::now(), state));
                }
                release(&target);
                let _ = tx.send((target, state));
            }).is_err() { release(&cleanup); }
    }
    drop(tx);
    let until = Instant::now() + deadline;
    while let Ok((mac, state)) = rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
        if let Some(state) = state {
            out.insert(mac, state);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_address() {
        assert!(address("24b231f3f8be").is_some());
        assert!(address("no").is_none());
    }

    #[test]
    fn live_states() {
        let devices: Vec<String> = crate::bt::devices().into_iter().map(|d| d.mac).collect();
        let map = connected_map(&devices, Duration::from_millis(2500));
        for (mac, state) in &map {
            eprintln!("{mac} conectado={state}");
        }
        assert!(map.len() <= devices.len());
    }
}
