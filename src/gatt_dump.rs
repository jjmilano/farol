//! Volcado de servicios GATT de un dispositivo Bluetooth (diagnóstico).

use windows::Devices::Bluetooth::BluetoothLEDevice;
use windows::Devices::Bluetooth::GenericAttributeProfile::GattCommunicationStatus;

fn status_label(status: GattCommunicationStatus) -> String {
    match status {
        GattCommunicationStatus::Success => "Success".into(),
        GattCommunicationStatus::Unreachable => "Unreachable".into(),
        GattCommunicationStatus::ProtocolError => "ProtocolError".into(),
        GattCommunicationStatus::AccessDenied => "AccessDenied".into(),
        _ => format!("{status:?}"),
    }
}

/// Prueba cada característica: propiedades, lectura directa y, si notifica,
/// una suscripción corta. Sirve para encontrar dónde publica la batería un
/// auricular con servicios propietarios (Jieli y similares).
pub fn probe(mac: &str) -> String {
    use windows::Devices::Bluetooth::GenericAttributeProfile::{
        GattCharacteristicProperties, GattClientCharacteristicConfigurationDescriptorValue,
    };
    use windows::Storage::Streams::DataReader;
    let mut out = String::new();
    let clean: String = mac.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    let address = match u64::from_str_radix(&clean, 16) {
        Ok(address) if clean.len() == 12 => address,
        _ => return format!("MAC inválida: {mac}\n"),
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
        None => return format!("no se pudo abrir el dispositivo {mac}\n"),
    };
    let services = match device.GetGattServicesAsync().ok().and_then(|op| op.join().ok()) {
        Some(services) => services,
        None => return out + "GetGattServicesAsync falló\n",
    };
    for index in 0..services.Services().map(|s| s.Size().unwrap_or(0)).unwrap_or(0) {
        let service = match services.Services().ok().and_then(|l| l.GetAt(index).ok()) {
            Some(service) => service,
            None => continue,
        };
        let service_uuid = service.Uuid().map(|u| format!("{u:?}")).unwrap_or_default();
        out.push_str(&format!("servicio {service_uuid}\n"));
        let chars = match service.GetCharacteristicsAsync().ok().and_then(|op| op.join().ok()) {
            Some(chars) => chars,
            None => continue,
        };
        for i in 0..chars.Characteristics().map(|c| c.Size().unwrap_or(0)).unwrap_or(0) {
            let characteristic = match chars.Characteristics().ok().and_then(|l| l.GetAt(i).ok()) {
                Some(characteristic) => characteristic,
                None => continue,
            };
            let uuid = characteristic.Uuid().map(|u| format!("{u:?}")).unwrap_or_default();
            let props = characteristic.CharacteristicProperties().unwrap_or_default();
            out.push_str(&format!(
                "  {uuid} · read={} write={} notify={} indicate={}\n",
                props.contains(GattCharacteristicProperties::Read),
                props.contains(GattCharacteristicProperties::Write)
                    || props.contains(GattCharacteristicProperties::WriteWithoutResponse),
                props.contains(GattCharacteristicProperties::Notify),
                props.contains(GattCharacteristicProperties::Indicate),
            ));
            if props.contains(GattCharacteristicProperties::Read) {
                if let Some(value) = characteristic
                    .ReadValueAsync()
                    .ok()
                    .and_then(|op| op.join().ok())
                {
                    if let Ok(buffer) = value.Value() {
                        if let Ok(reader) = DataReader::FromBuffer(&buffer) {
                            let mut bytes = vec![0u8; buffer.Length().unwrap_or(0) as usize];
                            if reader.ReadBytes(&mut bytes).is_ok() {
                                out.push_str(&format!("    read → {bytes:02X?}\n"));
                            }
                        }
                    }
                }
            }
            if props.contains(GattCharacteristicProperties::Notify)
                || props.contains(GattCharacteristicProperties::Indicate)
            {
                let mode = if props.contains(GattCharacteristicProperties::Notify) {
                    GattClientCharacteristicConfigurationDescriptorValue::Notify
                } else {
                    GattClientCharacteristicConfigurationDescriptorValue::Indicate
                };
                if characteristic
                    .WriteClientCharacteristicConfigurationDescriptorAsync(mode)
                    .ok()
                    .and_then(|op| op.join().ok())
                    .is_some()
                {
                    // Esperar hasta 2 s a una notificación espontánea.
                    for _ in 0..8 {
                        std::thread::sleep(std::time::Duration::from_millis(250));
                        if let Ok(value) = characteristic.ReadValueAsync() {
                            if let Some(item) = value.join().ok() {
                                if let Ok(buffer) = item.Value() {
                                    if buffer.Length().unwrap_or(0) > 0 {
                                        if let Ok(reader) = DataReader::FromBuffer(&buffer) {
                                            let mut bytes =
                                                vec![0u8; buffer.Length().unwrap_or(0) as usize];
                                            if reader.ReadBytes(&mut bytes).is_ok() {
                                                out.push_str(&format!("    cache → {bytes:02X?}\n"));
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

/// Lista servicios y características del aparato con la MAC indicada.
pub fn dump(mac: &str) -> String {
    let mut out = String::new();
    let clean: String = mac.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    let address = match u64::from_str_radix(&clean, 16) {
        Ok(address) if clean.len() == 12 => address,
        _ => return format!("MAC inválida: {mac}\n"),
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
        None => return format!("no se pudo abrir el dispositivo {mac}\n"),
    };
    out.push_str(&format!(
        "dispositivo: {} · conexión {:?}\n",
        device.Name().map(|n| n.to_string()).unwrap_or_default(),
        device.ConnectionStatus()
    ));
    let services = match device.GetGattServicesAsync().ok().and_then(|op| op.join().ok()) {
        Some(services) => services,
        None => return out + "GetGattServicesAsync falló\n",
    };
    out.push_str(&format!(
        "servicios: {} · estado {}\n",
        services.Services().map(|s| s.Size().unwrap_or(0)).unwrap_or(0),
        services
            .Status()
            .map(status_label)
            .unwrap_or_else(|_| "?".into())
    ));
    if let Ok(list) = services.Services() {
        let count = list.Size().unwrap_or(0);
        for index in 0..count {
            let service = match list.GetAt(index) {
                Ok(service) => service,
                Err(_) => continue,
            };
            out.push_str(&format!(
                "  servicio {}\n",
                service.Uuid().map(|u| format!("{u:?}")).unwrap_or_default()
            ));
            let chars = match service.GetCharacteristicsAsync().ok().and_then(|op| op.join().ok()) {
                Some(chars) => chars,
                None => continue,
            };
            out.push_str(&format!(
                "    características: {} · estado {}\n",
                chars
                    .Characteristics()
                    .map(|c| c.Size().unwrap_or(0))
                    .unwrap_or(0),
                chars
                    .Status()
                    .map(status_label)
                    .unwrap_or_else(|_| "?".into())
            ));
            if let Ok(chars) = chars.Characteristics() {
                for i in 0..chars.Size().unwrap_or(0) {
                    if let Ok(characteristic) = chars.GetAt(i) {
                        out.push_str(&format!(
                            "      {}\n",
                            characteristic
                                .Uuid()
                                .map(|u| format!("{u:?}"))
                                .unwrap_or_default()
                        ));
                    }
                }
            }
        }
    }
    out
}
