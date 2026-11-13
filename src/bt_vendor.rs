//! Sonda de los servicios propietarios de auriculares (Jieli y familia).
//!
//! Los auriculares baratos no exponen la Battery Service estándar (0x180F).
//! Publican el nivel por un canal dueño del fabricante: se escribe un comando
//! en una característica y la respuesta llega como notificación por otra.
//! Esto prueba combinaciones y vuelca lo que responde el aparato, sin adivinar
//! ningún porcentaje.

use std::sync::mpsc::{self, Sender};
use std::time::Duration;

use windows::Devices::Bluetooth::BluetoothLEDevice;
use windows::Devices::Bluetooth::GenericAttributeProfile::{
    GattCharacteristic, GattClientCharacteristicConfigurationDescriptorValue, GattValueChangedEventArgs,
};
use windows::Foundation::TypedEventHandler;
use windows::Storage::Streams::{DataReader, DataWriter};

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn address_of(mac: &str) -> Option<u64> {
    let clean: String = mac.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if clean.len() != 12 {
        return None;
    }
    u64::from_str_radix(&clean, 16).ok()
}

/// Servicio SPP propietario de los auriculares Jieli.
const JL_SPP_UUID: u128 = 0x0000FD3D_0000_1000_8000_00805F9B34FB;

/// Habla por el SPP propietario: manda comandos candidatos y vuelca lo que
/// responde el auricular (hex + ASCII).
pub fn spp_probe(mac: &str) -> String {
    use windows::Devices::Bluetooth::Rfcomm::{
        RfcommDeviceService, RfcommServiceId,
    };
    use windows::Networking::Sockets::StreamSocket;
    use windows::Storage::Streams::DataWriter;
    let mut out = String::new();
    let address = match address_of(mac) {
        Some(address) => address,
        None => return format!("MAC inválida: {mac}\n"),
    };
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_MULTITHREADED,
        );
    }
    let service_id = match RfcommServiceId::FromUuid(windows::core::GUID::from_u128(JL_SPP_UUID)) {
        Ok(id) => id,
        Err(_) => return out + "UUID RFCOMM inválido\n",
    };
    let selector = match RfcommDeviceService::GetDeviceSelector(&service_id) {
        Ok(selector) => selector,
        Err(_) => return out + "sin selector RFCOMM\n",
    };
    let entries = match windows::Devices::Enumeration::DeviceInformation::FindAllAsyncAqsFilter(
        &selector,
    )
    .ok()
    .and_then(|op| op.join().ok())
    {
        Some(entries) => entries,
        None => return out + "no se pudo enumerar el servicio SPP\n",
    };
    out.push_str(&format!("entradas SPP: {}\n", entries.Size().unwrap_or(0)));
    let mut connected = None;
    for index in 0..entries.Size().unwrap_or(0) {
        let info = match entries.GetAt(index) {
            Ok(info) => info,
            Err(_) => continue,
        };
        let id = info.Id().map(|id| id.to_string()).unwrap_or_default();
        out.push_str(&format!("  id: {id}\n"));
        // El id viene como "Bluetooth#...-24:b2:31:f3:f8:be#RFCOMM:..." — hay
        // que normalizar a hex para comparar con la MAC pedida.
        let normalized: String = id
            .chars()
            .filter(|c| c.is_ascii_hexdigit())
            .collect::<String>()
            .to_ascii_lowercase();
        let wanted: String = mac
            .chars()
            .filter(|c| c.is_ascii_hexdigit())
            .collect::<String>()
            .to_ascii_lowercase();
        if !normalized.contains(&wanted) {
            out.push_str("  (no coincide con la MAC pedida)\n");
            continue;
        }
        out.push_str(&format!("usando {id}\n"));
        let id_h = windows::core::HSTRING::from(id.as_str());
        if let Some(service) = RfcommDeviceService::FromIdAsync(&id_h)
            .ok()
            .and_then(|op| op.join().ok())
        {
            let (host, service_name) = match (service.ConnectionHostName(), service.ConnectionServiceName()) {
                (Ok(host), Ok(service_name)) => (host, service_name),
                _ => continue,
            };
            let socket = match StreamSocket::new() {
                Ok(socket) => socket,
                Err(_) => continue,
            };
            let connected_ok = socket
                .ConnectAsync(&host, &service_name)
                .ok()
                .and_then(|op| op.join().ok())
                .is_some();
            if connected_ok {
                out.push_str("conectado\n");
                connected = Some(socket);
                break;
            } else {
                out.push_str("conexión rechazada\n");
            }
        }
    }
    let socket = match connected {
        Some(socket) => socket,
        None => return out + "no se pudo abrir el canal SPP\n",
    };
    let output = match socket.OutputStream() {
        Ok(output) => output,
        Err(_) => return out + "sin stream de salida\n",
    };
    let writer = match DataWriter::CreateDataWriter(&output) {
        Ok(writer) => writer,
        Err(_) => return out + "sin writer\n",
    };
    let input = match socket.InputStream() {
        Ok(input) => input,
        Err(_) => return out + "sin stream de entrada\n",
    };
    let reader = match DataReader::CreateDataReader(&input) {
        Ok(reader) => reader,
        Err(_) => return out + "sin reader\n",
    };
    // Lector en un hilo aparte: LoadAsync bloquea hasta que lleguen datos, así
    // que si se llama desde el hilo principal el primer comando se queda
    // esperando para siempre.
    let (rx_bytes, rx) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || loop {
        match reader.LoadAsync(64).ok().and_then(|op| op.join().ok()) {
            Some(size) if size > 0 => {
                let mut bytes = vec![0u8; size as usize];
                if reader.ReadBytes(&mut bytes).is_ok() && rx_bytes.send(bytes).is_err() {
                    break;
                }
            }
            Some(_) => continue,
            None => break,
        }
    });

    let commands: &[&[u8]] = &[
        &[0x01],
        &[0x02],
        &[0x03],
        &[0xFE, 0xDC, 0x01, 0x00, 0x00],
        &[0xFE, 0xDC, 0x02, 0x00, 0x00],
        &[0xFE, 0xDC, 0x03, 0x00, 0x00],
        &[0xAA, 0x55, 0x01],
        &[0xAA, 0x55, 0x02],
        &[0x01, 0x00],
        &[0x02, 0x00],
        b"AT+BIEV\r\n",
        b"AT+CIND?\r\n",
    ];
    for command in commands {
        if writer.WriteBytes(command).is_err() {
            continue;
        }
        if writer.StoreAsync().ok().and_then(|op| op.join().ok()).is_none() {
            continue;
        }
        if writer.FlushAsync().ok().and_then(|op| op.join().ok()).is_none() {
            continue;
        }
        out.push_str(&format!("→ {}\n", hex(command)));
        let deadline = std::time::Instant::now() + Duration::from_millis(900);
        loop {
            let now = std::time::Instant::now();
            if now >= deadline {
                break;
            }
            match rx.recv_timeout(deadline - now) {
                Ok(bytes) => {
                    let ascii: String = bytes
                        .iter()
                        .map(|b| if b.is_ascii_graphic() { *b as char } else { '.' })
                        .collect();
                    out.push_str(&format!("← {} ({ascii})\n", hex(&bytes)));
                }
                Err(_) => break,
            }
        }
    }
    let _ = socket.Close();
    out
}

