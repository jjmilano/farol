//! Farol: control de pantallas (DDC/CI + WMI para el panel interno) y estado
//! de los dispositivos Bluetooth, en Rust y sin WebView.

pub mod bt;
pub mod battery_alerts;
pub mod bt_diag;
pub mod bt_gatt;
pub mod bt_status;
pub mod config;
pub mod ddc;
pub mod bt_vendor;
pub mod uia_battery;
pub mod gatt_dump;
pub mod hfp;
pub mod monitor;
pub mod tray;
pub mod wmib;

pub const APP_NAME: &str = "Farol";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Sin esto Windows miente las resoluciones (devuelve píxeles lógicos).
pub fn dpi_aware() {
    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            windows_sys::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        );
    }
}

/// Dispositivos Bluetooth con batería, combinando cuatro fuentes en orden de
/// confianza: driver del aparato → caché de Windows → GATT en paralelo →
/// último valor conocido en disco.
pub fn devices_with_battery(
    cache: &mut bt_gatt::BatteryCache,
    cfg: &mut config::Config,
    live: bool,
) -> Vec<bt::BtDevice> {
    // 1. Estado real de conexión: BluetoothDevice/LEDevice por dirección. Los
    //    association endpoints de Windows se consultan además para batería.
    let aep = bt_diag::aep_rows();
    let mut list = bt::devices();
    let macs: Vec<String> = list.iter().map(|d| d.mac.clone()).collect();
    let states = bt_status::connected_map(&macs, std::time::Duration::from_millis(1500));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    for device in list.iter_mut() {
        if let Some(state) = states.get(&device.mac) {
            device.set_connection(Some(*state));
        }
    }
    if std::env::var_os("FAROL_DEBUG").is_some() {
        eprintln!("[bt] filas AEP: {}", aep.len());
        for row in &aep {
            eprintln!(
                "[bt]   {:?} conectado={:?} batería={:?}",
                row.name, row.connected, row.battery
            );
        }
        for device in &list {
            eprintln!("[bt] pnp {:?} conectado={}", device.name, device.connected);
        }
    }
    let mut name_counts = std::collections::HashMap::new();
    for device in &list { *name_counts.entry(device.name.to_lowercase()).or_insert(0usize) += 1; }
    for device in list.iter_mut() {
        // Sin dirección fiable, un nombre duplicado no identifica un aparato.
        let mut matching = aep.iter().filter(|row| row.name.eq_ignore_ascii_case(&device.name));
        let row = matching.next().filter(|_| matching.next().is_none())
            .filter(|_| name_counts.get(&device.name.to_lowercase()) == Some(&1));
        if let Some(row) = row {
            // La consulta por dirección es más precisa que coincidir por nombre.
            if !states.contains_key(&device.mac) {
                if let Some(connected) = row.connected {
                    device.set_connection(Some(connected));
                }
            }
            if device.battery.is_none() {
                if let Some(level) = row.battery.filter(|level| *level <= 100) {
                    device.battery = Some(level as u8);
                    device.source = Some("windows".into());
                }
            }
        }
    }

    // 3. GATT en paralelo para los conectados que siguen sin dato.
    let pending: Vec<String> = list
        .iter()
        .filter(|d| d.connected && d.battery.is_none())
        .map(|d| d.mac.clone())
        .collect();
    if live && !pending.is_empty() {
        let found = cache.read_many(&pending, std::time::Duration::from_millis(1200));
        for device in list.iter_mut() {
            if device.battery.is_none() && !device.connected {
                continue;
            }
            if device.battery.is_some() {
                continue;
            }
            if let Some((level, age)) = found.get(&device.mac) {
                device.battery = Some(*level);
                device.battery_age_s = Some(*age);
                device.source = Some("gatt".into());
            }
        }
    }

    // 4. Persistimos lo leído y completamos con el último valor conocido.
    let mut dirty = false;
    for device in list.iter_mut() {
        match device.battery {
            Some(level) => {
                let stored = cfg.bt_battery.get(&device.mac);
                let sampled_at = now.saturating_sub(device.battery_age_s.unwrap_or(0));
                if stored.map(|s| s.level != level || sampled_at.saturating_sub(s.at) >= 60).unwrap_or(true) {
                    cfg.bt_battery.insert(
                        device.mac.clone(),
                        config::StoredBattery { level, at: sampled_at },
                    );
                    dirty = true;
                }
            }
            None => {
                if let Some(stored) = cfg.bt_battery.get(&device.mac) {
                    let age = now.saturating_sub(stored.at);
                    if age < 7 * 24 * 3600 {
                        device.battery = Some(stored.level);
                        device.source = Some("cache".into());
                        device.battery_age_s = Some(age);
                    }
                }
            }
        }
    }
    if dirty {
        let _ = cfg.save();
    }
    list
}

/// Resumen combinado para la CLI y la UI.
pub fn snapshot() -> serde_json::Value {
    dpi_aware();
    let displays = monitor::Displays::scan();
    let mut cache = bt_gatt::BatteryCache::default();
    let mut cfg = config::Config::load();
    let devices = devices_with_battery(&mut cache, &mut cfg, true);
    serde_json::json!({
        "app": { "name": APP_NAME, "version": VERSION },
        "displays": displays.items,
        "devices": devices,
    })
}

pub mod usb;
