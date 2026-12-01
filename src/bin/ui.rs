//! Ventana nativa de Farol (egui/eframe): pantallas y dispositivos Bluetooth.
//!
//! El motor corre en un hilo aparte (`Engine`) para que las lecturas DDC/CI y
//! GATT —que tardan decenas o cientos de milisegundos— no congelen la UI.

// Consola visible en builds de debug (para ver panics); en release, sin ventana.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use farol::bt::BtDevice;
use farol::bt_gatt::BatteryCache;
use farol::config::{Config, DevicePrefs, bluetooth_device_key, usb_device_key};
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
    DevicePrefs(String, DevicePrefs),
    AlertSettings(bool, u8),
}

#[derive(Default)]
struct Snapshot {
    displays: Vec<Display>,
    devices: Vec<BtDevice>,
    usb: Vec<farol::usb::UsbDevice>,
    preferences: BTreeMap<String, DevicePrefs>,
    alert_enabled: bool,
    alert_threshold: u8,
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
        let self_tx = tx.clone();
        std::thread::Builder::new()
            .name("farol-engine".into())
            .spawn(move || worker(cmd_rx, snap_tx, self_tx, config))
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

fn worker(rx: Receiver<Cmd>, tx: Sender<Snapshot>, self_tx: Sender<Cmd>, mut config: Config) {
    farol::dpi_aware();
    let mut displays = Displays::scan();
    let mut cache = BatteryCache::default();
    let mut note = String::new();
    let poll = Duration::from_millis(config.poll_ms.max(30_000));
    let mut devices = farol::devices_with_battery(&mut cache, &mut config, true);
    let mut usb = farol::usb::devices();
    if farol::battery_alerts::check(&devices, &mut config, farol::tray::notify) { let _ = config.save(); }
    // Niveles leídos de la UI de Windows, por nombre. Se reaplican en cada
    // refresco porque el sondeo normal no puede leerlos.
    // Nivel + momento de la lectura: un valor de Configuración más nuevo que la
    // caché en disco debe ganarle (antes la caché bloqueaba la lectura real).
    let uia_levels: Arc<Mutex<HashMap<String, (u8, Instant)>>> = Arc::new(Mutex::new(HashMap::new()));
    let uia_for_emit = uia_levels.clone();
    let mut last_uia_read: Option<Instant> = None;

    let emit = move |displays: &Displays, devices: &[BtDevice], usb: &[farol::usb::UsbDevice], note: &str, config: &Config| {
        let mut devices = devices.to_vec();
        apply_uia(&uia_for_emit, &mut devices);
        Snapshot {
            displays: displays.items.clone(),
            devices,
            usb: usb.to_vec(),
            preferences: config.device_preferences.clone(),
            alert_enabled: config.low_battery_enabled,
            alert_threshold: config.low_battery_warn,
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
    let _ = tx.send(emit(&displays, &devices, &usb, &note, &config));
    // Al arrancar, no confiar en un nivel guardado de hace días.
    if needs_uia(&devices) {
        last_uia_read = Some(Instant::now());
        let _ = self_tx.send(Cmd::ReadWindows);
    }

    loop {
        match rx.recv_timeout(poll) {
            Ok(Cmd::Refresh) => {
                // Solo la acción explícita renueva las consultas Bluetooth.
                farol::bt_diag::invalidate_aep_cache();
                farol::bt_status::invalidate_cache();
                displays = Displays::scan();
                devices = farol::devices_with_battery(&mut cache, &mut config, true);
                apply_uia(&uia_levels, &mut devices);
                usb = farol::usb::devices();
                if farol::battery_alerts::check(&devices, &mut config, farol::tray::notify) { let _ = config.save(); }
                let _ = tx.send(emit(&displays, &devices, &usb, &note, &config));
                // Refresco manual: si hay auriculares sin fuente en vivo, leer Windows ya.
                if needs_uia(&devices) && last_uia_read.map_or(true, |t| t.elapsed() >= Duration::from_secs(60)) {
                    let _ = self_tx.send(Cmd::ReadWindows);
                }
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
                let _ = tx.send(emit(&displays, &devices, &usb, &note, &config));
            }
            Ok(Cmd::Restore) => {
                let lines = displays.restore_saved(&config);
                note = if lines.is_empty() {
                    "no había perfil guardado".to_string()
                } else {
                    format!("restaurado: {}", lines.join(" · "))
                };
                let _ = tx.send(emit(&displays, &devices, &usb, &note, &config));
            }
            Ok(Cmd::ReadWindows) => {
                note = "leyendo la batería de Windows…".to_string();
                let _ = tx.send(emit(&displays, &devices, &usb, &note, &config));
                if !farol::uia_battery::settings_open() {
                    farol::uia_battery::open_settings();
                }
                let readings = farol::uia_battery::read_with_retry();
                let mut updated = 0;
                last_uia_read = Some(Instant::now());
                for device in devices.iter_mut() {
                    if has_live_battery(device) {
                        continue;
                    }
                    if let Some(level) = farol::uia_battery::find_level(&readings, &device.name) {
                        if let Ok(mut levels) = uia_levels.lock() {
                            levels.insert(device.name.clone(), (level, Instant::now()));
                        }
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
                if farol::battery_alerts::check(&devices, &mut config, farol::tray::notify) { let _ = config.save(); }
                note = if updated > 0 {
                    format!("batería leída de Windows para {updated} dispositivo(s)")
                } else if readings.is_empty() {
                    "Windows no expuso la lista de dispositivos".to_string()
                } else {
                    "Windows no muestra batería para estos aparatos".to_string()
                };
                let _ = write_cache(&displays.items, &devices);
                let _ = tx.send(emit(&displays, &devices, &usb, &note, &config));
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
                    Cmd::DevicePrefs(key, prefs) => {
                        config.set_device_prefs(key, prefs);
                        if let Err(e) = config.save() { note = format!("No pude guardar preferencias: {e}"); }
                    }
                    Cmd::AlertSettings(enabled, threshold) => {
                        config.low_battery_enabled = enabled;
                        config.low_battery_warn = threshold.clamp(5, 50);
                        if let Err(e) = config.save() { note = format!("No pude guardar preferencias: {e}"); }
                    }
                    Cmd::Tab(name) => {
                        config.last_tab = Some(name);
                        let _ = config.save();
                    }
                }
                let _ = tx.send(emit(&displays, &devices, &usb, &note, &config));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                displays.refresh();
                devices = farol::devices_with_battery(&mut cache, &mut config, true);
                apply_uia(&uia_levels, &mut devices);
                usb = farol::usb::devices();
                if farol::battery_alerts::check(&devices, &mut config, farol::tray::notify) { let _ = config.save(); }
                let _ = tx.send(emit(&displays, &devices, &usb, &note, &config));
                // Lectura automática: al arrancar y luego cada 30 min, solo si
                // hay un aparato conectado cuya batería sería un dato viejo.
                if needs_uia(&devices) && last_uia_read.map_or(true, |t| t.elapsed() >= UIA_INTERVAL) {
                    last_uia_read = Some(Instant::now());
                    let _ = self_tx.send(Cmd::ReadWindows);
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
}

/// Cada cuánto releer Configuración de Windows por su cuenta.
const UIA_INTERVAL: Duration = Duration::from_secs(30 * 60);
/// Una lectura de Configuración deja de valer como actual pasado este tiempo.
const UIA_MAX_AGE_S: u64 = 45 * 60;

/// La batería viene de una fuente en vivo (no de la caché en disco).
fn has_live_battery(device: &BtDevice) -> bool {
    device.battery.is_some()
        && matches!(device.source.as_deref(), Some("driver" | "gatt" | "windows"))
}

/// Hay algún aparato conectado cuya batería solo conocemos por caché o no la sabemos.
fn needs_uia(devices: &[BtDevice]) -> bool {
    devices.iter().any(|d| d.connected && !has_live_battery(d))
}

/// Superpone la última lectura de Configuración sobre la caché vieja.
fn apply_uia(levels: &Mutex<HashMap<String, (u8, Instant)>>, devices: &mut [BtDevice]) {
    let Ok(levels) = levels.lock() else { return };
    for device in devices.iter_mut() {
        if has_live_battery(device) {
            continue;
        }
        if let Some((level, at)) = levels.get(&device.name) {
            let age = at.elapsed().as_secs();
            if age <= UIA_MAX_AGE_S {
                device.battery = Some(*level);
                device.source = Some("windows-uia".to_string());
                device.battery_age_s = Some(age);
            }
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
    show_hidden: bool,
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
        ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize([240.0, 100.0].into()));
        ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
            egui::WindowLevel::AlwaysOnTop,
        ));
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        farol::tray::PANEL_VISIBLE.store(true, Ordering::Relaxed);
        // El panel rápido tampoco lleva botón en la barra de tareas.
        farol::tray::set_taskbar_button(false);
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
        ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize([240.0, 100.0].into()));
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize([240.0, 140.0].into()));
        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition([-32000.0, -32000.0].into()));
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        // En la bandeja: sin botón en la barra de tareas ni en Alt+Tab.
        farol::tray::set_taskbar_button(false);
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

    fn display_value(&self, d: &Display, current: Option<u8>, contrast: bool) -> u8 {
        let key = format!("{}{}", d.id, if contrast { "c" } else { "b" });
        if let Some((value, at)) = self.pending.get(&key) {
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
                            .color(egui::Color32::from_rgb(181, 182, 188)),
                        );
                    });
                });

                match d.brightness {
                    Some(range) => {
                        let current = range.percent();
                        let mut value = self.display_value(d, Some(current), false);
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
                        ui.label(egui::RichText::new("Brillo no disponible").color(egui::Color32::from_rgb(181, 182, 188)));
                    }
                }

                if let Some(range) = d.contrast {
                    let current = range.percent();
                    let mut value = self.display_value(d, Some(current), true);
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
                        if slider.drag_stopped() { self.last_send.remove(&format!("{}c", d.id)); self.set_value(d, value, true); }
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
        let snapshot = &self.engine().latest;
        let mut devices = snapshot.devices.clone();
        let mut usb = snapshot.usb.clone();
        let prefs = snapshot.preferences.clone();
        let mut enabled = snapshot.alert_enabled;
        let mut threshold = snapshot.alert_threshold.clamp(5, 50);
        devices.sort_by_key(|d| (!prefs.get(&bluetooth_device_key(&d.mac)).copied().unwrap_or_default().favorite, !(d.connection_known && d.connected), d.name.to_lowercase()));
        usb.sort_by_key(|d| (!prefs.get(&usb_device_key(&d.id)).copied().unwrap_or_default().favorite, d.name.to_lowercase()));

        ui.horizontal_wrapped(|ui| {
            ui.heading("Tus dispositivos");
            ui.checkbox(&mut self.show_offline, "Mostrar desconectados");
            ui.checkbox(&mut self.show_hidden, "Mostrar ocultos");
        });
        ui.label(egui::RichText::new("Con ⚙ marcás favoritos u ocultás aparatos del panel rápido.").color(egui::Color32::from_rgb(181, 182, 188)));
        ui.add_space(10.0);
        ui.collapsing("Alertas de batería", |ui| {
            let changed = ui.checkbox(&mut enabled, "Avisar cuando la batería esté baja").changed();
            let changed_level = ui.add_enabled(enabled, egui::Slider::new(&mut threshold, 5..=50).suffix(" %").text("Umbral")).changed();
            ui.label(egui::RichText::new("Un aviso por episodio de batería baja, solo con lecturas recientes.").small().color(egui::Color32::from_rgb(181, 182, 188)));
            if changed || changed_level { self.engine().send(Cmd::AlertSettings(enabled, threshold)); }
        });
        ui.add_space(12.0);
        ui.heading("Bluetooth");
        let mut shown = 0;
        for d in &devices {
            let key = bluetooth_device_key(&d.mac);
            let pref = prefs.get(&key).copied().unwrap_or_default();
            if (pref.hidden && !self.show_hidden) || (d.connection_known && !d.connected && !self.show_offline && !(pref.hidden && self.show_hidden)) { continue; }
            shown += 1;
            let online = d.connection_known && d.connected;
            let low = online && enabled && d.battery.is_some_and(|l| l <= threshold);
            card_frame(ui, online, low).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    kind_badge(ui, d.kind.label(), online);
                    ui.add_space(6.0);
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new(&d.name).size(16.0).strong().color(if online { egui::Color32::WHITE } else { MUTED }));
                            if pref.favorite { ui.label(egui::RichText::new("★").color(ACCENT)); }
                            if pref.hidden { ui.label(egui::RichText::new("oculto").small().color(MUTED)); }
                        });
                        let status = if !d.connection_known { "conexión sin confirmar" } else if d.connected { "conectado" } else { "desconectado" };
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            status_dot(ui, if online { OK } else { MUTED });
                            ui.label(egui::RichText::new(format!("{} · {}", d.kind.label(), status)).small().color(MUTED));
                        });
                        if let Some((hint, live)) = freshness(d) {
                            let color = if live { OK } else { WARN };
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                pulse_dot(ui, color, live);
                                ui.label(egui::RichText::new(hint).small().color(color.gamma_multiply(0.9)));
                            });
                        }
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.menu_button(egui::RichText::new("⚙").size(15.0).color(MUTED), |ui| {
                            if ui.button(if pref.favorite { "Quitar de favoritos" } else { "Marcar como favorito" }).clicked() {
                                self.engine().send(Cmd::DevicePrefs(key.clone(), DevicePrefs { favorite: !pref.favorite, ..pref }));
                                ui.close_menu();
                            }
                            if ui.button(if pref.hidden { "Mostrar en el panel" } else { "Ocultar del panel" }).clicked() {
                                self.engine().send(Cmd::DevicePrefs(key.clone(), DevicePrefs { hidden: !pref.hidden, ..pref }));
                                ui.close_menu();
                            }
                        });
                        ui.add_space(8.0);
                        battery_block(ui, d.battery, online);
                    });
                });
            });
            ui.add_space(8.0);
        }
        if shown == 0 { ui.label(egui::RichText::new("No hay dispositivos Bluetooth visibles y conectados.").color(egui::Color32::from_rgb(181, 182, 188))); }
        // Sin periféricos USB visibles, la sección solo agrega ruido.
        if !usb.iter().any(|d| self.show_hidden || !prefs.get(&usb_device_key(&d.id)).copied().unwrap_or_default().hidden) { return; }
        ui.add_space(12.0);
        ui.heading("USB");
        ui.label(egui::RichText::new("Periféricos extraíbles detectados por Windows; algunos pueden no aparecer.").small().color(egui::Color32::from_rgb(181, 182, 188)));
        let mut shown_usb = 0;
        for d in &usb {
            let key = usb_device_key(&d.id);
            let pref = prefs.get(&key).copied().unwrap_or_default();
            if pref.hidden && !self.show_hidden { continue; }
            shown_usb += 1;
            egui::Frame::group(ui.style()).inner_margin(egui::Margin::symmetric(14, 8)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui.button(if pref.favorite { "★" } else { "☆" }).on_hover_text("Marcar o quitar favorito").clicked() {
                        self.engine().send(Cmd::DevicePrefs(key.clone(), DevicePrefs { favorite: !pref.favorite, ..pref }));
                    }
                    ui.label(egui::RichText::new(&d.name).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button(if pref.hidden { "Mostrar" } else { "Ocultar" }).clicked() {
                            self.engine().send(Cmd::DevicePrefs(key.clone(), DevicePrefs { hidden: !pref.hidden, ..pref }));
                        }
                        ui.label(egui::RichText::new("Conectado").small().color(egui::Color32::from_rgb(181, 182, 188)));
                    });
                });
            });
            ui.add_space(6.0);
        }
        if shown_usb == 0 { ui.label(egui::RichText::new("No hay periféricos USB visibles.").color(egui::Color32::from_rgb(181, 182, 188))); }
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
    usb: &[farol::usb::UsbDevice],
    preferences: &BTreeMap<String, DevicePrefs>,
    tx: &Sender<Cmd>,
) -> PopupAction {
    let mut action = PopupAction::None;
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("Farol").color(ACCENT).size(21.0).strong());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("✕").on_hover_text("Cerrar panel").clicked() { action = PopupAction::Close; }
        });
    });
    ui.label(egui::RichText::new("Tu equipo, de un vistazo").small().color(egui::Color32::from_rgb(181, 182, 188)));
    ui.add_space(8.0);
    ui.label(egui::RichText::new("DISPOSITIVOS CONECTADOS").color(ACCENT).small().strong());
    let mut visible_bt: Vec<_> = devices.iter().filter(|d| d.connection_known && d.connected && !preferences.get(&bluetooth_device_key(&d.mac)).copied().unwrap_or_default().hidden).collect();
    visible_bt.sort_by_key(|d| (!preferences.get(&bluetooth_device_key(&d.mac)).copied().unwrap_or_default().favorite, d.name.to_lowercase()));
    let mut visible_usb: Vec<_> = usb.iter().filter(|d| !preferences.get(&usb_device_key(&d.id)).copied().unwrap_or_default().hidden).collect();
    visible_usb.sort_by_key(|d| (!preferences.get(&usb_device_key(&d.id)).copied().unwrap_or_default().favorite, d.name.to_lowercase()));
    if visible_bt.is_empty() && visible_usb.is_empty() { ui.label(egui::RichText::new("No hay dispositivos visibles").color(egui::Color32::from_rgb(181, 182, 188))); }
    for d in visible_bt.iter().take(4) {
        ui.horizontal(|ui| {
            let favorite = preferences.get(&bluetooth_device_key(&d.mac)).copied().unwrap_or_default().favorite;
            ui.label(egui::RichText::new(kind_glyph(d.kind.label())).color(ACCENT));
            ui.label(egui::RichText::new(format!("{}{}", d.name, if favorite { " ★" } else { "" })).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(level) = d.battery {
                    ui.label(egui::RichText::new(format!("{level}%")).strong().color(battery_color(level)));
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(46.0, 6.0), egui::Sense::hover());
                    battery_bar(ui, rect, level, battery_color(level));
                } else { ui.label(egui::RichText::new("sin batería").small().color(MUTED)); }
            });
        });
        if let Some((label, live)) = freshness(d) {
            if !live { ui.label(egui::RichText::new(label).small().color(WARN.gamma_multiply(0.85))); }
        }
    }
    for d in visible_usb.iter().take(3) {
        let favorite = preferences.get(&usb_device_key(&d.id)).copied().unwrap_or_default().favorite;
        ui.label(format!("{}{} · USB", if favorite { "★ " } else { "" }, d.name));
    }
    let extra = visible_bt.len().saturating_sub(4) + visible_usb.len().saturating_sub(3);
    if extra > 0 { ui.label(egui::RichText::new(format!("{extra} más en Farol")).small().color(egui::Color32::from_rgb(181, 182, 188))); }
    ui.add_space(8.0); ui.separator();
    ui.label(egui::RichText::new("PANTALLAS · BRILLO").color(ACCENT).small().strong());
    for (index, display) in displays.iter().enumerate() {
        ui.horizontal(|ui| {
            let name = if display.name.chars().count() > 22 { format!("{}…", display.name.chars().take(21).collect::<String>()) } else { display.name.clone() };
            ui.add_sized([150.0, 22.0], egui::Label::new(name));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| match display.brightness {
                Some(range) => {
                    let current = range.percent();
                    if ui.button("+").on_hover_text("Subir brillo 5 %").clicked() { let _ = tx.send(Cmd::Brightness(index, current.saturating_add(5).min(100))); }
                    ui.label(egui::RichText::new(format!("{current}%")).monospace());
                    if ui.button("−").on_hover_text("Bajar brillo 5 %").clicked() { let _ = tx.send(Cmd::Brightness(index, current.saturating_sub(5))); }
                }
                None => { ui.label(egui::RichText::new("No disponible").small().color(egui::Color32::from_rgb(181, 182, 188))); }
            });
        });
    }
    ui.add_space(8.0); ui.separator();
    ui.horizontal(|ui| {
        if ui.button("Abrir Farol").clicked() { action = PopupAction::OpenMain; }
        if ui.button("Actualizar").clicked() { let _ = tx.send(Cmd::Refresh); }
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
        Some("gatt") => Some(match device.battery_age_s { Some(age) if age > 0 => format!("Lectura GATT de hace {}", human_age(age)), _ => "Leído ahora por GATT".into() }),
        Some("windows") => Some("según Windows".into()),
        Some("driver") => Some("según el dispositivo".into()),
        Some("windows-uia") => Some(match device.battery_age_s {
            Some(age) if age >= 90 => format!("Configuración de Windows, hace {}", human_age(age)),
            _ => "leído ahora de Configuración de Windows".into(),
        }),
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

const MUTED: egui::Color32 = egui::Color32::from_rgb(150, 152, 160);

/// Ícono por tipo de aparato (las fuentes por defecto de egui traen estos glifos).
fn kind_glyph(kind_label: &str) -> &'static str {
    let k = kind_label.to_lowercase();
    if k.contains("audio") { "🎧" }
    else if k.contains("teclado") || k.contains("mouse") { "🖱" }
    else if k.contains("control") { "🎮" }
    else if k.contains("tel") { "📱" }
    else { "🔵" }
}

fn kind_badge(ui: &mut egui::Ui, kind_label: &str, online: bool) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(40.0, 40.0), egui::Sense::hover());
    let fill = if online { ACCENT.gamma_multiply(0.18) } else { egui::Color32::from_gray(40) };
    ui.painter().rect_filled(rect, egui::CornerRadius::same(10), fill);
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        kind_glyph(kind_label),
        egui::FontId::proportional(20.0),
        if online { ACCENT } else { MUTED },
    );
}

