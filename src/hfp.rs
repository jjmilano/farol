//! Batería de auriculares Bluetooth clásicos por el perfil manos libres.
//!
//! Windows muestra esa batería (flyout de Bluetooth, Configuración) pero no la
//! publica por ninguna API: viaja como indicador `battchg` del HFP. Acá nos
//! conectamos al servicio manos libres del aparato como rol HF y preguntamos
//! `AT+CIND?`, igual que cualquier utilitario de batería de auriculares.

use std::sync::mpsc;
use std::time::Duration;

use windows::core::HSTRING;
use windows::Devices::Bluetooth::Rfcomm::RfcommDeviceService;
use windows::Devices::Bluetooth::{BluetoothDevice, BluetoothError};
use windows::Networking::Sockets::StreamSocket;
use windows::Storage::Streams::DataReader;

/// UUID del servicio manos libres (Hands-Free Audio Gateway) y de la unidad HF.
const HF_AG_UUID: u128 = 0x0000111e_0000_1000_8000_00805f9b34fb;
const HF_UNIT_UUID: u128 = 0x0000111f_0000_1000_8000_00805f9b34fb;

/// Respuestas típicas del AG: `+CIND: 0,1,4` (valores) o
/// `+CIND: ("service",(0-1)),("battchg",(0-5))` (definición).
pub fn parse_cind(response: &str) -> Option<(u8, u8)> {
    let lowered = response.to_ascii_lowercase();

    // Definición de indicadores: buscamos el orden real de "battchg" y su rango.
    if let Some(pos) = lowered.find("battchg") {
        // Cada indicador abre con `("`; el prefijo incluye el `("` de battchg,
        // así que su índice es uno menos.
        let order = lowered[..pos].matches("(\"").count().saturating_sub(1);
        let max = lowered[pos..]
            .find(|c: char| c == ')')
            .map(|_| ())
            .and(Some(pos))
            .and_then(|p| {
                let tail = &lowered[p..];
                let start = tail.find('(')?;
                let inner = &tail[start..];
                // Cortar en el cierre del rango: más allá sigue la línea de valores.
                let end = inner.find(')').unwrap_or(inner.len());
                let range = &inner[..end];
                let nums: Vec<u32> = range
                    .split(|c: char| !c.is_ascii_digit())
                    .filter(|s| !s.is_empty())
                    .filter_map(|s| s.parse().ok())
                    .collect();
                nums.last().copied()
            })?;
        // Valores en la línea +CIND: ... (la de definición trae comillas y paréntesis)
        let values: Vec<u32> = lowered
            .lines()
            .find(|line| {
                let trimmed = line.trim_start();
                trimmed.starts_with("+cind:")
                    && !trimmed.contains('"')
                    && !trimmed.contains('(')
            })
            .map(|line| {
                line.split(|c: char| !c.is_ascii_digit())
                    .filter(|s| !s.is_empty())
                    .filter_map(|s| s.parse().ok())
                    .collect()
            })
            .unwrap_or_default();
        let current = values.get(order).copied()?;
        if max > 0 && current <= max {
            return Some(((current as f32 / max as f32 * 100.0).round() as u8, max as u8));
        }
    }
    None
}

fn read_response(reader: &DataReader) -> Option<String> {
    let mut out = String::new();
    for _ in 0..4 {
        let loaded = reader.LoadAsync(256).ok()?.join().ok()?;
        if loaded == 0 {
            break;
        }
        let mut buffer = vec![0u8; loaded as usize];
        reader.ReadBytes(&mut buffer).ok()?;
        let chunk = String::from_utf8_lossy(&buffer).to_string();
        out.push_str(&chunk);
        if chunk.contains("OK") || chunk.contains("ERROR") {
            break;
        }
    }
    (!out.is_empty()).then_some(out)
}

fn query_service(service: &RfcommDeviceService) -> Option<String> {
    let socket = StreamSocket::new().ok()?;
    socket
        .ConnectAsync(
            &service.ConnectionHostName().ok()?,
            &service.ConnectionServiceName().ok()?,
        )
        .ok()?
        .join()
        .ok()?;
    let output = socket.OutputStream().ok()?;
    let writer =
        windows::Storage::Streams::DataWriter::CreateDataWriter(&output).ok()?;
    writer.WriteString(&HSTRING::from("AT+CIND?\r\n")).ok()?;
    writer.StoreAsync().ok()?.join().ok()?;
    writer.FlushAsync().ok()?.join().ok()?;

    let input = socket.InputStream().ok()?;
    let reader = DataReader::CreateDataReader(&input).ok()?;
    let response = read_response(&reader);
    let _ = socket.Close();
    response
}

fn query_blocking(mac: &str) -> Option<(u8, String)> {
    let clean: String = mac.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if clean.len() != 12 {
        return None;
    }
    let address = u64::from_str_radix(&clean, 16).ok()?;
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_MULTITHREADED,
        );
    }
    let device = BluetoothDevice::FromBluetoothAddressAsync(address).ok()?.join().ok()?;
    let services = device.GetRfcommServicesAsync().ok()?.join().ok()?;
    if services.Error().ok()? != BluetoothError::Success {
        return None;
    }
    let list = services.Services().ok()?;
    for index in 0..list.Size().unwrap_or(0) {
        let service = match list.GetAt(index) {
            Ok(service) => service,
            Err(_) => continue,
        };
        let uuid = match service.ServiceId().and_then(|id| id.Uuid()) {
            Ok(uuid) => uuid,
            Err(_) => continue,
        };
        let value = uuid.to_u128();
        if value != HF_AG_UUID && value != HF_UNIT_UUID {
            continue;
        }
        if let Some(response) = query_service(&service) {
            if let Some((percent, max)) = parse_cind(&response) {
                let _ = max;
                return Some((percent, response));
            }
        }
    }
    None
}

/// Lee la batería por HFP con timeout duro (el socket puede colgarse).
pub fn read_battery(mac: &str, timeout: Duration) -> Option<u8> {
    let (tx, rx) = mpsc::channel();
    let target = mac.to_string();
    std::thread::Builder::new()
        .name("farol-hfp".into())
        .spawn(move || {
            let _ = tx.send(query_blocking(&target));
        })
        .ok()?;
    rx.recv_timeout(timeout).ok().flatten().map(|(level, _)| level)
}

/// Igual que `read_battery` pero devuelve la respuesta cruda (diagnóstico).
pub fn probe(mac: &str, timeout: Duration) -> Option<(u8, String)> {
    let (tx, rx) = mpsc::channel();
    let target = mac.to_string();
    std::thread::Builder::new()
        .name("farol-hfp".into())
        .spawn(move || {
            let _ = tx.send(query_blocking(&target));
        })
        .ok()?;
    rx.recv_timeout(timeout).ok().flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_definition_and_values() {
        let response = "+CIND: (\"service\",(0-1)),(\"call\",(0-1)),(\"battchg\",(0-5))\r\n\
                        +CIND: 0,0,4\r\nOK\r\n";
        assert_eq!(parse_cind(response), Some((80, 5)));
    }

    #[test]
    fn parses_battery_only() {
        let response = "+CIND: (\"battchg\",(0-9))\r\n+CIND: 3\r\nOK\r\n";
        assert_eq!(parse_cind(response), Some((33, 9)));
    }

    #[test]
    fn ignores_response_without_battery() {
        assert_eq!(parse_cind("+CIND: (\"call\",(0-1))\r\nOK\r\n"), None);
    }
}
