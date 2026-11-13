//! CLI de Farol: pantallas y dispositivos Bluetooth desde la terminal.

use farol::bt;
use farol::config::Config;
use farol::monitor::Displays;

fn usage() {
    println!(
        "Farol {v} — brillo de pantallas y dispositivos Bluetooth

Uso:
  farol list                  pantallas, brillo, contraste y entradas
  farol devices               dispositivos Bluetooth emparejados y batería
  farol status [--json]       todo en un solo volcado (JSON opcional)
  farol brightness <n|nombre|all> <0-100>
  farol contrast <n|nombre> <0-100>
  farol volume <n|nombre> <0-100>
  farol input <n|nombre> <código hex|etiqueta>
  farol save                  guarda los valores actuales como perfil
  farol restore               reaplica el perfil guardado
",
        v = farol::VERSION
    );
}

fn match_displays(displays: &Displays, target: &str) -> Vec<usize> {
    if target.eq_ignore_ascii_case("all") || target == "*" {
        return (0..displays.len()).collect();
    }
    if let Ok(n) = target.parse::<usize>() {
        let index = n.saturating_sub(1);
        return if index < displays.len() {
            vec![index]
        } else {
            Vec::new()
        };
    }
    let needle = target.to_lowercase();
    displays
        .items
        .iter()
        .enumerate()
        .filter(|(_, d)| {
            d.name.to_lowercase().contains(&needle)
                || d.model.to_lowercase().contains(&needle)
                || d.device.to_lowercase().contains(&needle)
        })
        .map(|(i, _)| i)
        .collect()
}

fn parse_pct(raw: &str) -> Result<u8, String> {
    raw.trim_end_matches('%')
        .parse::<u8>()
        .map(|v| v.min(100))
        .map_err(|_| format!("porcentaje inválido: {raw}"))
}

fn bar(pct: u8, width: usize) -> String {
    let filled = ((pct as usize * width) / 100).min(width);
    format!(
        "{}{}",
        "█".repeat(filled),
        "·".repeat(width - filled)
    )
}

fn cmd_list() {
    let displays = Displays::scan();
    if displays.is_empty() {
        println!("No encontré pantallas.");
        return;
    }
    for (i, d) in displays.items.iter().enumerate() {
        let mark = if d.primary { " *" } else { "" };
        println!("{}) {}{}  [{}]", i + 1, d.name, mark, d.backend.label());
        println!(
            "   {}x{} · {} · {}",
            d.width, d.height, d.device, d.id
        );
        match d.brightness {
            Some(r) => println!(
                "   brillo    {:>3}%  {}",
                r.percent(),
                bar(r.percent(), 24)
            ),
            None => println!("   brillo    —"),
        }
        if let Some(r) = d.contrast {
            println!("   contraste {:>3}%  {}", r.percent(), bar(r.percent(), 24));
        }
        if let Some(r) = d.volume {
            println!("   volumen   {:>3}%", r.percent());
        }
        if !d.inputs.is_empty() {
            let list: Vec<String> = d
                .inputs
                .iter()
                .map(|i| {
                    if Some(i.code) == d.current_input {
                        format!("*{} (0x{:02X})", i.label, i.code)
                    } else {
                        format!("{} (0x{:02X})", i.label, i.code)
                    }
                })
                .collect();
            println!("   entradas  {}", list.join(", "));
        }
        if let Some(err) = &d.error {
            println!("   aviso     {err}");
        }
    }
}

fn cmd_devices() {
    let mut cache = farol::bt_gatt::BatteryCache::default();
    let mut cfg = Config::load();
    let devices = farol::devices_with_battery(&mut cache, &mut cfg, true);
    if devices.is_empty() {
        println!("No hay dispositivos Bluetooth emparejados.");
        return;
    }
    println!("{:<34} {:<18} {:>8}  {}", "DISPOSITIVO", "TIPO", "BATERÍA", "ESTADO");
    for d in &devices {
        let battery = match d.battery {
            Some(level) => format!("{level}%"),
            None => "—".to_string(),
        };
        let state = if d.connected { "conectado" } else { "desconectado" };
        println!(
            "{:<34} {:<18} {:>8}  {}",
            truncate(&d.name, 34),
            d.kind.label(),
            battery,
            state
        );
    }
}