/// Punto de estado; si es "en vivo" late suave para que se note que respira.
fn pulse_dot(ui: &mut egui::Ui, color: egui::Color32, live: bool) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
    if live {
        let t = ui.input(|i| i.time) as f32;
        // Halo fijo: animarlo obligaría a repintar sin parar (CPU en reposo).
        let _ = t;
        let halo = 5.5;
        ui.painter().circle_filled(rect.center(), halo, color.gamma_multiply(0.25));

    }
    ui.painter().circle_filled(rect.center(), 3.0, color);
}

fn status_dot(ui: &mut egui::Ui, color: egui::Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 3.5, color);
}

/// Tarjeta: más clara si está conectado; borde ámbar si la batería está baja.
fn card_frame(ui: &egui::Ui, online: bool, low: bool) -> egui::Frame {
    let stroke = if low { egui::Stroke::new(1.5, WARN) } else { ui.style().visuals.widgets.noninteractive.bg_stroke };
    egui::Frame::new()
        .fill(if online { egui::Color32::from_rgb(34, 35, 40) } else { egui::Color32::from_rgb(27, 28, 32) })
        .stroke(stroke)
        .corner_radius(egui::CornerRadius::same(12))
        .inner_margin(egui::Margin::symmetric(14, 12))
}

/// Qué tan confiable es el número: en vivo, o un dato con antigüedad.
fn freshness(device: &BtDevice) -> Option<(String, bool)> {
    device.battery?;
    let age = device.battery_age_s.unwrap_or(0);
    match device.source.as_deref() {
        Some("driver" | "windows") => Some(("en vivo".into(), true)),
        Some("gatt" | "windows-uia") if age < 120 => Some(("en vivo".into(), true)),
        Some("gatt" | "windows-uia") => Some((format!("leído hace {}", human_age(age)), age < 45 * 60)),
        Some("cache") => Some((format!("último dato hace {} · puede no estar al día", human_age(age)), false)),
        _ => None,
    }
}

