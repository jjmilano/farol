//! Configuración persistente de Farol (`%LOCALAPPDATA%\Farol\config.json`).

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MonitorPrefs {
    #[serde(default)]
    pub brightness: Option<u8>,
    #[serde(default)]
    pub contrast: Option<u8>,
    #[serde(default)]
    pub volume: Option<u8>,
    #[serde(default)]
    pub input: Option<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct StoredBattery {
    pub level: u8,
    /// Timestamp UNIX del último dato real.
    pub at: u64,
}

/// Preferencias por dispositivo. Las claves llevan prefijo `bt:` o `usb:`
/// para que dos buses no compartan accidentalmente una misma identidad.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct DevicePrefs {
    #[serde(default)]
    pub favorite: bool,
    #[serde(default)]
    pub hidden: bool,
}

pub fn bluetooth_device_key(mac: &str) -> String {
    format!("bt:{}", mac.to_ascii_lowercase())
}

pub fn usb_device_key(instance_id: &str) -> String {
    format!("usb:{}", instance_id.to_ascii_uppercase())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    #[serde(default = "one")]
    pub version: u32,
    /// Cada cuánto se refrescan los valores (ms). Las lecturas DDC son lentas:
    /// por debajo de 1500 ms conviene no bajar.
    #[serde(default = "poll_default")]
    pub poll_ms: u64,
    #[serde(default = "warn_default")]
    pub low_battery_warn: u8,
    /// Avisos de batería baja en la bandeja de Windows.
    #[serde(default = "enabled_default")]
    pub low_battery_enabled: bool,
    /// Alertas ya mostradas durante el episodio actual de batería baja.
    #[serde(default)]
    pub low_battery_alerted: BTreeSet<String>,
    #[serde(default)]
    pub start_minimized: bool,
    /// Brillo al que vuelve cada pantalla cuando se restaura un perfil.
    #[serde(default)]
    pub monitors: BTreeMap<String, MonitorPrefs>,
    #[serde(default)]
    pub favorites: Vec<u8>,
    /// Última pestaña abierta ("displays" o "devices").
    #[serde(default)]
    pub last_tab: Option<String>,
    /// Última batería conocida por MAC: evita el "sin dato" cuando el aparato
    /// está dormido pero se leyó hace poco.
    #[serde(default)]
    pub bt_battery: BTreeMap<String, StoredBattery>,
    /// Preferencias personales de presentación; independientes del perfil de brillo.
    #[serde(default)]
    pub device_preferences: BTreeMap<String, DevicePrefs>,
}

#[cfg(test)]
mod device_preferences_tests {
    use super::*;

    #[test]
    fn preferences_are_persistent_and_old_configs_remain_compatible() {
        let mut config: Config = serde_json::from_str("{}").unwrap();
        let key = bluetooth_device_key("AABBCCDDEEFF");
        assert_eq!(config.device_prefs(&key), DevicePrefs::default());
        config.set_device_prefs(key.clone(), DevicePrefs { favorite: true, hidden: false });
        let decoded: Config = serde_json::from_str(&serde_json::to_string(&config).unwrap()).unwrap();
        assert!(decoded.device_prefs(&key).favorite);
        config.set_device_prefs(key.clone(), DevicePrefs::default());
        assert!(!config.device_preferences.contains_key(&key));
        assert_ne!(key, usb_device_key("AABBCCDDEEFF"));
    }
}

fn one() -> u32 {
    1
}
fn poll_default() -> u64 {
    4000
}
fn warn_default() -> u8 {
    20
}
fn enabled_default() -> bool { true }

impl Default for Config {
    fn default() -> Self {
        Config {
            version: 1,
            poll_ms: poll_default(),
            low_battery_warn: warn_default(),
            low_battery_enabled: enabled_default(),
            low_battery_alerted: BTreeSet::new(),
            start_minimized: false,
            monitors: BTreeMap::new(),
            favorites: vec![0, 25, 50, 75, 100],
            last_tab: None,
            bt_battery: BTreeMap::new(),
            device_preferences: BTreeMap::new(),
        }
    }
}

pub fn config_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("Farol").join("config.json")
}

impl Config {
    pub fn device_prefs(&self, id: &str) -> DevicePrefs {
        self.device_preferences.get(id).copied().unwrap_or_default()
    }

    pub fn set_device_prefs(&mut self, id: String, prefs: DevicePrefs) {
        if prefs == DevicePrefs::default() {
            self.device_preferences.remove(&id);
        } else {
            self.device_preferences.insert(id, prefs);
        }
    }
    pub fn load() -> Self {
        let path = config_path();
        match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<Config>(&text) {
                Ok(cfg) => cfg,
                Err(_) => {
                    let _ = std::fs::rename(&path, path.with_extension("bad.json"));
                    Config::default()
                }
            },
            Err(_) => Config::default(),
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = config_path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("tmp");
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(serde_json::to_string_pretty(self)?.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(tmp, &path)
    }

    pub fn prefs(&self, monitor_id: &str) -> MonitorPrefs {
        self.monitors.get(monitor_id).cloned().unwrap_or(MonitorPrefs {
            brightness: None,
            contrast: None,
            volume: None,
            input: None,
        })
    }

    pub fn set_prefs(&mut self, monitor_id: &str, prefs: MonitorPrefs) {
        self.monitors.insert(monitor_id.to_string(), prefs);
    }
}
