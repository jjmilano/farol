//! Ventana nativa de Farol (egui/eframe): pantallas y dispositivos Bluetooth.
//!
//! El motor corre en un hilo aparte (`Engine`) para que las lecturas DDC/CI y
//! GATT —que tardan decenas o cientos de milisegundos— no congelen la UI.

// Consola visible en builds de debug (para ver panics); en release, sin ventana.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use farol::bt::BtDevice;
use farol::bt_gatt::BatteryCache;
use farol::config::Config;
use farol::monitor::{Display, Displays};

const ACCENT: egui::Color32 = egui::Color32::from_rgb(224, 168, 74);
const OK: egui::Color32 = egui::Color32::from_rgb(104, 190, 120);
const WARN: egui::Color32 = egui::Color32::from_rgb(226, 168, 70);
const BAD: egui::Color32 = egui::Color32::from_rgb(214, 92, 84);

const POPUP_WIDTH: f32 = 330.0;
const POPUP_HEIGHT: f32 = 420.0;

enum Cmd {
    Brightness(usize, u8),
    Contrast(usize, u8),
    Input(usize, u32),
    Refresh,
    Save,
    Restore,
    Tab(String),
    ReadWindows,
}

#[derive(Default)]
struct Snapshot {
    displays: Vec<Display>,
    devices: Vec<BtDevice>,
    note: String,
    at: Option<Instant>,
}

struct Engine {
    tx: Sender<Cmd>,
    rx: Receiver<Snapshot>,
    latest: Snapshot,
}

impl Engine {
    fn start(config: Config) -> Self {
        let (tx, cmd_rx) = mpsc::channel::<Cmd>();
        let (snap_tx, snap_rx) = mpsc::channel::<Snapshot>();
        std::thread::Builder::new()
            .name("farol-engine".into())
            .spawn(move || worker(cmd_rx, snap_tx, config))
            .ok();
        Engine {
            tx,
            rx: snap_rx,
            latest: Snapshot::default(),
        }
    }

    fn pump(&mut self) {
        while let Ok(snapshot) = self.rx.try_recv() {
            self.latest = snapshot;
        }
    }

    fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }
}

