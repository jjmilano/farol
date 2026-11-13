//! Estado real de conexión de cada dispositivo Bluetooth.
//!
//! El árbol PnP deja nodos viejos "presentes" aunque el aparato esté apagado,
//! y el association endpoint de Windows a veces devuelve la lista vacía. La
//! verdad la da `BluetoothDevice.ConnectionStatus` (clásico) y
//! `BluetoothLEDevice.ConnectionStatus` (BLE), consultados por dirección.

use std::collections::HashMap;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use windows::Devices::Bluetooth::{
    BluetoothConnectionStatus, BluetoothDevice, BluetoothLEDevice,
};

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
        let tx = tx.clone();
        let target = mac.clone();
        let _ = std::thread::Builder::new()
            .name("farol-btstate".into())
            .spawn(move || {
                let state = one(&target);
                let _ = tx.send((target, state));
            });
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
