//! Icono de bandeja de Farol: hover con panel rápido, clic para la ventana y
//! menú contextual con presets de brillo.
//!
//! Corre en su propio hilo con un bucle de mensajes Win32 y avisa a la UI por
//! un canal. Usa la versión 4 de `Shell_NotifyIcon`, que es la única que
//! notifica el hover (`NIN_POPUPOPEN` / `NIN_POPUPCLOSE`).

#![allow(clippy::upper_case_acronyms)]

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconGetRect, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD,
    NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NOTIFYICONDATAW, NOTIFYICONIDENTIFIER,
    NOTIFYICON_VERSION_4, NIF_INFO, NIIF_INFO,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, FindWindowW, GetCursorPos, GetMessageW, LoadImageW, PostMessageW,
    PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SetForegroundWindow, SetTimer,
    ShowWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, WM_APP, WM_COMMAND, WM_DESTROY, WM_NULL,
    WM_RBUTTONUP, WM_TIMER, WNDCLASSW,
    SW_HIDE, SW_SHOWNOACTIVATE, IMAGE_ICON, LR_LOADFROMFILE, MF_SEPARATOR, MF_STRING,
};

const WM_TRAY: u32 = WM_APP + 1;
const TIMER_HOVER: usize = 7;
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
/// ¿El cursor estaba sobre el icono en el último chequeo?
static HOVERING: AtomicBool = AtomicBool::new(false);
/// La UI avisa acá si el panel rápido está a la vista.
pub static PANEL_VISIBLE: AtomicBool = AtomicBool::new(false);

/// ¿El cursor está sobre el icono? La UI lo usa para no cerrar el panel.
pub fn hovering() -> bool {
    HOVERING.load(Ordering::Relaxed)
}

static TRAY_HWND: OnceLock<isize> = OnceLock::new();

/// Solicita una notificación discreta a Windows. El sistema puede silenciarla
/// por las preferencias de notificaciones o por el modo de concentración.
pub fn notify(title: &str, message: &str) -> bool {
    let Some(hwnd) = TRAY_HWND.get() else { return false; };
    unsafe {
        let mut data: NOTIFYICONDATAW = std::mem::zeroed();
        data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = *hwnd as HWND;
        data.uID = 1;
        data.uFlags = NIF_INFO;
        data.dwInfoFlags = NIIF_INFO;
        for (slot, value) in data.szInfoTitle.iter_mut().take(63).zip(title.encode_utf16()) {
            *slot = value;
        }
        for (slot, value) in data.szInfo.iter_mut().take(255).zip(message.encode_utf16()) {
            *slot = value;
        }
        Shell_NotifyIconW(NIM_MODIFY, &data) != 0
    }
}
/// Mensaje que Windows broadcast cuando reinicia el shell: hay que re-agregar
/// el icono o queda invisible hasta el próximo arranque.
static TASKBAR_CREATED: OnceLock<u32> = OnceLock::new();
static ICON_PATH: OnceLock<Option<PathBuf>> = OnceLock::new();

/// Agrega (o re-agrega) el icono al área de notificación.
unsafe fn add_icon(hwnd: HWND) -> bool {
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
    let icon = ICON_PATH
        .get()
        .and_then(|path| path.as_ref())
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
        trace(&format!(
            "NIM_ADD falló: {}",
            windows_sys::Win32::Foundation::GetLastError()
        ));
        return false;
    }
    data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
    Shell_NotifyIconW(NIM_SETVERSION, &data);
    Shell_NotifyIconW(NIM_MODIFY, &data);
    trace(&format!("icono agregado, hwnd={hwnd:?}"));
    HOVERING.store(false, Ordering::Relaxed);
    true
}