fn worker(rx: Receiver<Cmd>, tx: Sender<Snapshot>, mut config: Config) {
    farol::dpi_aware();
    let mut displays = Displays::scan();
    let mut cache = BatteryCache::default();
    let mut note = String::new();
    let poll = Duration::from_millis(config.poll_ms.max(1500));
    let mut devices = farol::devices_with_battery(&mut cache, &mut config, true);
    // Niveles leídos de la UI de Windows, por nombre. Se reaplican en cada
    // refresco porque el sondeo normal no puede leerlos.
    let uia_levels: Arc<Mutex<HashMap<String, u8>>> = Arc::new(Mutex::new(HashMap::new()));
    let uia_for_emit = uia_levels.clone();

    let emit = move |displays: &Displays, devices: &[BtDevice], note: &str| {
        let mut devices = devices.to_vec();
        if let Ok(levels) = uia_for_emit.lock() {
            for device in devices.iter_mut() {
                if device.battery.is_some() {
                    continue;
                }
                if let Some(level) = levels.get(&device.name) {
                    device.battery = Some(*level);
                    device.source = Some("windows-uia".to_string());
                }
            }
        }
        Snapshot {
            displays: displays.items.clone(),
            devices,
            note: note.to_string(),
            at: Some(Instant::now()),
        }
    };
    let _ = write_cache(&displays.items, &devices);
    if std::env::var_os("FAROL_DEBUG").is_some() {
        for d in &displays.items {
            eprintln!(
                "[engine] {} · {:?} · brillo {:?} · contraste {:?}",
                d.name,
                d.backend,
                d.brightness,
                d.contrast
            );
        }
    }
    let _ = tx.send(emit(&displays, &devices, &note));

    // Si hay aparatos de audio conectados sin nivel, se le pregunta a Windows
    // una vez al arrancar (en segundo plano, para no trabar la UI).
    if devices.iter().any(|d| d.connected && d.battery.is_none()) {
        let tx_bg = tx.clone();
        let displays_bg = displays.items.clone();
        let mut devices_bg = devices.clone();
        let levels_bg = uia_levels.clone();
        let mut config_bg = config.clone();
        std::thread::Builder::new()
            .name("farol-uia".into())
            .spawn(move || {
                if !farol::uia_battery::settings_open() {
                    farol::uia_battery::open_settings();
                }
                let readings = farol::uia_battery::read_with_retry();
                let mut updated = 0;
                for device in devices_bg.iter_mut() {
                    if device.battery.is_some() {
                        continue;
                    }
                    if let Some(level) = farol::uia_battery::find_level(&readings, &device.name) {
                        device.battery = Some(level);
                        device.source = Some("windows-uia".to_string());
                        if let Ok(mut levels) = levels_bg.lock() {
                            levels.insert(device.name.clone(), level);
                        }
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs())
                            .unwrap_or(0);
                        config_bg.bt_battery.insert(
                            device.mac.clone(),
                            farol::config::StoredBattery { level, at: now },
                        );
                        updated += 1;
                    }
                }
                farol::uia_battery::park();
                if updated > 0 {
                    let _ = config_bg.save();
                    let _ = tx_bg.send(Snapshot {
                        displays: displays_bg,
                        devices: devices_bg,
                        note: String::new(),
                        at: Some(Instant::now()),
                    });
                }
            })
            .ok();
    }

    loop {
        match rx.recv_timeout(poll) {
            Ok(Cmd::Refresh) => {
                displays = Displays::scan();
                devices = farol::devices_with_battery(&mut cache, &mut config, true);
                let _ = tx.send(emit(&displays, &devices, &note));
            }
            Ok(Cmd::Save) => {
                for d in &displays.items {
                    let mut prefs = config.prefs(&d.id);
                    prefs.brightness = d.brightness.map(|r| r.percent());
                    prefs.contrast = d.contrast.map(|r| r.percent());
                    prefs.input = d.current_input;
                    config.set_prefs(&d.id, prefs);
                }
                note = match config.save() {
                    Ok(()) => "perfil guardado".to_string(),
                    Err(e) => format!("no pude guardar: {e}"),
                };
                let _ = tx.send(emit(&displays, &devices, &note));
            }
            Ok(Cmd::Restore) => {
                let lines = displays.restore_saved(&config);
                note = if lines.is_empty() {
                    "no había perfil guardado".to_string()
                } else {
                    format!("restaurado: {}", lines.join(" · "))
                };
                let _ = tx.send(emit(&displays, &devices, &note));
            }
            Ok(Cmd::ReadWindows) => {
                note = "leyendo la batería de Windows…".to_string();
                let _ = tx.send(emit(&displays, &devices, &note));
                if !farol::uia_battery::settings_open() {
                    farol::uia_battery::open_settings();
                }
                let readings = farol::uia_battery::read_with_retry();
                let mut updated = 0;
                for device in devices.iter_mut() {
                    if device.battery.is_some() {
                        continue;
                    }
                    if let Some(level) = farol::uia_battery::find_level(&readings, &device.name) {
                        device.battery = Some(level);
                        device.source = Some("windows-uia".to_string());
                        device.battery_age_s = Some(0);
                        // Persistir para el próximo arranque.
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs())
                            .unwrap_or(0);
                        config.bt_battery.insert(
                            device.mac.clone(),
                            farol::config::StoredBattery { level, at: now },
                        );
                        updated += 1;
                    }
                }
                if updated > 0 {
                    let _ = config.save();
                }
                farol::uia_battery::park();
                note = if updated > 0 {
                    format!("batería leída de Windows para {updated} dispositivo(s)")
                } else if readings.is_empty() {
                    "Windows no expuso la lista de dispositivos".to_string()
                } else {
                    "Windows no muestra batería para estos aparatos".to_string()
                };
                let _ = write_cache(&displays.items, &devices);
                let _ = tx.send(emit(&displays, &devices, &note));
            }
            Ok(cmd) => {
                match cmd {
                    Cmd::Brightness(index, pct) => {
                        note = match displays.set_brightness(index, pct) {
                            Ok(()) => String::new(),
                            Err(e) => format!("{}: {e}", displays.items[index].name),
                        };
                        if let Some(d) = displays.items.get(index) {
                            let mut prefs = config.prefs(&d.id);
                            prefs.brightness = Some(pct);
                            config.set_prefs(&d.id, prefs);
                            let _ = config.save();
                        }
                    }
                    Cmd::Contrast(index, pct) => {
                        note = match displays.set_contrast(index, pct) {
                            Ok(()) => String::new(),
                            Err(e) => format!("{}: {e}", displays.items[index].name),
                        };
                    }
                    Cmd::Input(index, code) => {
                        note = match displays.set_input(index, code) {
                            Ok(()) => String::new(),
                            Err(e) => format!("{}: {e}", displays.items[index].name),
                        };
                    }
                    Cmd::Refresh | Cmd::Save | Cmd::Restore | Cmd::ReadWindows => {}
                    Cmd::Tab(name) => {
                        config.last_tab = Some(name);
                        let _ = config.save();
                    }
                }
                let _ = tx.send(emit(&displays, &devices, &note));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                displays.refresh();
                devices = farol::devices_with_battery(&mut cache, &mut config, true);
                let _ = tx.send(emit(&displays, &devices, &note));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
}

#[derive(Default, PartialEq, Eq, Clone, Copy)]
enum Mode {
    #[default]
    Main,
    Popup,
}

#[derive(Default)]
struct App {
    engine: Option<Engine>,
    tab: Tab,
    pending: HashMap<String, (u8, Instant)>,
    last_send: HashMap<String, Instant>,
    show_offline: bool,
    tray: Option<Receiver<farol::tray::TrayEvent>>,
    hidden: bool,
    quitting: bool,
    latest_cache: Option<(Vec<Display>, Vec<BtDevice>)>,
    popup_pos: Option<[f32; 2]>,
    popup_size: [f32; 2],
    popup_close_at: Option<Instant>,
    /// Punto de anclaje del panel (arriba del icono de la bandeja), en puntos.
    popup_anchor: Option<[f32; 2]>,
    read_triggered: bool,
    mode: Mode,
}

#[derive(PartialEq, Eq, Default)]
enum Tab {
    #[default]
    Displays,
    Devices,
}

impl App {
    fn new() -> Self {
        let config = Config::load();
        let tab = match config.last_tab.as_deref() {
            Some("devices") => Tab::Devices,
            _ => Tab::Displays,
        };
        // Atajo de diagnóstico para revisar el panel de bandeja sin hover real.
        let popup_pos = std::env::var_os("FAROL_POPUP").map(|_| [700.0, 300.0]);
        let mode = if popup_pos.is_some() {
            Mode::Popup
        } else {
            Mode::Main
        };
        App {
            engine: Some(Engine::start(config)),
            tab,
            tray: farol::tray::start(icon_path()),
            hidden: false,
            quitting: false,
            latest_cache: read_cache(),
            popup_pos,
            popup_size: [POPUP_WIDTH, POPUP_HEIGHT],
            mode,
            ..Default::default()
        }
    }

    /// Recalcula posición y tamaño del panel a partir del ancla (el icono),
    /// dejándolo siempre dentro de la pantalla del monitor actual.
    fn place_popup(&mut self, ctx: &egui::Context) {
        let anchor = match self.popup_anchor {
            Some(anchor) => anchor,
            None => return,
        };
        let screen = ctx
            .input(|i| i.viewport().monitor_size)
            .map(|size| [size.x, size.y])
            .unwrap_or([anchor[0], anchor[1]]);
        let [w, h] = self.popup_size;
        let x = (anchor[0] - w + 16.0).clamp(8.0, (screen[0] - w - 8.0).max(8.0));
        let y = (anchor[1] - h - 10.0).clamp(8.0, (screen[1] - h - 8.0).max(8.0));
        self.popup_pos = Some([x, y]);
    }

    fn enter_popup(&mut self, ctx: &egui::Context) {
        self.mode = Mode::Popup;
        self.hidden = false;
        self.popup_close_at = Some(Instant::now() + Duration::from_millis(2500));
        ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
            egui::WindowLevel::AlwaysOnTop,
        ));
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        farol::tray::PANEL_VISIBLE.store(true, Ordering::Relaxed);
        // Win32 directo: mostrar sin activar. Sin esto la ventana que estuvo
        // oculta en la bandeja no aparece hasta el próximo click.
        farol::tray::show_main(true);
        ctx.request_repaint();
    }

    /// Deja la ventana fuera de pantalla en vez de ocultarla.
    ///
    /// eframe/winit no genera frames cuando la ventana está oculta, y sin
    /// frames la UI nunca procesa los eventos de la bandeja: el hover llegaba
    /// al hilo de la bandeja y moría ahí. Fuera de pantalla sigue viva y barata.
    fn leave_popup(&mut self, ctx: &egui::Context) {
        self.mode = Mode::Popup;
        self.popup_pos = None;
        self.popup_anchor = None;
        self.popup_close_at = None;
        self.hidden = true;
        farol::tray::PANEL_VISIBLE.store(false, Ordering::Relaxed);
        ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
            egui::WindowLevel::Normal,
        ));
        ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize([240.0, 140.0].into()));
        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition([-32000.0, -32000.0].into()));
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.request_repaint_after(Duration::from_millis(250));
    }

    fn switch_tab(&mut self, tab: Tab) {
        if self.tab == tab {
            return;
        }
        let name = match tab {
            Tab::Displays => "displays",
            Tab::Devices => "devices",
        };
        self.tab = tab;
        self.engine().send(Cmd::Tab(name.to_string()));
    }

    fn engine(&self) -> &Engine {
        self.engine.as_ref().unwrap()
    }

    fn display_value(&self, d: &Display, current: Option<u8>) -> u8 {
        if let Some((value, at)) = self.pending.get(&d.id) {
            if at.elapsed() < Duration::from_millis(1500) {
                return *value;
            }
        }
        current.unwrap_or(0)
    }

    /// Aplica un cambio y lo manda al motor con un pequeño throttle para no
    /// encolar decenas de escrituras DDC mientras se arrastra el slider.
    fn set_value(&mut self, d: &Display, pct: u8, contrast: bool) {
        let key = format!("{}{}", d.id, if contrast { "c" } else { "b" });
        self.pending.insert(key.clone(), (pct, Instant::now()));
        let due = self
            .last_send
            .get(&key)
            .map(|t| t.elapsed() > Duration::from_millis(110))
            .unwrap_or(true);
        if !due {
            return;
        }
        self.last_send.insert(key, Instant::now());
        if let Some(index) = self.index_of(&d.id) {
            if contrast {
                self.engine().send(Cmd::Contrast(index, pct));
            } else {
                self.engine().send(Cmd::Brightness(index, pct));
            }
        }
    }

    fn index_of(&self, id: &str) -> Option<usize> {
        self.engine()
            .latest
            .displays
            .iter()
            .position(|d| d.id == id)
    }

    fn displays_tab(&mut self, ui: &mut egui::Ui) {
        let displays = self.engine().latest.displays.clone();
        if displays.is_empty() {
            ui.label("No encontré pantallas.");
            return;
        }
        for d in &displays {
            let mut frame = egui::Frame::group(ui.style());
            frame.inner_margin = egui::Margin::symmetric(14, 12);
            frame.fill = ui.style().visuals.faint_bg_color;
            frame.show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.heading(&d.name);
                    if d.primary {
                        ui.colored_label(ACCENT, "principal");
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new(format!(
                                "{}x{} · {}",
                                d.width,
                                d.height,
                                d.backend.label()
                            ))
                            .small()
                            .weak(),
                        );
                    });
                });

                match d.brightness {
                    Some(range) => {
                        let current = range.percent();
                        let mut value = self.display_value(d, Some(current));
                        ui.horizontal(|ui| {
                            ui.label("Brillo");
                            let slider = ui.add(
                                egui::Slider::new(&mut value, 0..=100)
                                    .show_value(false)
                                    .clamping(egui::SliderClamping::Always),
                            );
                            ui.label(format!("{value:>3}%"));
                            if slider.changed() {
                                self.set_value(d, value, false);
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                for preset in [100u8, 75, 50, 25, 0] {
                                    let button = egui::Button::new(
                                        egui::RichText::new(format!("{preset}%")).small(),
                                    )
                                    .small();
                                    if ui.add(button).clicked() {
                                        self.set_value(d, preset, false);
                                    }
                                }
                            });
                        });
                    }
                    None => {
                        ui.label(egui::RichText::new("Brillo no disponible").weak());
                    }
                }

                if let Some(range) = d.contrast {
                    let current = range.percent();
                    let mut value = self.display_value(d, Some(current));
                    ui.horizontal(|ui| {
                        ui.label("Contraste");
                        let slider = ui.add(
                            egui::Slider::new(&mut value, 0..=100)
                                .show_value(false)
                                .clamping(egui::SliderClamping::Always),
                        );
                        ui.label(format!("{value:>3}%"));
                        if slider.changed() {
                            self.set_value(d, value, true);
                        }
                    });
                }

                if !d.inputs.is_empty() {
                    ui.horizontal(|ui| {
                        ui.label("Entrada");
                        let current = d
                            .current_input
                            .and_then(|code| d.inputs.iter().find(|i| i.code == code))
                            .map(|i| i.label.clone())
                            .unwrap_or_else(|| "—".to_string());
                        let mut selected = current.clone();
                        egui::ComboBox::from_id_salt(format!("input-{}", d.id))
                            .selected_text(selected.clone())
                            .show_ui(ui, |ui| {
                                for option in &d.inputs {
                                    ui.selectable_value(
                                        &mut selected,
                                        option.label.clone(),
                                        &option.label,
                                    );
                                }
                            });
                        if selected != current {
                            if let Some(option) = d.inputs.iter().find(|i| i.label == selected) {
                                let code = option.code;
                                if let Some(index) = self.index_of(&d.id) {
                                    self.engine().send(Cmd::Input(index, code));
                                }
                            }
                        }
                    });
                }

                if let Some(error) = &d.error {
                    ui.colored_label(WARN, error);
                }
            });
            ui.add_space(8.0);
        }
    }

    fn devices_tab(&mut self, ui: &mut egui::Ui) {
        let devices = self.engine().latest.devices.clone();
        let connected = devices.iter().filter(|d| d.connected).count();
        ui.horizontal(|ui| {
            ui.label(format!("{connected} conectados"));
            ui.label(egui::RichText::new(format!("· {} emparejados", devices.len())).weak());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.checkbox(&mut self.show_offline, "Mostrar desconectados");
            });
        });
        ui.add_space(6.0);

        for d in devices.iter().filter(|d| d.connected || self.show_offline) {
            let mut frame = egui::Frame::group(ui.style());
            frame.inner_margin = egui::Margin::symmetric(14, 10);
            frame.fill = ui.style().visuals.faint_bg_color;
            frame.show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new(&d.name).strong());
                            ui.label(egui::RichText::new(d.kind.label()).small().weak());
                        });
                        ui.label(
                            egui::RichText::new(format!(
                                "{} · {}",
                                d.mac_pretty(),
                                if d.connected {
                                    "conectado"
                                } else {
                                    "desconectado"
                                }
                            ))
                            .small()
                            .weak(),
                        );
                        if let Some(hint) = source_label(d) {
                            ui.label(egui::RichText::new(hint).small().weak());
                        }
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        match d.battery {
                            Some(level) => {
                                let color = battery_color(level);
                                ui.label(
                                    egui::RichText::new(format!("{level}%")).color(color).monospace(),
                                );
                                let (rect, _) = ui.allocate_exact_size(
                                    egui::vec2(110.0, 14.0),
                                    egui::Sense::hover(),
                                );
                                battery_bar(ui, rect, level, color);
                            }
                            None => {
                                ui.label(
                                    egui::RichText::new("sin dato de batería").small().weak(),
                                );
                            }
                        }
                    });
                });
            });
            ui.add_space(6.0);
        }
    }
}

