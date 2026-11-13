//! Lectura del nivel de batería que Windows muestra para dispositivos
//! Bluetooth clásicos (auriculares HFP, por ejemplo).
//!
//! Esos aparatos no exponen la Battery Service GATT ni responden por HFP a
//! terceros, pero la página de Configuración sí publica el dato en el nombre
//! accesible de cada tarjeta de dispositivo:
//!
//!   "HAYLOU S40, Category Communications device, Battery 90%, State Connected"
//!
//! Así que se lee por UI Automation. No se inventa nada: si la página no está
//! disponible, devuelve vacío.

use windows::core::{Result, BSTR};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, TreeScope_Children, TreeScope_Descendants,
    UIA_ClassNamePropertyId, UIA_NamePropertyId,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, ShowWindow, SW_RESTORE,
};

/// Un dispositivo con el nivel que muestra Windows, si lo muestra.
#[derive(Debug, Clone)]
pub struct Reading {
    pub name: String,
    pub level: Option<u8>,
}

fn init_com() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// ¿Está abierta la ventana de Configuración?
pub fn settings_open() -> bool {
    unsafe {
        let title = wide("Settings");
        let hwnd = FindWindowW(windows::core::PCWSTR::null(), windows::core::PCWSTR(title.as_ptr()));
        if hwnd.is_ok() && !hwnd.unwrap().0.is_null() {
            return true;
        }
        let title_es = wide("Configuración");
        let hwnd = FindWindowW(
            windows::core::PCWSTR::null(),
            windows::core::PCWSTR(title_es.as_ptr()),
        );
        hwnd.is_ok() && !hwnd.unwrap().0.is_null()
    }
}

/// Abre (si hace falta) la página de Bluetooth y la manda fuera de pantalla.
///
/// Ojo: no se puede minimizar. Una ventana minimizada no construye su árbol de
/// accesibilidad y UI Automation devuelve cero descendientes. Fuera de pantalla
/// sí lo construye y no le tapa nada al usuario.
pub fn open_settings() {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("cmd")
        .args(["/C", "start", "", "ms-settings:bluetooth"])
        .creation_flags(0x0800_0000)
        .spawn();
    for _ in 0..40 {
        std::thread::sleep(std::time::Duration::from_millis(250));
        if settings_open() {
            break;
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(2000));
    park_settings();
}

/// Mueve la ventana de Configuración a una posición (la pone o la saca de
/// pantalla sin minimizarla).
fn place_settings(x: i32, y: i32) {
    use windows::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, HWND_TOP, SWP_NOSIZE, SWP_NOACTIVATE, SWP_NOZORDER,
    };
    unsafe {
        for title in ["Settings", "Configuración"] {
            let w = wide(title);
            if let Ok(hwnd) = FindWindowW(
                windows::core::PCWSTR::null(),
                windows::core::PCWSTR(w.as_ptr()),
            ) {
                if !hwnd.0.is_null() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                    let _ = SetWindowPos(
                        hwnd,
                        Some(HWND_TOP),
                        x,
                        y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER,
                    );
                }
            }
        }
    }
}

fn park_settings() {
    place_settings(-32000, -32000);
}

/// Devuelve la ventana de Configuración fuera de pantalla. Público para que la
/// UI la aparte después de leer.
pub fn park() {
    park_settings();
}

/// Lectura completa: abre Configuración si hace falta, la trae a pantalla el
/// tiempo justo para que construya el árbol de accesibilidad, lee y la aparta.
pub fn read_with_retry() -> Vec<Reading> {
    if !settings_open() {
        open_settings();
    }
    place_settings(60, 60);
    std::thread::sleep(std::time::Duration::from_millis(1200));
    let readings = read_devices();
    park_settings();
    readings
}

/// Busca el nivel de un aparato puntual dentro de una lectura ya hecha.
pub fn find_level(readings: &[Reading], device_name: &str) -> Option<u8> {
    let wanted = device_name.trim().to_lowercase();
    let wanted_word = wanted.split_whitespace().next().unwrap_or(&wanted).to_string();
    readings
        .iter()
        .filter(|reading| reading.level.is_some())
        .find(|reading| {
            let name = reading.name.to_lowercase();
            name == wanted
                || name.contains(&wanted)
                || wanted.contains(&name)
                || (!wanted_word.is_empty() && name.contains(&wanted_word))
        })
        .and_then(|reading| reading.level)
}