fn truncate(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_string();
    }
    let cut: String = text.chars().take(width.saturating_sub(1)).collect();
    format!("{cut}…")
}

fn main() {
    farol::dpi_aware();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        usage();
        return;
    }
    let cmd = args[0].as_str();
    let rest: Vec<&str> = args[1..].iter().map(|s| s.as_str()).collect();

    match cmd {
        "-h" | "--help" | "help" => usage(),
        "list" | "ls" => cmd_list(),
        "devices" | "bt" => {
            if rest.contains(&"--raw") {
                for (instance, name, container, battery) in bt::raw_dump() {
                    println!(
                        "{:<70} {:<30} {:<10} {:?}",
                        truncate(&instance, 70),
                        truncate(&name, 30),
                        container.unwrap_or_default(),
                        battery
                    );
                }
            } else {
                cmd_devices()
            }
        }
        "gatt" => {
            if let Some(mac) = rest.first() {
                if rest.get(1).copied() == Some("probe") {
                    print!("{}", farol::gatt_dump::probe(mac));
                } else {
                    print!("{}", farol::gatt_dump::dump(mac));
                }
            } else {
                eprintln!("faltó la MAC: farol gatt 24b231f3f8be [probe]");
            }
        }
        "uia" => {
            if rest.first().copied() == Some("open") {
                farol::uia_battery::open_settings();
            }
            if rest.get(1).copied() == Some("debug") || rest.first().copied() == Some("debug") {
                for line in farol::uia_battery::debug_dump() {
                    println!("{line}");
                }
                return;
            }
            let readings = farol::uia_battery::read_devices();
            if readings.is_empty() {
                println!("sin lecturas (¿Configuración cerrada?)");
            }
            for reading in readings {
                println!(
                    "{:32} {}",
                    reading.name,
                    reading
                        .level
                        .map(|level| format!("{level}%"))
                        .unwrap_or_else(|| "—".into())
                );
            }
        }
        "vendor" => {
            if let Some(mac) = rest.first() {
                match rest.get(1).copied() {
                    Some("spp") => print!("{}", farol::bt_vendor::spp_probe(mac)),
                    _ => print!("{}", farol::bt_vendor::poke(mac)),
                }
            } else {
                eprintln!("faltó la MAC: farol vendor <mac> [spp]");
            }
        }
        "hfp" => {
            if let Some(mac) = rest.first() {
                let started = std::time::Instant::now();
                match farol::hfp::probe(mac, std::time::Duration::from_millis(6000)) {
                    Some((level, raw)) => {
                        println!("{mac} → {level}% ({:.1}s)", started.elapsed().as_secs_f32());
                        println!("respuesta:\n{raw}");
                    }
                    None => println!(
                        "{mac} → sin respuesta HFP ({:.1}s)",
                        started.elapsed().as_secs_f32()
                    ),
                }
            } else {
                eprintln!("faltó la MAC: farol hfp 24b231f3f8be");
            }
        }
        "diag" => match rest.first().copied() {
            Some("bt") | None => println!("{}", farol::bt_diag::diagnose()),
            Some("aep") => {
                let filter = rest.get(1).copied().unwrap_or("");
                for line in farol::bt_diag::aep_props(filter) {
                    println!("{line}");
                }
            }
            Some(other) => eprintln!("diag desconocido: {other} (usá: farol diag bt | farol diag aep [nombre])"),
        },
        "status" => {
            if rest.contains(&"--json") {
                println!("{}", serde_json::to_string_pretty(&farol::snapshot()).unwrap());
            } else {
                cmd_list();
                println!();
                cmd_devices();
            }
        }
        "brightness" | "brillo" => {
            if rest.len() < 2 {
                eprintln!("faltan argumentos: brightness <pantalla> <0-100>");
                std::process::exit(2);
            }
            let mut displays = Displays::scan();
            let targets = match_displays(&displays, rest[0]);
            if targets.is_empty() {
                eprintln!("no encontré la pantalla «{}»", rest[0]);
                std::process::exit(2);
            }
            let pct = match parse_pct(rest[1]) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(2);
                }
            };
            for i in targets {
                match displays.set_brightness(i, pct) {
                    Ok(()) => println!("{} → {pct}%", displays.items[i].name),
                    Err(e) => println!("{}: {e}", displays.items[i].name),
                }
            }
        }
        "contrast" | "contraste" => {
            if rest.len() < 2 {
                eprintln!("faltan argumentos: contrast <pantalla> <0-100>");
                std::process::exit(2);
            }
            let mut displays = Displays::scan();
            let pct = parse_pct(rest[1]).unwrap_or_else(|e| {
                eprintln!("{e}");
                std::process::exit(2);
            });
            for i in match_displays(&displays, rest[0]) {
                match displays.set_contrast(i, pct) {
                    Ok(()) => println!("{} → contraste {pct}%", displays.items[i].name),
                    Err(e) => println!("{}: {e}", displays.items[i].name),
                }
            }
        }
        "volume" | "volumen" => {
            if rest.len() < 2 {
                eprintln!("faltan argumentos: volume <pantalla> <0-100>");
                std::process::exit(2);
            }
            let mut displays = Displays::scan();
            let pct = parse_pct(rest[1]).unwrap_or_else(|e| {
                eprintln!("{e}");
                std::process::exit(2);
            });
            for i in match_displays(&displays, rest[0]) {
                match displays.set_volume(i, pct) {
                    Ok(()) => println!("{} → volumen {pct}%", displays.items[i].name),
                    Err(e) => println!("{}: {e}", displays.items[i].name),
                }
            }
        }
        "input" | "entrada" => {
            if rest.len() < 2 {
                eprintln!("faltan argumentos: input <pantalla> <código hex|etiqueta>");
                std::process::exit(2);
            }
            let mut displays = Displays::scan();
            let raw = rest[1].trim();
            let code = if let Some(hex) = raw.strip_prefix("0x") {
                u32::from_str_radix(hex, 16).unwrap_or(0)
            } else if let Some(hex) = raw.strip_prefix('#') {
                u32::from_str_radix(hex, 16).unwrap_or(0)
            } else {
                u32::from_str_radix(raw, 16).unwrap_or(0)
            };
            for i in match_displays(&displays, rest[0]) {
                let option = displays.items[i]
                    .inputs
                    .iter()
                    .find(|o| o.code == code || o.label.eq_ignore_ascii_case(raw))
                    .map(|o| o.code)
                    .or(Some(code));
                match option {
                    Some(code) => match displays.set_input(i, code) {
                        Ok(()) => println!("{} → entrada 0x{code:02X}", displays.items[i].name),
                        Err(e) => println!("{}: {e}", displays.items[i].name),
                    },
                    None => println!("{}: no soporta entradas por DDC/CI", displays.items[i].name),
                }
            }
        }
        "save" | "guardar" => {
            let displays = Displays::scan();
            let mut cfg = Config::load();
            for d in &displays.items {
                let mut prefs = cfg.prefs(&d.id);
                prefs.brightness = d.brightness.map(|r| r.percent());
                prefs.contrast = d.contrast.map(|r| r.percent());
                prefs.input = d.current_input;
                cfg.set_prefs(&d.id, prefs);
            }
            match cfg.save() {
                Ok(()) => println!("perfil guardado en {}", farol::config::config_path().display()),
                Err(e) => eprintln!("no pude guardar: {e}"),
            }
        }
        "restore" | "restaurar" => {
            let mut displays = Displays::scan();
            let cfg = Config::load();
            for line in displays.restore_saved(&cfg) {
                println!("{line}");
            }
        }
        other => {
            eprintln!("comando desconocido: {other}");
            usage();
            std::process::exit(2);
        }
    }
}