/// Porcentaje grande + barra, alineado a la derecha de la tarjeta.
fn battery_block(ui: &mut egui::Ui, battery: Option<u8>, online: bool) {
    ui.allocate_ui_with_layout(egui::vec2(96.0, 44.0), egui::Layout::top_down(egui::Align::Max), |ui| {
        match battery {
            Some(level) => {
                let color = if online { battery_color(level) } else { MUTED };
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    ui.label(egui::RichText::new(format!("{level}%")).size(22.0).strong().color(color));
                });
                let (rect, _) = ui.allocate_exact_size(egui::vec2(96.0, 8.0), egui::Sense::hover());
                battery_bar(ui, rect, level, color);
            }
            None => {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    ui.label(egui::RichText::new("—").size(22.0).color(MUTED));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    ui.label(egui::RichText::new("sin dato").small().color(MUTED));
                });
            }
        }
    });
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
                    self.popup_close_at = None;
                    farol::tray::PANEL_VISIBLE.store(false, Ordering::Relaxed);
                    // Al salir de la bandeja la ventana estaba fuera de pantalla.
                    ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition([100.0, 100.0].into()));
                    ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize([620.0, 460.0].into()));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                        egui::WindowLevel::Normal,
                    ));
                    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(
                        [780.0, 640.0].into(),
                    ));
                    farol::tray::set_taskbar_button(true);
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
                            .filter(|d| d.connection_known && d.connected)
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

        // winit reaplica los estilos de la ventana al cambiar bordes/visibilidad
        // y puede devolverle el botón de la barra de tareas: se reafirma en cada
        // frame (no hace nada si ya está bien). Ventana grande = con botón;
        // bandeja o panel rápido = sin botón.
        if self.tray.is_some() {
            farol::tray::set_taskbar_button(self.mode == Mode::Main && !self.hidden);
        }

        // Panel rápido: es la MISMA ventana achicada y sin bordes. Un viewport
        // hijo de egui no repinta cuando la ventana principal está oculta en la
        // bandeja, así que el panel nunca aparecía.
        if self.mode == Mode::Popup {
            if self.hidden {
                ctx.request_repaint_after(Duration::from_millis(500));
                return;
            }
            if let Some(pos) = self.popup_pos {
                ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize([240.0, 100.0].into()));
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
            let usb = self.engine().latest.usb.clone();
            let preferences = self.engine().latest.preferences.clone();
            let tx = self.engine().tx.clone();
            let hovered = ctx.input(|i| i.pointer.has_pointer()) || farol::tray::hovering();
            if hovered {
                self.popup_close_at = Some(Instant::now() + Duration::from_millis(1500));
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
                    action = popup_ui(ui, &displays, &devices, &usb, &preferences, &tx);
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
                farol::tray::PANEL_VISIBLE.store(false, Ordering::Relaxed);
                ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize([620.0, 460.0].into()));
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
                farol::tray::set_taskbar_button(true);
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
                ui.label(egui::RichText::new(format!("v{}", farol::VERSION)).small().color(egui::Color32::from_rgb(181, 182, 188)));
                ui.add_space(12.0);
                if ui
                    .selectable_label(self.tab == Tab::Displays, "Pantallas")
                    .clicked()
                {
                    self.switch_tab(Tab::Displays);
                }
                if ui
                    .selectable_label(self.tab == Tab::Devices, "Dispositivos")
                    .clicked()
                {
                    self.switch_tab(Tab::Devices);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Actualizar").clicked() {
                        self.engine().send(Cmd::Refresh);
                    }
                    // Los perfiles son de brillo/contraste: solo tienen sentido en Pantallas.
                    if self.tab == Tab::Displays {
                        if ui.button("Restaurar perfil").clicked() {
                            self.engine().send(Cmd::Restore);
                        }
                        if ui.button("Guardar perfil").clicked() {
                            self.engine().send(Cmd::Save);
                        }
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
                    ui.label(egui::RichText::new(format!("actualizado {when}")).small().color(egui::Color32::from_rgb(181, 182, 188)));
                } else {
                    ui.label(egui::RichText::new(note).small().color(WARN));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let devices = self
                        .engine()
                        .latest
                        .devices
                        .iter()
                        .filter(|d| d.connection_known && d.connected)
                        .count();
                    ui.label(
                        egui::RichText::new(format!(
                            "{} pantallas · {devices} equipos BT",
                            self.engine().latest.displays.len()
                        ))
                        .small()
                        .color(egui::Color32::from_rgb(181, 182, 188)),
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
            style.visuals.override_text_color = Some(egui::Color32::from_rgb(232, 231, 226));

            style.text_styles.insert(egui::TextStyle::Small, egui::FontId::proportional(12.0));
            style.spacing.item_spacing = egui::vec2(8.0, 6.0);
            cc.egui_ctx.set_style(style);
            Ok(Box::new(App::new()))
        }),
    )
}