/// Se suscribe a una característica de notificación y devuelve un receptor con
/// los bytes que lleguen.
fn subscribe(characteristic: &GattCharacteristic) -> Option<mpsc::Receiver<Vec<u8>>> {
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let sender: Sender<Vec<u8>> = tx;
    let handler = TypedEventHandler::<GattCharacteristic, GattValueChangedEventArgs>::new(
        move |_sender, args| {
            if let Some(args) = args.as_ref() {
                if let Ok(buffer) = args.CharacteristicValue() {
                    let length = buffer.Length().unwrap_or(0) as usize;
                    if length > 0 {
                        if let Ok(reader) = DataReader::FromBuffer(&buffer) {
                            let mut bytes = vec![0u8; length];
                            if reader.ReadBytes(&mut bytes).is_ok() {
                                let _ = sender.send(bytes);
                            }
                        }
                    }
                }
            }
            Ok(())
        },
    );
    characteristic.ValueChanged(&handler).ok()?;
    let mode = GattClientCharacteristicConfigurationDescriptorValue::Notify;
    characteristic
        .WriteClientCharacteristicConfigurationDescriptorAsync(mode)
        .ok()?
        .join()
        .ok()?;
    Some(rx)
}

fn write(characteristic: &GattCharacteristic, bytes: &[u8]) -> bool {
    let writer = match DataWriter::new() {
        Ok(writer) => writer,
        Err(_) => return false,
    };
    if writer.WriteBytes(bytes).is_err() {
        return false;
    }
    let buffer = match writer.DetachBuffer() {
        Ok(buffer) => buffer,
        Err(_) => return false,
    };
    characteristic
        .WriteValueWithResultAsync(&buffer)
        .ok()
        .and_then(|op| op.join().ok())
        .is_some()
}

