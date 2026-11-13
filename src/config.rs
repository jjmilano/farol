//! Configuración persistente de Farol (`%LOCALAPPDATA%\Farol\config.json`).

use std::collections::BTreeMap;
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

impl Default for Config {
    fn default() -> Self {
        Config {
            version: 1,
            poll_ms: poll_default(),
            low_battery_warn: warn_default(),
            start_minimized: false,
            monitors: BTreeMap::new(),
            favorites: vec![0, 25, 50, 75, 100],
            last_tab: None,
            bt_battery: BTreeMap::new(),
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
