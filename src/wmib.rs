//! Brillo del panel interno por WMI (`root\WMI`, clases `WmiMonitorBrightness`).
//!
//! Los paneles de notebook no hablan DDC/CI: la única vía pública es WMI.
//! La conexión se cachea por hilo porque `WMIConnection` no es `Send`.

use std::cell::RefCell;

use serde::{Deserialize, Serialize};

const NS: &str = "ROOT\\WMI";

thread_local! {
    static CON: RefCell<Option<wmi::WMIConnection>> = const { RefCell::new(None) };
}

#[derive(Deserialize)]
#[allow(non_snake_case)]
struct WmiMonitorBrightness {
    InstanceName: String,
    CurrentBrightness: u8,
}

#[derive(Deserialize)]
#[allow(non_snake_case)]
struct WmiMonitorBrightnessMethods {
    InstanceName: String,
    __Path: String,
}

#[derive(Serialize)]
#[allow(non_snake_case)]
struct SetParams {
    Timeout: u32,
    Brightness: u8,
}

fn with_conn<T>(f: impl FnOnce(&wmi::WMIConnection) -> Result<T, String>) -> Result<T, String> {
    CON.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            let con = wmi::WMIConnection::with_namespace_path(NS)
                .map_err(|e| format!("WMI {NS}: {e}"))?;
            *slot = Some(con);
        }
        f(slot.as_ref().unwrap())
    })
}

/// Nombres de instancia de los paneles que WMI controla (los internos).
pub fn panels() -> Vec<String> {
    with_conn(|con| {
        let rows: Vec<WmiMonitorBrightness> = con
            .raw_query("SELECT InstanceName, CurrentBrightness FROM WmiMonitorBrightness")
            .map_err(|e| e.to_string())?;
        Ok(rows.into_iter().map(|r| r.InstanceName).collect())
    })
    .unwrap_or_default()
}

pub fn current() -> Option<u8> {
    with_conn(|con| {
        let rows: Vec<WmiMonitorBrightness> = con
            .raw_query("SELECT InstanceName, CurrentBrightness FROM WmiMonitorBrightness")
            .map_err(|e| e.to_string())?;
        Ok(rows.first().map(|r| r.CurrentBrightness))
    })
    .ok()
    .flatten()
}

pub fn set(percent: u8) -> Result<(), String> {
    let pct = percent.min(100);
    with_conn(|con| {
        let methods: Vec<WmiMonitorBrightnessMethods> = con
            .raw_query("SELECT InstanceName, __Path FROM WmiMonitorBrightnessMethods")
            .map_err(|e| e.to_string())?;
        let target = methods
            .first()
            .ok_or_else(|| "no hay panel interno controlable por WMI".to_string())?;
        let out: () = con
            .exec_instance_method::<WmiMonitorBrightnessMethods, ()>(
                &target.__Path,
                "WmiSetBrightness",
                SetParams {
                    Timeout: 0,
                    Brightness: pct,
                },
            )
            .map_err(|e| e.to_string())?;
        let _ = out;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_internal_panel() {
        let panels = super::panels();
        println!("paneles WMI: {panels:?}");
        if panels.is_empty() {
            println!("sin panel interno controlable por WMI, salgo");
            return;
        }
        let before = super::current().expect("brightness");
        assert!(before <= 100);
        // No tocamos el brillo real en tests automáticos.
    }
}
