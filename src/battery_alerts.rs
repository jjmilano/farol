//! Alertas de batería con deduplicación persistente por episodio.
//!
//! Los datos guardados en disco y los de procedencia desconocida no deben
//! generar alertas. Las propiedades del driver pueden ser caché de Windows;
//! por eso no es posible garantizar que sean mediciones instantáneas.

use crate::{bt::BtDevice, config::Config};

/// Evalúa los dispositivos y entrega como máximo una notificación agrupada.
/// Devuelve `true` si cambió el estado persistente y conviene guardar `cfg`.
/// Solo se da por avisado un episodio si `notify` acepta la notificación.
pub fn check<F>(devices: &[BtDevice], cfg: &mut Config, notify: F) -> bool
where F: FnOnce(&str, &str) -> bool {
    if !cfg.low_battery_enabled { return false; }
    let threshold = cfg.low_battery_warn.min(100);
    let rearm_above = threshold.saturating_add(5).min(100);
    let mut changed = false;
    let mut pending = Vec::new();
    for d in devices {
        let Some(level) = d.battery else { continue };
        // Una lectura guardada o de antigüedad desconocida no dispara alertas.
        let known_fresh = match d.source.as_deref() {
            // GATT tiene un TTL de 90 segundos; el driver publica su estado
            // actual, aunque Windows no garantiza la edad de esa propiedad.
            Some("driver" | "gatt") => d.battery_age_s.map_or(true, |age| age <= 120),
            // La lectura de Configuración solo vale si trae edad explícita.
            // Se relee cada 30 min y la batería de unos auriculares baja
            // despacio: hasta 45 min sigue siendo un dato válido para avisar.
            Some("windows-uia") => d.battery_age_s.is_some_and(|age| age <= 45 * 60),
            _ => false,
        };
        let fresh = d.connection_known && d.connected && known_fresh;
        if !fresh || d.mac.is_empty() { continue; }
        if level > rearm_above {
            changed |= cfg.low_battery_alerted.remove(&d.mac);
        } else if level <= threshold && !cfg.low_battery_alerted.contains(&d.mac) {
            pending.push((d.mac.clone(), format!("{}: {}%", d.name, level)));
        }
    }
    if !pending.is_empty() {
        let message = pending.iter().map(|(_, label)| label.as_str()).collect::<Vec<_>>().join(" · ");
        if notify("Batería baja", &message) {
            for (id, _) in pending { changed |= cfg.low_battery_alerted.insert(id); }
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bt::Kind;
    fn device(level: u8, source: &str) -> BtDevice {
        BtDevice { id: "id".into(), name: "Mouse".into(), mac: "123456789abc".into(),
            connected: true, connection_known: true, battery: Some(level), kind: Kind::Input,
            source: Some(source.into()), battery_age_s: None }
    }
    #[test]
    fn warns_once_rearms_after_recharge_and_never_warns_for_cached() {
        let mut cfg = Config::default();
        let mut calls = 0;
        assert!(!check(&[device(10, "cache")], &mut cfg, |_, _| { calls += 1; true }));
        assert!(check(&[device(20, "gatt")], &mut cfg, |_, _| { calls += 1; true }));
        assert!(!check(&[device(15, "gatt")], &mut cfg, |_, _| { calls += 1; true }));
        assert_eq!(calls, 1);
        assert!(!check(&[device(25, "driver")], &mut cfg, |_, _| true));
        assert!(check(&[device(26, "driver")], &mut cfg, |_, _| true));
        assert!(check(&[device(19, "gatt")], &mut cfg, |_, _| true));
    }
    #[test]
    fn disabled_or_failed_delivery_does_not_acknowledge() {
        let mut cfg = Config::default();
        cfg.low_battery_enabled = false;
        assert!(!check(&[device(10, "gatt")], &mut cfg, |_, _| panic!()));
        cfg.low_battery_enabled = true;
        assert!(!check(&[device(10, "gatt")], &mut cfg, |_, _| false));
        assert!(cfg.low_battery_alerted.is_empty());
        assert!(check(&[device(10, "gatt")], &mut cfg, |_, _| true));
    }
}
