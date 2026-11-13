//! Icono de bandeja de Farol: hover con panel rápido, clic para la ventana y
//! menú contextual con presets de brillo.
//!
//! Corre en su propio hilo con un bucle de mensajes Win32 y avisa a la UI por
//! un canal. Usa la versión 4 de `Shell_NotifyIcon`, que es la única que
//! notifica el hover (`NIN_POPUPOPEN` / `NIN_POPUPCLOSE`).

#![allow(clippy::upper_case_acronyms)]

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NIM_SETVERSION, NOTIFYICONDATAW, NOTIFYICON_VERSION_4,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetCursorPos, GetMessageW, LoadImageW, PostMessageW, PostQuitMessage,
    RegisterClassW, SetForegroundWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, WM_APP, WM_COMMAND, WM_DESTROY,
    WM_NULL, WM_RBUTTONUP, WNDCLASSW, IMAGE_ICON, LR_LOADFROMFILE, MF_SEPARATOR, MF_STRING,
};

const WM_TRAY: u32 = WM_APP + 1;
const ID_SHOW: u16 = 1;
const ID_PANEL: u16 = 2;
const ID_PRESET_BASE: u16 = 100;
const ID_RESTORE: u16 = 10;
const ID_QUIT: u16 = 11;

// Eventos de la versión 4 de Shell_NotifyIcon.
const NIN_SELECT: u32 = 0x0400;
const NIN_POPUPOPEN: u32 = 0x0406;
const NIN_POPUPCLOSE: u32 = 0x0407;

/// Eventos que el hilo de bandeja manda a la UI.
#[derive(Clone, Copy, Debug)]
pub enum TrayEvent {
    Show,
    Preset(u8),
    Restore,
    Quit,
    /// El puntero entró al icono: abrir el panel rápido en esa posición.
    PopupOpen(i32, i32),
    /// El puntero salió del icono.
    PopupClose,
}

static SENDER: OnceLock<Sender<TrayEvent>> = OnceLock::new();

