# Farol — notas para el próximo agente

Farol es una app propia de José, en desarrollo activo. **No es Domador** y no se debe matar, desinstalar ni sacar de `%LOCALAPPDATA%\Farol` como parte de una limpieza de rendimiento.

## Contexto de la última sesión

- `C:\Users\jjmil\AppData\Local\Farol\farol-ui.exe` fue visto con un hilo `Running` durante más de 6 minutos y ~100% de un núcleo; la PC quedó al 95% de CPU y se sentía lenta.
- Para recuperar la máquina, Domador/el agente de performance cerró `farol-ui` y movió el acceso `Farol (bandeja).lnk` fuera del Startup. No se borró nada de Farol.
- Después, Farol fue relanzado y quedó en ~1–3% de CPU; el bug parece intermitente. No asumir que está resuelto sin medirlo.

## Lo que hay que hacer en Farol

1. Reproducir el pico de CPU con Farol abierto y medir el hilo que gira (`Get-Process farol-ui`, `Threads | Sort TotalProcessorTime`).
2. Revisar el bucle de polling de dispositivos/DDC/GATT: el config tiene `poll_ms: 4000`; una lectura que bloquea o reintenta puede dejar un hilo al 100%.
3. **Evidencia concreta de la sesión:** el Event Log `System` registró `Microsoft-Windows-DeviceAssociationService` ID 3503, “Device Association Service detected an endpoint discovery failure”, y las propiedades del evento apuntan a `C:\Users\jjmil\AppData\Local\Farol\farol-ui.exe` (PID 4840). Aparecieron ~20 eventos en dos días y varios entre 18:50 y 18:52. Esto puede coincidir con tirones de mouse/teclado/audio Bluetooth. Revisar qué endpoint está intentando descubrir Farol y no martillar DAS/GATT para dispositivos que no lo necesitan.
4. Verificar que no se dispare una tormenta de `DeviceAssociationService` (Event ID 3503) por Bluetooth/dispositivos; no es sólo ruido de log: el emisor es Farol.
5. Medir CPU en idle y con la ventana oculta; objetivo: <1–2% de un núcleo, sin picos sostenidos.
6. Recién después de eso, volver a habilitar el arranque. El backup del acceso está en `Documents\Domador-backup\startup-2026-11-13`.
7. No tocar Domador ni su config; son apps separadas. Si hay que coordinarlas, Domador debe respetar el proceso Farol y no tratarlo como competidor.

## Criterio de “top performance”

- Farol abierto no debe subir el CPU idle de la máquina más de ~2–3%.
- La UI debe responder sin tirones; el polling no debe bloquear el hilo de UI.
- Los dispositivos Bluetooth/DDC deben actualizarse sin errores repetidos de asociación; el Event ID 3503 debe desaparecer o bajar drásticamente.
- Medir antes/después con la misma cantidad de dispositivos conectados.
