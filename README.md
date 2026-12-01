# Farol

Brillo y contraste de tus pantallas + estado de tus dispositivos Bluetooth, en una sola ventana nativa para Windows. Alternativa open source a **Monitorian** y a las apps de "batería de dispositivos Bluetooth", escrita en Rust con egui/eframe: sin WebView, sin telemetría, sin cuentas.

**Estado:** v0.1.0, funcionando en Windows 11 x64. Lo que hay acá está probado contra hardware real.

**English version:** [README.en.md](README.en.md)

![Pantallas](docs/screenshot-pantallas.png)

![Bluetooth](docs/screenshot-bluetooth.png)

## Qué hace

### Pantallas

- **Brillo** por pantalla, con sliders y presets (0/25/50/75/100 %).
- **Contraste** cuando el monitor lo expone por MCCS.
- **Entrada** (DisplayPort 1/2, HDMI 1/2, USB-C) leída de la cadena de capacidades MCCS del monitor, no de una tabla fija.
- **Panel interno de la notebook** por WMI (`WmiMonitorBrightnessMethods`), porque los paneles internos no hablan DDC/CI.
- **Monitores externos** por DDC/CI sobre `dxva2.dll` (la misma vía que usa Monitorian): brillo, contraste, volumen y entradas.
- Nombre real del monitor leído del **EDID**, resolución física y qué backend se está usando.
- Guarda el brillo por pantalla en `%LOCALAPPDATA%\Farol\config.json` y lo reaplica con "Restaurar perfil".

### Bluetooth

- Lista de dispositivos **emparejados** (conectados y desconectados) leyendo el árbol PnP, agrupados por *container*: un auricular con cinco nodos aparece una sola vez.
- **Estado de conexión real** por `BluetoothDevice`/`BluetoothLEDevice.ConnectionStatus`, no por "el nodo PnP está presente": Windows deja nodos viejos de aparatos apagados y con eso todo parecía conectado. Ahora la lista muestra sólo lo que está conectado ahora, y los emparejados apagados quedan detrás de "Mostrar desconectados".
- **Batería por cuatro fuentes**, en orden de confianza: propiedad del driver del aparato → caché de Windows (association endpoint) → **GATT** en paralelo (`0x180F` / `0x2A19`, 1,2 s de deadline) → último valor conocido guardado en `config.json` (con la antigüedad a la vista).
- La UI dice de dónde salió cada dato: *leído ahora por GATT*, *según Windows*, *último dato hace 2 h*.
- Cuando un dispositivo no publica batería por ninguna vía, dice **"sin dato"**. No inventa porcentajes.
- Distingue audio, teclado/mouse, controles y teléfonos por nombre y clases del aparato.

### Personalización y alertas

- Marcá dispositivos Bluetooth o USB como favoritos con la estrella; aparecen primero. Podés ocultar los que no te interesan y recuperarlos con «Mostrar ocultos».
- En «Alertas de batería» podés activar el aviso y elegir un umbral entre 5 y 50 %. Se envía un aviso por episodio y se vuelve a habilitar luego de una recarga. Los valores guardados o de origen incierto no generan avisos. Windows puede silenciar notificaciones.
- Si Windows no confirma el estado Bluetooth, Farol indica «conexión sin confirmar». La lista USB es una selección de dispositivos extraíbles y puede omitir algunos equipos.
- El sondeo automático es espaciado para reducir consumo; «Actualizar» solicita una consulta nueva.

### Bandeja

- Icono en la bandeja: **hover** abre un **panel rápido** con los equipos Bluetooth conectados y su batería, más una fila por pantalla con botones − / + para subir o bajar el brillo.
- Click izquierdo abre (o trae al frente) la ventana principal.
- Click derecho: panel rápido, presets de brillo para todas las pantallas, restaurar perfil, salir.
- Cerrar la ventana la manda a la bandeja (salir de verdad se hace desde el menú).
- El panel está también en el menú contextual, porque el hover depende de que el icono esté visible en la barra y no dentro del desplegable de iconos ocultos.

## Instalación

```powershell
# desde la carpeta del repo, con los binarios ya compilados
cargo build --release
powershell -ExecutionPolicy Bypass -File install.ps1
```

`install.ps1` copia `farol.exe`, `farol-ui.exe` y el icono a `%LOCALAPPDATA%\Farol`, crea el acceso en el menú Inicio y, si se pide, en el arranque automático.

## CLI

```
farol list                      pantallas con brillo, contraste y entradas
farol devices                   dispositivos Bluetooth y batería
farol status --json             todo en JSON (para scripts o un agente)
farol brightness <n|nombre|all> <0-100>
farol contrast <n|nombre> <0-100>
farol volume <n|nombre> <0-100>
farol input <n|nombre> <0x0F|DisplayPort 1>
farol save / farol restore      perfil de brillo por pantalla
farol diag bt                   qué ve Windows de cada dispositivo (PnP, AEP, GATT)
farol gatt <mac>                servicios y características GATT de un aparato
```

## Arquitectura

| Componente | Rol |
|---|---|
| `src/ddc.rs` | DDC/CI: carga `dxva2.dll` en runtime, enumera monitores físicos, lee/escribe VCP y parsea capacidades MCCS. |
| `src/wmib.rs` | Brillo del panel interno por WMI (COM), con conexión cacheada por hilo. |
| `src/monitor.rs` | Modelo de pantalla: EDID, backend por pantalla, presets y perfil guardado. |
| `src/bt.rs` | Enumeración PnP (SetupAPI), agrupación por container, batería publicada por el driver. |
| `src/bt_gatt.rs` | Batería BLE por GATT con timeout y caché. |
| `src/tray.rs` | Icono y menú de bandeja (Shell_NotifyIcon + bucle de mensajes propio). |
| `src/bin/farol.rs` | CLI. |
| `src/bin/ui.rs` | Ventana egui; el motor corre en un hilo aparte para no bloquear el repintado. |

## Notas técnicas

- Las lecturas DDC/CI cuestan 20–80 ms y las de GATT hasta 2,5 s: por eso todo pasa por un hilo de motor con snapshot, y la UI nunca llama al hardware desde el frame.
- Los handles DDC se piden una vez por proceso: reenumerar en caliente mientras se escribe puede colgar el driver. "Actualizar" reenumera a propósito.
- El brillo se escribe con el rango que informa el monitor (`GetMonitorBrightness`), no asumiendo 0–100.
- Los tests incluyen lecturas reales: `cargo test --lib`.

## Lo que falta

- Detección automática de cambios de pantalla (hot-plug) en vez de "Actualizar".
- Atajos globales para subir/bajar brillo.
- Instalador Inno Setup compilado y firmado (`installer/farol.iss` está listo para compilar).
- **Batería de auriculares Bluetooth clásicos:** Windows la muestra en Configuración, pero la obtiene del canal HFP (manos libres) del stack de audio, que no tiene API pública. En esos aparatos Farol muestra el último dato leído o "sin dato". Los BLE (mouse, teclados, controles) sí se leen en vivo por GATT.
- Icono animado en la bandeja y notificación de batería baja (el umbral ya está en la config).

## Licencia

MIT.