/// Comandos candidatos que usan los auriculares Jieli para pedir el estado.
const COMMANDS: &[&[u8]] = &[
    &[0x01],
    &[0x02],
    &[0x03],
    &[0x01, 0x00],
    &[0x02, 0x00],
    &[0x03, 0x00],
    &[0x00, 0x00],
];

/// Prueba escribir cada comando en los canales de escritura y escucha 600 ms
/// por canal. Devuelve un volcado legible.
pub fn poke(mac: &str) -> String {
    let mut out = String::new();
    let address = match address_of(mac) {
        Some(address) => address,
        None => return format!("MAC inválida: {mac}\n"),
    };
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_MULTITHREADED,
        );
    }
    let device = match BluetoothLEDevice::FromBluetoothAddressAsync(address)
        .ok()
        .and_then(|op| op.join().ok())
    {
        Some(device) => device,
        None => return format!("no se pudo abrir {mac}\n"),
    };
    let services = match device.GetGattServicesAsync().ok().and_then(|op| op.join().ok()) {
        Some(services) => services,
        None => return out + "sin servicios\n",
    };
    let mut receivers: Vec<(String, mpsc::Receiver<Vec<u8>>)> = Vec::new();
    let mut writers: Vec<(String, GattCharacteristic)> = Vec::new();
    for index in 0..services.Services().map(|s| s.Size().unwrap_or(0)).unwrap_or(0) {
        let service = match services.Services().ok().and_then(|l| l.GetAt(index).ok()) {
            Some(service) => service,
            None => continue,
        };
        let chars = match service.GetCharacteristicsAsync().ok().and_then(|op| op.join().ok()) {
            Some(chars) => chars,
            None => continue,
        };
        for i in 0..chars.Characteristics().map(|c| c.Size().unwrap_or(0)).unwrap_or(0) {
            let characteristic = match chars.Characteristics().ok().and_then(|l| l.GetAt(i).ok()) {
                Some(characteristic) => characteristic,
                None => continue,
            };
            let uuid = characteristic
                .Uuid()
                .map(|u| u.to_u128())
                .unwrap_or_default();
            let label = format!("{:04X}", uuid >> 96);
            let props = characteristic.CharacteristicProperties().unwrap_or_default();
            use windows::Devices::Bluetooth::GenericAttributeProfile::GattCharacteristicProperties as P;
            if props.contains(P::Notify) || props.contains(P::Indicate) {
                if let Some(rx) = subscribe(&characteristic) {
                    out.push_str(&format!("suscrito a {label}\n"));
                    receivers.push((label.clone(), rx));
                }
            }
            if props.contains(P::Write) || props.contains(P::WriteWithoutResponse) {
                writers.push((label.clone(), characteristic));
            }
        }
    }
    if receivers.is_empty() || writers.is_empty() {
        return out + "el aparato no expone canales de escritura/notificación\n";
    }
    for command in COMMANDS {
        for (label, characteristic) in &writers {
            if !write(characteristic, command) {
                continue;
            }
            out.push_str(&format!("→ {label} {}\n", hex(command)));
            let deadline = std::time::Instant::now() + Duration::from_millis(600);
            while std::time::Instant::now() < deadline {
                for (rx_label, rx) in &receivers {
                    while let Ok(bytes) = rx.try_recv() {
                        out.push_str(&format!("← {rx_label} {}\n", hex(&bytes)));
                    }
                }
                std::thread::sleep(Duration::from_millis(40));
            }
        }
    }
    out
}