/// Cierra la ventana de Configuración si la abrimos nosotros.
pub fn close_settings() {
    unsafe {
        for title in ["Settings", "Configuración"] {
            let w = wide(title);
            if let Ok(hwnd) = FindWindowW(
                windows::core::PCWSTR::null(),
                windows::core::PCWSTR(w.as_ptr()),
            ) {
                if !hwnd.0.is_null() {
                    let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                        Some(hwnd),
                        windows::Win32::UI::WindowsAndMessaging::WM_CLOSE,
                        Default::default(),
                        Default::default(),
                    );
                }
            }
        }
    }
}

fn name_of(element: &IUIAutomationElement) -> Option<String> {
    unsafe { element.CurrentName().ok().map(|name| name.to_string()) }
}

/// "HAYLOU S40, Category Communications device, Battery 90%, State Connected"
fn parse_card(text: &str) -> Option<Reading> {
    let mut parts = text.split(',');
    let name = parts.next()?.trim().to_string();
    if name.is_empty() || name.len() > 80 {
        return None;
    }
    let mut level = None;
    for part in parts {
        let part = part.trim();
        if let Some(rest) = part.strip_prefix("Battery ") {
            let number: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(value) = number.parse::<u8>() {
                if value <= 100 {
                    level = Some(value);
                }
            }
            break;
        }
    }
    Some(Reading { name, level })
}