/// Muestra u oculta la ventana principal a nivel Win32.
///
/// egui/winit no siempre trae al frente una ventana que estuvo oculta en la
/// bandeja, así que el panel rápido quedaba invisible aunque el código creyera
/// que estaba mostrado. `SW_SHOWNOACTIVATE` lo muestra sin robar el foco.
pub fn show_main(visible: bool) {
    unsafe {
        let title = wide("Farol");
        let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
        if hwnd.is_null() {
            return;
        }
        let cmd = if visible { SW_SHOWNOACTIVATE } else { SW_HIDE };
        ShowWindow(hwnd, cmd);

    }
}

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
    if let Some(created) = TASKBAR_CREATED.get() {
        if msg == *created {
            trace("TaskbarCreated: re-agregando icono");
            add_icon(hwnd);
            return 0;
        }
    }
    match msg {
        WM_TRAY => {
            // Versión 4: LOWORD(lParam) = evento; wParam trae las coordenadas.
            let event = (lparam & 0xFFFF) as u32;
            let x = (wparam & 0xFFFF) as u16 as i16 as i32;
            let y = ((wparam >> 16) & 0xFFFF) as u16 as i16 as i32;
            trace(&format!("evento 0x{event:04X} x={x} y={y}"));
            match event {
                // Clic izquierdo: abre la ventana de Farol.
                NIN_SELECT => {
                    if let Some(tx) = SENDER.get() {
                        let _ = tx.send(TrayEvent::Show);
                    }
                }
                // Hover real: Windows lo manda recién cuando el mouse se queda
                // quieto sobre el icono (la misma demora que un tooltip). Antes
                // un temporizador abría el panel apenas el cursor rozaba el
                // icono o la flechita de iconos ocultos.
                NIN_POPUPOPEN => {
                    if lbutton_down() {
                        return 0;
                    }
                    HOVERING.store(true, Ordering::Relaxed);
                    POPUP_SENT.store(true, Ordering::Relaxed);
                    if let Some(tx) = SENDER.get() {
                        let (ax, ay) = icon_anchor().unwrap_or((x, y));
                        let _ = tx.send(TrayEvent::PopupOpen(ax, ay));
                    }
                }
                NIN_POPUPCLOSE => {
                    HOVERING.store(false, Ordering::Relaxed);
                    if let Some(tx) = SENDER.get() {
                        let _ = tx.send(TrayEvent::PopupClose);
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
        WM_TIMER => {
            check_hover();
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn check_hover() {
    let hwnd = match TRAY_HWND.get() {
        Some(hwnd) => *hwnd as HWND,
        None => return,
    };
    let identifier = NOTIFYICONIDENTIFIER {
        cbSize: std::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32,
        hWnd: hwnd,
        uID: 1,
        guidItem: windows_sys::core::GUID::from_u128(0),
    };
    let mut rect: RECT = std::mem::zeroed();
    // Si el icono está en el desplegable de ocultos, GetRect falla: no hay hover.
    if Shell_NotifyIconGetRect(&identifier, &mut rect) < 0 {
        if HOVERING.swap(false, Ordering::Relaxed) {
            if let Some(tx) = SENDER.get() {
                let _ = tx.send(TrayEvent::PopupClose);
            }
        }
        return;
    }
    let mut point = POINT { x: 0, y: 0 };
    if GetCursorPos(&mut point) == 0 {
        return;
    }
    // Un pequeño margen evita parpadeos sin activar el panel sobre iconos vecinos.
    let margin = 4;
    let inside = point.x >= rect.left - margin
        && point.x < rect.right + margin
        && point.y >= rect.top - margin
        && point.y < rect.bottom + margin;
    // El rect del icono a veces salta entre el icono y la flechita de ocultos:
    // solo cuenta como hover si el rect es el mismo que en el chequeo anterior.
    let packed = ((rect.left as i64) << 32) | (rect.top as u32 as i64);
    let stable = LAST_RECT.swap(packed, Ordering::Relaxed) == packed;
    let inside = inside && stable && !lbutton_down();
    let was_inside = HOVERING.swap(inside, Ordering::Relaxed);
    if inside {
        // Respaldo por si Windows no manda NIN_POPUPOPEN: abrir recién tras
        // ~0,7 s de mouse quieto sobre el icono, nunca al primer roce.
        let ticks = INSIDE_TICKS.fetch_add(1, Ordering::Relaxed) + 1;
        if ticks == 6 && !POPUP_SENT.swap(true, Ordering::Relaxed) {
            if let Some(tx) = SENDER.get() {
                let _ = tx.send(TrayEvent::PopupOpen(rect.right, rect.top));
            }
        }
    } else {
        INSIDE_TICKS.store(0, Ordering::Relaxed);
        if was_inside {
            POPUP_SENT.store(false, Ordering::Relaxed);
            if let Some(tx) = SENDER.get() {
                let _ = tx.send(TrayEvent::PopupClose);
            }
        }
    }
}

static LAST_RECT: AtomicI64 = AtomicI64::new(0);
static INSIDE_TICKS: AtomicU32 = AtomicU32::new(0);
/// Ya se pidió abrir el panel en este hover (evita abrirlo dos veces).
static POPUP_SENT: AtomicBool = AtomicBool::new(false);

/// Con el botón izquierdo apretado (por ejemplo, abriendo la flechita de
/// iconos ocultos) no se abre el panel.
fn lbutton_down() -> bool {
    unsafe { (GetAsyncKeyState(0x01 /* VK_LBUTTON */) as u16 & 0x8000) != 0 }
}

/// Esquina superior derecha del icono, para anclar el panel.
fn icon_anchor() -> Option<(i32, i32)> {
    unsafe {
        let hwnd = *TRAY_HWND.get()? as HWND;
        let identifier = NOTIFYICONIDENTIFIER {
            cbSize: std::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: hwnd,
            uID: 1,
            guidItem: windows_sys::core::GUID::from_u128(0),
        };
        let mut rect: RECT = std::mem::zeroed();
        (Shell_NotifyIconGetRect(&identifier, &mut rect) >= 0).then_some((rect.right, rect.top))
    }
}

/// Saca (o devuelve) el botón de Farol de la barra de tareas.
///
/// En la bandeja la ventana sigue viva fuera de pantalla para que la UI
/// procese eventos; como ventana de herramientas no tiene botón en la barra
/// de tareas ni aparece en Alt+Tab.
pub fn set_taskbar_button(show: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, GWL_EXSTYLE, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
        IsWindowVisible, SW_SHOWNOACTIVATE as SHOW_NA,
    };
    unsafe {
        let title = wide("Farol");
        let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
        if hwnd.is_null() {
            return;
        }
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let wanted = if show {
            (style | WS_EX_APPWINDOW) & !WS_EX_TOOLWINDOW
        } else {
            (style | WS_EX_TOOLWINDOW) & !WS_EX_APPWINDOW
        };
        if wanted == style {
            return;
        }
        // La barra de tareas solo relee el estilo al ocultar y volver a mostrar.
        let visible = IsWindowVisible(hwnd) != 0;
        if visible {
            ShowWindow(hwnd, SW_HIDE);
        }
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, wanted as isize);
        if visible {
            ShowWindow(hwnd, SHOW_NA);
        }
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
                trace(&format!(
                    "RegisterClassW falló: {}",
                    windows_sys::Win32::Foundation::GetLastError()
                ));
                return;
            }
            let title = wide("FarolTrayWindow");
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
                trace("CreateWindowExW falló");
                return;
            }
            let _ = ICON_PATH.set(icon_path.clone());
            let created = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
            if created != 0 {
                let _ = TASKBAR_CREATED.set(created);
            }
            if !add_icon(hwnd) {
                DestroyWindow(hwnd);
                return;
            }
            let _ = TRAY_HWND.set(hwnd as isize);
            SetTimer(hwnd, TIMER_HOVER, 120, None);

            let mut msg: windows_sys::Win32::UI::WindowsAndMessaging::MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let mut bye: NOTIFYICONDATAW = std::mem::zeroed();
            bye.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            bye.hWnd = hwnd;
            bye.uID = 1;
            Shell_NotifyIconW(NIM_DELETE, &bye);
            DestroyWindow(hwnd);
        })
        .ok()?;
    std::thread::sleep(std::time::Duration::from_millis(120));
    Some(rx)
}