/// Icono de la bandeja: lo deja el instalador en `%LOCALAPPDATA%\Farol\farol.ico`.
fn icon_path() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from)?;
    let path = base.join("Farol").join("farol.ico");
    path.exists().then_some(path)
}

fn cache_path() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from)?;
    Some(base.join("Farol").join("last.json"))
}

/// Deja el último estado en disco para pintar la ventana al instante.
fn write_cache(displays: &[Display], devices: &[BtDevice]) -> std::io::Result<()> {
    let path = match cache_path() {
        Some(path) => path,
        None => return Ok(()),
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let payload = serde_json::json!({
        "displays": displays,
        "devices": devices,
        "at": std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
    });
    std::fs::write(path, serde_json::to_vec(&payload)?)
}

fn read_cache() -> Option<(Vec<Display>, Vec<BtDevice>)> {
    let path = cache_path()?;
    let text = std::fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let displays: Vec<Display> = serde_json::from_value(value.get("displays")?.clone()).ok()?;
    let devices: Vec<BtDevice> = serde_json::from_value(value.get("devices")?.clone()).ok()?;
    Some((displays, devices))
}

/// Acción pedida desde el panel rápido.
#[derive(Default, PartialEq, Eq, Clone, Copy)]
enum PopupAction {
    #[default]
    None,
    OpenMain,
    Close,
}

/// Contenido del panel rápido de la bandeja: dispositivos conectados con
/// batería y brillo por pantalla con botones − / +.
fn popup_ui(
    ui: &mut egui::Ui,
    displays: &[Display],
    devices: &[BtDevice],
    tx: &Sender<Cmd>,
) -> PopupAction {
    let mut action = PopupAction::None;
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("Farol").color(ACCENT).strong());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let connected = devices.iter().filter(|d| d.connected).count();
            ui.label(
                egui::RichText::new(format!("{connected} conectados"))
                    .small()
                    .weak(),
            );
        });
    });
    ui.add_space(6.0);
    ui.label(egui::RichText::new("BLUETOOTH").small().weak());
    let mut any = false;
    for device in devices.iter().filter(|d| d.connected) {
        any = true;
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(&device.name).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| match device.battery {
                Some(level) => {
                    let color = battery_color(level);
                    ui.label(egui::RichText::new(format!("{level}%")).color(color).monospace());
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(70.0, 10.0), egui::Sense::hover());
                    battery_bar(ui, rect, level, color);
                }
                None => {
                    ui.label(egui::RichText::new("sin dato").small().weak());
                }
            });
        });
    }
    if !any {
        ui.label(egui::RichText::new("ninguno conectado").small().weak());
    }
    // Aparatos conectados sin nivel: Windows sí lo sabe para los de audio.
    let missing = devices
        .iter()
        .filter(|d| d.connected && d.battery.is_none())
        .count();
    if missing > 0 {
        if ui
            .small_button("Leer batería de Windows")
            .on_hover_text(
                "Los auriculares clásicos no exponen su nivel por API: Windows lo muestra en Configuración y Farol lo lee de ahí.",
            )
            .clicked()
        {
            let _ = tx.send(Cmd::ReadWindows);
        }
    }

    ui.add_space(6.0);
    ui.separator();
    ui.label(egui::RichText::new("BRILLO").small().weak());
    for (index, display) in displays.iter().enumerate() {
        let pct = display.brightness.map(|range| range.percent());
        ui.horizontal(|ui| {
            let width = 150.0;
            let name = if display.name.chars().count() > 22 {
                format!("{}…", display.name.chars().take(21).collect::<String>())
            } else {
                display.name.clone()
            };
            ui.add_sized([width, 18.0], egui::Label::new(egui::RichText::new(name).small()));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                match pct {
                    Some(current) => {
                        let up = current.saturating_add(5).min(100);
                        let down = current.saturating_sub(5);
                        if ui.small_button("+").clicked() {
                            let _ = tx.send(Cmd::Brightness(index, up));
                        }
                        ui.label(
                            egui::RichText::new(format!("{current:>3}%"))
                                .monospace()
                                .small(),
                        );
                        if ui.small_button("−").clicked() {
                            let _ = tx.send(Cmd::Brightness(index, down));
                        }
                    }
                    None => {
                        ui.label(egui::RichText::new("—").small().weak());
                    }
                }
            });
        });
    }

    ui.add_space(8.0);
    ui.separator();
    ui.horizontal(|ui| {
        if ui.button("Abrir Farol").clicked() {
            action = PopupAction::OpenMain;
        }
        if ui
            .button("Bluetooth de Windows")
            .on_hover_text(
                "La batería de auriculares clásicos (HFP) no tiene API pública: solo Windows la muestra ahí.",
            )
            .clicked()
        {
            open_bluetooth_settings();
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("✕").on_hover_text("Cerrar").clicked() {
                action = PopupAction::Close;
            }
        });
    });
    action
}

