//! Farol: control de pantallas (DDC/CI + WMI para el panel interno) y estado
//! de los dispositivos Bluetooth, en Rust y sin WebView.

pub mod bt;
pub mod bt_diag;
pub mod bt_gatt;
pub mod config;
pub mod ddc;
pub mod gatt_dump;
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
    let mut list = bt::devices();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    // 2. Lo que Windows ya tiene cacheado (misma fuente que Configuración).
    if list.iter().any(|d| d.battery.is_none()) {
        let windows = bt_diag::windows_battery_map();
        for device in list.iter_mut() {
            if device.battery.is_none() {
                if let Some(level) = windows.get(&device.name.to_ascii_lowercase()) {
                    device.battery = Some(*level);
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
        let cached: Vec<String> = pending
            .iter()
            .filter(|mac| cache.get(mac, false).is_some())
            .cloned()
            .collect();
        let to_read: Vec<String> = pending
            .into_iter()
            .filter(|mac| !cached.contains(mac))
            .collect();
        let found = bt_gatt::read_batteries(&to_read, std::time::Duration::from_millis(1200));
        for device in list.iter_mut() {
            if device.battery.is_none() && !device.connected {
                continue;
            }
            if device.battery.is_some() {
                continue;
            }
            if let Some(level) = found.get(&device.mac) {
                device.battery = Some(*level);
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
                if stored.map(|s| s.level != level).unwrap_or(true) {
                    cfg.bt_battery.insert(
                        device.mac.clone(),
                        config::StoredBattery { level, at: now },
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