/// Diagnóstico: qué ventanas y qué nombres ve UI Automation.
pub fn debug_dump() -> Vec<String> {
    init_com();
    let mut out = Vec::new();
    unsafe {
        let automation: IUIAutomation =
            match CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) {
                Ok(automation) => automation,
                Err(error) => return vec![format!("CoCreateInstance falló: {error}")],
            };
        let root = match automation.GetRootElement() {
            Ok(root) => root,
            Err(error) => return vec![format!("GetRootElement falló: {error}")],
        };
        out.push(format!("root: {:?}", name_of(&root)));
        let condition = match automation.CreatePropertyCondition(
            UIA_ClassNamePropertyId,
            &windows::Win32::System::Variant::VARIANT::from(BSTR::from("ApplicationFrameWindow")),
        ) {
            Ok(condition) => condition,
            Err(error) => return vec![format!("condición falló: {error}")],
        };
        let windows = match root.FindAll(TreeScope_Children, &condition) {
            Ok(windows) => windows,
            Err(error) => return vec![format!("FindAll ventanas falló: {error}")],
        };
        out.push(format!("ventanas ApplicationFrameWindow: {}", windows.Length().unwrap_or(0)));
        for index in 0..windows.Length().unwrap_or(0) {
            if let Ok(window) = windows.GetElement(index) {
                out.push(format!("  ventana {index}: {:?}", name_of(&window)));
            }
        }
        // Buscar Configuración por nombre en todo el escritorio.
        let by_name = automation
            .CreatePropertyCondition(
                UIA_NamePropertyId,
                &windows::Win32::System::Variant::VARIANT::from(BSTR::from("Settings")),
            )
            .unwrap();
        let found = root.FindAll(TreeScope_Descendants, &by_name).unwrap();
        out.push(format!("elementos con nombre 'Settings': {}", found.Length().unwrap_or(0)));
        for index in 0..found.Length().unwrap_or(0) {
            if let Ok(element) = found.GetElement(index) {
                out.push(format!(
                    "  match {index}: clase={:?} nombre={:?}",
                    element.CurrentClassName().map(|c| c.to_string()).ok(),
                    name_of(&element)
                ));
                let true_condition = automation.CreateTrueCondition().unwrap();
                let all = element.FindAll(TreeScope_Descendants, &true_condition).unwrap();
                out.push(format!("    descendientes: {}", all.Length().unwrap_or(0)));
                let mut shown = 0;
                for position in 0..all.Length().unwrap_or(0) {
                    if let Ok(child) = all.GetElement(position) {
                        let text = name_of(&child).unwrap_or_default();
                        if text.contains("Battery") || text.contains("Bater") || text.contains("HAYLOU") {
                            out.push(format!(
                                "    [{:?}] {text}",
                                child.CurrentControlType().map(|t| t.0).unwrap_or(0)
                            ));
                            shown += 1;
                            if shown > 12 {
                                break;
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

/// Lee todas las tarjetas de dispositivo que muestran batería.
pub fn read_devices() -> Vec<Reading> {
    // El árbol de accesibilidad de una UWP tarda en construirse: se reintenta.
    let mut out = Vec::new();
    for attempt in 0..4 {
        out = read_devices_once();
        if !out.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(500 + 300 * attempt));
    }
    out
}

fn read_devices_once() -> Vec<Reading> {
    init_com();
    // Si la ventana está minimizada o fuera de pantalla no expone accesibilidad:
    // se trae a un rincón visible, se lee, y se la vuelve a mandar afuera.
    if settings_open() {
        place_settings(60, 60);
        std::thread::sleep(std::time::Duration::from_millis(700));
    }
    let mut out = Vec::new();
    unsafe {
        let automation: IUIAutomation =
            match CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) {
                Ok(automation) => automation,
                Err(_) => return out,
            };
        let root = match automation.GetRootElement() {
            Ok(root) => root,
            Err(_) => return out,
        };
        let condition = match automation.CreatePropertyCondition(
            UIA_ClassNamePropertyId,
            &windows::Win32::System::Variant::VARIANT::from(BSTR::from("ApplicationFrameWindow")),
        ) {
            Ok(condition) => condition,
            Err(_) => return out,
        };
        let windows = match root.FindAll(TreeScope_Children, &condition) {
            Ok(windows) => windows,
            Err(_) => return out,
        };
        let count = windows.Length().unwrap_or(0);
        for index in 0..count {
            let window = match windows.GetElement(index) {
                Ok(window) => window,
                Err(_) => continue,
            };
            let title = name_of(&window).unwrap_or_default();
            if !title.contains("Settings") && !title.contains("Configuraci") {
                continue;
            }
            let all = match window.FindAll(TreeScope_Descendants, &automation.CreateTrueCondition().unwrap()) {
                Ok(all) => all,
                Err(_) => continue,
            };
            for position in 0..all.Length().unwrap_or(0) {
                let element = match all.GetElement(position) {
                    Ok(element) => element,
                    Err(_) => continue,
                };
                let text = match name_of(&element) {
                    Some(text) => text,
                    None => continue,
                };
                if !text.contains("Battery ") && !text.contains("Batería ") {
                    continue;
                }
                let normalized = text
                    .replace("Batería ", "Battery ")
                    .replace(", Categoría ", ", Category ");
                if let Some(reading) = parse_card(&normalized) {
                    if reading.level.is_some() {
                        out.push(reading);
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out.dedup_by(|a, b| a.name.eq_ignore_ascii_case(&b.name));
    out
}

/// Busca el nivel de un aparato puntual por nombre aproximado.
pub fn level_for(device_name: &str) -> Option<u8> {
    let wanted = device_name.trim().to_lowercase();
    read_devices()
        .into_iter()
        .filter(|reading| reading.level.is_some())
        .find(|reading| {
            let name = reading.name.to_lowercase();
            name == wanted || name.contains(&wanted) || wanted.contains(&name)
        })
        .and_then(|reading| reading.level)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_settings_card() {
        let reading = parse_card("HAYLOU S40, Category Communications device, Battery 90%, State Connected audio").unwrap();
        assert_eq!(reading.name, "HAYLOU S40");
        assert_eq!(reading.level, Some(90));
    }

    #[test]
    fn ignores_unknown_battery() {
        let reading = parse_card("Keychron K2, Category Keyboard, Battery Unknown, State Not connected").unwrap();
        assert_eq!(reading.level, None);
    }

    #[test]
    fn parses_spanish_card() {
        let reading = parse_card("HAYLOU S40, Categoría Dispositivo de comunicaciones, Battery 77%, State Connected").unwrap();
        assert_eq!(reading.level, Some(77));
    }
}