/// Abre la página de Bluetooth de Configuración (para la batería que Windows no
/// expone por API, como la de auriculares clásicos).
fn open_bluetooth_settings() {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("cmd")
        .args(["/C", "start", "", "ms-settings:bluetooth"])
        .creation_flags(0x0800_0000)
        .spawn();
}

fn human_age(seconds: u64) -> String {
    if seconds < 90 {
        format!("{seconds} s")
    } else if seconds < 5400 {
        format!("{} min", seconds / 60)
    } else if seconds < 172_800 {
        format!("{} h", seconds / 3600)
    } else {
        format!("{} días", seconds / 86_400)
    }
}

fn source_label(device: &BtDevice) -> Option<String> {
    let battery = device.battery?;
    let _ = battery;
    match device.source.as_deref() {
        Some("gatt") => Some("leído ahora por GATT".into()),
        Some("windows") => Some("según Windows".into()),
        Some("driver") => Some("driver del aparato".into()),
        Some("cache") => device
            .battery_age_s
            .map(|age| format!("último dato hace {}", human_age(age))),
        _ => None,
    }
}

fn battery_color(level: u8) -> egui::Color32 {
    match level {
        0..=15 => BAD,
        16..=40 => WARN,
        _ => OK,
    }
}

fn battery_bar(ui: &egui::Ui, rect: egui::Rect, level: u8, color: egui::Color32) {
    let painter = ui.painter();
    let rounding = egui::CornerRadius::same(3);
    painter.rect_filled(rect, rounding, ui.style().visuals.extreme_bg_color);
    let mut inner = rect.shrink(1.5);
    inner.set_width(inner.width() * (level.min(100) as f32 / 100.0));
    painter.rect_filled(inner, rounding, color);
    painter.rect_stroke(
        rect,
        rounding,
        egui::Stroke::new(1.0_f32, ui.style().visuals.widgets.noninteractive.bg_stroke.color),
        egui::StrokeKind::Inside,
    );
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if std::env::var_os("FAROL_DEBUG").is_some() {
            eprintln!("[ui] frame");
        }
        if let Some(engine) = self.engine.as_mut() {
            engine.pump();
            if std::env::var_os("FAROL_READ_WINDOWS").is_some() && !self.read_triggered {
                self.read_triggered = true;
                engine.send(Cmd::ReadWindows);
            }
            if engine.latest.at.is_none() {
                if let Some((displays, devices)) = self.latest_cache.take() {
                    engine.latest.displays = displays;
                    engine.latest.devices = devices;
                }
            }
        }
        let (tab1, tab2, refresh) = ctx.input(|i| {
            (
                i.modifiers.ctrl && i.key_pressed(egui::Key::Num1),
                i.modifiers.ctrl && i.key_pressed(egui::Key::Num2),
                i.key_pressed(egui::Key::F5),
            )
        });
        if tab1 {
            self.switch_tab(Tab::Displays);
        }
        if tab2 {
            self.switch_tab(Tab::Devices);
        }
        if refresh {
            self.engine().send(Cmd::Refresh);
        }

        let mut tray_events = Vec::new();
        if let Some(rx) = &self.tray {
            while let Ok(event) = rx.try_recv() {
                tray_events.push(event);
            }
        }
        for event in tray_events {
            match event {
                farol::tray::TrayEvent::Show => {
                    self.hidden = false;
                    self.mode = Mode::Main;
                    self.popup_pos = None;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                        egui::WindowLevel::Normal,
                    ));
                    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(
                        [780.0, 640.0].into(),
                    ));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                farol::tray::TrayEvent::Preset(pct) => {
                    for index in 0..self.engine().latest.displays.len() {
                        self.engine().send(Cmd::Brightness(index, pct));
                    }
                }
                farol::tray::TrayEvent::Restore => self.engine().send(Cmd::Restore),
                farol::tray::TrayEvent::PopupOpen(x, y) => {
                    // Con la ventana grande a la vista el hover no debe encogerla.
                    if !self.hidden && self.mode == Mode::Main {
                        continue;
                    }
                    self.popup_close_at = Some(Instant::now() + Duration::from_millis(2500));
                    let items = self.engine().latest.displays.len()
                        + self
                            .engine()
                            .latest
                            .devices
                            .iter()
                            .filter(|d| d.connected)
                            .count();
                    // Arranca con un alto estimado; después se ajusta al
                    // contenido real medido en el frame.
                    self.popup_size = [POPUP_WIDTH, (120.0 + 22.0 * items as f32).clamp(150.0, 560.0)];
                    // Las coordenadas de Win32 vienen en píxeles físicos; egui
                    // trabaja en puntos lógicos.
                    let scale = ctx.pixels_per_point().max(0.5);
                    self.popup_anchor = Some([x as f32 / scale, y as f32 / scale]);
                    self.place_popup(ctx);
                    self.enter_popup(ctx);
                }
                farol::tray::TrayEvent::PopupClose => {
                    self.popup_close_at = Some(Instant::now() + Duration::from_millis(1500));
                }
                farol::tray::TrayEvent::Quit => {
                    self.quitting = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
        if !self.quitting && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if self.mode == Mode::Popup {
                self.leave_popup(ctx);
            } else if self.tray.is_some() {
                // Cerrar la ventana la manda a la bandeja; "Salir" cierra de verdad.
                self.leave_popup(ctx);
            }
        }

        // Panel rápido: es la MISMA ventana achicada y sin bordes. Un viewport
        // hijo de egui no repinta cuando la ventana principal está oculta en la
        // bandeja, así que el panel nunca aparecía.
        if self.mode == Mode::Popup {
            if let Some(pos) = self.popup_pos {
                ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                    egui::WindowLevel::AlwaysOnTop,
                ));
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(self.popup_size.into()));
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(pos.into()));
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            }
            let displays = self.engine().latest.displays.clone();
            let devices = self.engine().latest.devices.clone();
            let tx = self.engine().tx.clone();
            let hovered = ctx.input(|i| i.pointer.has_pointer()) || farol::tray::hovering();
            if hovered {
                self.popup_close_at = None;
            }
            let mut action = PopupAction::None;
            let mut content_height = 0.0_f32;
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::new()
                        .fill(egui::Color32::from_rgb(24, 24, 28))
                        .stroke(egui::Stroke::new(
                            1.0_f32,
                            egui::Color32::from_rgb(58, 54, 48),
                        ))
                        .inner_margin(egui::Margin::symmetric(12, 10)),
                )
                .show(ctx, |ui| {
                    action = popup_ui(ui, &displays, &devices, &tx);
                    content_height = ui.min_rect().height() + 20.0;
                });
            // Ajustar la ventana al contenido medido: así no queda cortado ni
            // con un montón de aire abajo.
            if (content_height - self.popup_size[1]).abs() > 2.0 && content_height > 40.0 {
                self.popup_size = [POPUP_WIDTH, content_height];
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(
                    self.popup_size.into(),
                ));
                self.place_popup(ctx);
                if let Some(pos) = self.popup_pos {
                    ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(pos.into()));
                }
            }
            if action == PopupAction::OpenMain {
                self.mode = Mode::Main;
                self.popup_pos = None;
                self.popup_close_at = None;
                self.hidden = false;
                ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(true));
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(
                    [780.0, 640.0].into(),
                ));
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(
                    [420.0, 220.0].into(),
                ));
                ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                    egui::WindowLevel::Normal,
                ));
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                farol::tray::show_main(true);
            } else if action == PopupAction::Close {
                self.leave_popup(ctx);
            } else if let Some(deadline) = self.popup_close_at {
                if Instant::now() > deadline {
                    self.leave_popup(ctx);
                }
            }
            ctx.request_repaint_after(Duration::from_millis(120));
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(250));

        egui::TopBottomPanel::top("header").show(ctx, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.heading(egui::RichText::new("Farol").color(ACCENT).size(22.0));
                ui.label(egui::RichText::new(format!("v{}", farol::VERSION)).small().weak());
                ui.add_space(12.0);
                if ui
                    .selectable_label(self.tab == Tab::Displays, "Pantallas")
                    .clicked()
                {
                    self.switch_tab(Tab::Displays);
                }
                if ui
                    .selectable_label(self.tab == Tab::Devices, "Bluetooth")
                    .clicked()
                {
                    self.switch_tab(Tab::Devices);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Actualizar").clicked() {
                        self.engine().send(Cmd::Refresh);
                    }
                    if ui.button("Restaurar perfil").clicked() {
                        self.engine().send(Cmd::Restore);
                    }
                    if ui.button("Guardar perfil").clicked() {
                        self.engine().send(Cmd::Save);
                    }
                });
            });
            ui.add_space(6.0);
        });

        egui::TopBottomPanel::bottom("footer").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let note = self.engine().latest.note.clone();
                if note.is_empty() {
                    let when = self
                        .engine()
                        .latest
                        .at
                        .map(|t| format!("hace {:.0}s", t.elapsed().as_secs_f32()))
                        .unwrap_or_else(|| "cargando…".to_string());
                    ui.label(egui::RichText::new(format!("actualizado {when}")).small().weak());
                } else {
                    ui.label(egui::RichText::new(note).small().color(WARN));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let devices = self
                        .engine()
                        .latest
                        .devices
                        .iter()
                        .filter(|d| d.connected)
                        .count();
                    ui.label(
                        egui::RichText::new(format!(
                            "{} pantallas · {devices} equipos BT",
                            self.engine().latest.displays.len()
                        ))
                        .small()
                        .weak(),
                    );
                });
            });
            ui.add_space(4.0);
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| match self.tab {
                    Tab::Displays => self.displays_tab(ui),
                    Tab::Devices => self.devices_tab(ui),
                });
        });
    }
}

fn single_instance() -> bool {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    unsafe {
        let name: Vec<u16> = "Farol_UI_SingleInstance\0".encode_utf16().collect();
        let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        if handle.is_null() {
            return true;
        }
        GetLastError() != ERROR_ALREADY_EXISTS
    }
}

fn main() -> eframe::Result<()> {
    farol::dpi_aware();
    if !single_instance() {
        return Ok(());
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([780.0, 640.0])
            .with_min_inner_size([620.0, 460.0])
            .with_title("Farol"),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(
        "Farol",
        options,
        Box::new(|cc| {
            let mut style = (*cc.egui_ctx.style()).clone();
            style.visuals = egui::Visuals::dark();
            style.visuals.panel_fill = egui::Color32::from_rgb(24, 24, 27);
            style.visuals.window_fill = egui::Color32::from_rgb(28, 28, 32);
            style.spacing.item_spacing = egui::vec2(8.0, 6.0);
            cc.egui_ctx.set_style(style);
            Ok(Box::new(App::new()))
        }),
    )
}