/// Log de eventos de bandeja cuando `FAROL_DEBUG` está definido.
fn trace(line: &str) {
    if std::env::var_os("FAROL_DEBUG").is_none() {
        return;
    }
    if let Some(base) = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from) {
        let path = base.join("Farol").join("tray.log");
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            use std::io::Write;
            let _ = writeln!(file, "{line}");
        }
    }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TRAY => {
            // Versión 4: LOWORD(lParam) = evento; wParam trae las coordenadas.
            let event = (lparam & 0xFFFF) as u32;
            let x = (wparam & 0xFFFF) as u16 as i16 as i32;
            let y = ((wparam >> 16) & 0xFFFF) as u16 as i16 as i32;
            trace(&format!("evento 0x{event:04X} x={x} y={y}"));
            match event {
                NIN_SELECT => {
                    if let Some(tx) = SENDER.get() {
                        let _ = tx.send(TrayEvent::Show);
                    }
                }
                NIN_POPUPOPEN => {
                    if let Some(tx) = SENDER.get() {
                        let _ = tx.send(TrayEvent::PopupOpen(x, y));
                    }
                }
                NIN_POPUPCLOSE => {
                    if let Some(tx) = SENDER.get() {
                        let _ = tx.send(TrayEvent::PopupClose);
                    }
                }
                0x0202 /* WM_LBUTTONUP */ => {
                    if let Some(tx) = SENDER.get() {
                        let _ = tx.send(TrayEvent::Show);
                    }
                }
                0x0205 /* WM_RBUTTONUP */ => show_menu(hwnd),
                _ => {}
            }
            0
        }
        WM_COMMAND => {
            let id = (wparam & 0xFFFF) as u16;
            if let Some(tx) = SENDER.get() {
                let event = match id {
                    ID_SHOW => Some(TrayEvent::Show),
                    ID_PANEL => {
                        let mut point = POINT { x: 0, y: 0 };
                        GetCursorPos(&mut point);
                        Some(TrayEvent::PopupOpen(point.x, point.y))
                    }
                    ID_RESTORE => Some(TrayEvent::Restore),
                    ID_QUIT => Some(TrayEvent::Quit),
                    _ if id >= ID_PRESET_BASE => Some(TrayEvent::Preset((id - ID_PRESET_BASE) as u8)),
                    _ => None,
                };
                if let Some(event) = event {
                    let _ = tx.send(event);
                }
            }
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn show_menu(hwnd: HWND) {
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    let show: Vec<u16> = wide("Abrir Farol");
    AppendMenuW(menu, MF_STRING, ID_SHOW as usize, show.as_ptr());
    let panel: Vec<u16> = wide("Panel rápido");
    AppendMenuW(menu, MF_STRING, ID_PANEL as usize, panel.as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    let header: Vec<u16> = wide("Brillo en todas las pantallas");
    AppendMenuW(menu, MF_STRING | 0x0000_0800 /* MF_GRAYED */, 0, header.as_ptr());
    for preset in [100u8, 75, 50, 25, 0] {
        let label: Vec<u16> = wide(&format!("{preset}%"));
        AppendMenuW(
            menu,
            MF_STRING,
            (ID_PRESET_BASE + preset as u16) as usize,
            label.as_ptr(),
        );
    }
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    let restore: Vec<u16> = wide("Restaurar perfil guardado");
    AppendMenuW(menu, MF_STRING, ID_RESTORE as usize, restore.as_ptr());
    let quit: Vec<u16> = wide("Salir");
    AppendMenuW(menu, MF_STRING, ID_QUIT as usize, quit.as_ptr());

    let mut point = POINT { x: 0, y: 0 };
    if GetCursorPos(&mut point) != 0 {
        SetForegroundWindow(hwnd);
        let command = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_LEFTALIGN,
            point.x,
            point.y,
            0,
            hwnd,
            std::ptr::null(),
        );
        if command != 0 {
            PostMessageW(hwnd, WM_COMMAND, command as WPARAM, 0);
        }
        PostMessageW(hwnd, WM_NULL, 0, 0);
    }
    DestroyMenu(menu);
}

/// Arranca el icono de bandeja. Devuelve el receptor de eventos.
pub fn start(icon_path: Option<PathBuf>) -> Option<Receiver<TrayEvent>> {
    let (tx, rx) = mpsc::channel();
    let _ = SENDER.set(tx);
    std::thread::Builder::new()
        .name("farol-tray".into())
        .spawn(move || unsafe {
            let instance = GetModuleHandleW(std::ptr::null());
            let class_name = wide("FarolTrayWindow");
            let mut wc: WNDCLASSW = std::mem::zeroed();
            wc.lpfnWndProc = Some(wnd_proc);
            wc.hInstance = instance;
            wc.lpszClassName = class_name.as_ptr();
            if RegisterClassW(&wc) == 0 {
                return;
            }
            let title = wide("Farol");
            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                title.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                instance,
                std::ptr::null_mut(),
            );
            if hwnd.is_null() {
                return;
            }
            let mut data: NOTIFYICONDATAW = std::mem::zeroed();
            data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            data.hWnd = hwnd;
            data.uID = 1;
            data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
            data.uCallbackMessage = WM_TRAY;
            let tip = wide("Farol · pantallas y Bluetooth");
            for (i, unit) in tip.iter().enumerate().take(127) {
                data.szTip[i] = *unit;
            }
            let icon = icon_path
                .as_ref()
                .map(|path| {
                    let path_w = wide(&path.to_string_lossy());
                    LoadImageW(
                        std::ptr::null_mut(),
                        path_w.as_ptr(),
                        IMAGE_ICON,
                        0,
                        0,
                        LR_LOADFROMFILE,
                    )
                })
                .filter(|handle| !handle.is_null());
            match icon {
                Some(handle) => data.hIcon = handle as *mut c_void,
                None => {
                    data.uFlags &= !NIF_ICON;
                }
            }
            if Shell_NotifyIconW(NIM_ADD, &data) == 0 {
                DestroyWindow(hwnd);
                return;
            }
            data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            Shell_NotifyIconW(NIM_SETVERSION, &data);
            Shell_NotifyIconW(NIM_MODIFY, &data);

            let mut msg: windows_sys::Win32::UI::WindowsAndMessaging::MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            Shell_NotifyIconW(NIM_DELETE, &data);
            DestroyWindow(hwnd);
        })
        .ok()?;
    std::thread::sleep(std::time::Duration::from_millis(120));
    Some(rx)
}
