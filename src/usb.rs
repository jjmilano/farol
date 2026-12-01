//! Periféricos USB que Windows marca como presentes y extraíbles.
//! La política de extracción es una aproximación: puede omitir aparatos.
use serde::{Deserialize, Serialize};
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
    SetupDiGetDeviceInstanceIdW, SetupDiGetDevicePropertyW,
    SetupDiGetDeviceRegistryPropertyW, DIGCF_ALLCLASSES, DIGCF_PRESENT, HDEVINFO, SP_DEVINFO_DATA,
};
use windows_sys::Win32::Devices::Properties::{
    DEVPROPKEY, DEVPKEY_Device_BusReportedDeviceDesc, DEVPKEY_Device_RemovalPolicy,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UsbDevice { pub id: String, pub name: String }

unsafe fn property(set: HDEVINFO, info: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<Vec<u8>> {
    let mut kind = 0; let mut size = 0;
    SetupDiGetDevicePropertyW(set, info, key, &mut kind, std::ptr::null_mut(), 0, &mut size, 0);
    if size == 0 || size > 4096 { return None; }
    let mut buf = vec![0u8; size as usize];
    (SetupDiGetDevicePropertyW(set, info, key, &mut kind, buf.as_mut_ptr(), size, &mut size, 0) != 0).then_some(buf)
}
unsafe fn registry_string(set: HDEVINFO, info: &SP_DEVINFO_DATA, prop: u32) -> String {
    let mut buf = [0u8; 2048]; let mut kind = 0; let mut needed = 0;
    if SetupDiGetDeviceRegistryPropertyW(set, info, prop, &mut kind, buf.as_mut_ptr(), buf.len() as u32, &mut needed) == 0 { return String::new(); }
    decode(&buf)
}
fn decode(buf: &[u8]) -> String {
    let units: Vec<u16> = buf.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).take_while(|&x| x != 0).collect();
    String::from_utf16_lossy(&units).trim().to_string()
}
fn eligible(id: &str, class: &str, name: &str, removal: u32) -> bool {
    let id = id.to_ascii_uppercase(); let name = name.to_ascii_lowercase();
    id.starts_with("USB\\VID_") && !id.contains("&MI_") && removal == 3
        && !class.eq_ignore_ascii_case("Bluetooth") && !name.contains("hub")
        && !name.contains("bluetooth") && !name.is_empty()
}
/// Devuelve una selección conservadora, no un inventario USB exhaustivo.
pub fn devices() -> Vec<UsbDevice> {
    let mut out = Vec::new();
    unsafe {
        let set = SetupDiGetClassDevsW(std::ptr::null(), std::ptr::null(), std::ptr::null_mut(), DIGCF_ALLCLASSES | DIGCF_PRESENT);
        if set == 0 || set == -1 { return out; }
        let mut index = 0;
        loop {
            let mut info: SP_DEVINFO_DATA = std::mem::zeroed(); info.cbSize = std::mem::size_of::<SP_DEVINFO_DATA>() as u32;
            if SetupDiEnumDeviceInfo(set, index, &mut info) == 0 { break; } index += 1;
            let mut id = [0u16; 512]; let mut size = 0;
            if SetupDiGetDeviceInstanceIdW(set, &info, id.as_mut_ptr(), id.len() as u32, &mut size) == 0 { continue; }
            let id = String::from_utf16_lossy(&id[..id.iter().position(|&x| x == 0).unwrap_or(id.len())]);
            if !id.to_ascii_uppercase().starts_with("USB\\VID_") || id.to_ascii_uppercase().contains("&MI_") { continue; }
            let removal = property(set, &info, &DEVPKEY_Device_RemovalPolicy).and_then(|p| p.get(..4).map(|v| u32::from_le_bytes(v.try_into().unwrap()))).unwrap_or(0);
            if removal != 3 { continue; }
            let class = registry_string(set, &info, 7);
            let mut name = property(set, &info, &DEVPKEY_Device_BusReportedDeviceDesc).map(|b| decode(&b)).unwrap_or_default();
            if name.is_empty() { name = registry_string(set, &info, 12); }
            if name.is_empty() { name = registry_string(set, &info, 0); }
            if eligible(&id, &class, &name, removal) { out.push(UsbDevice { id, name }); }
        }
        SetupDiDestroyDeviceInfoList(set);
    }
    out.sort_by_key(|d| d.name.to_lowercase());
    out
}
#[cfg(test)] mod tests {
    use super::*;
    #[test] fn filters_non_peripherals() {
        assert!(eligible(r"USB\VID_1234&PID_0001\A", "USB", "Keychron K2", 3));
        assert!(!eligible(r"USB\VID_1234&PID_0001&MI_00\A", "USB", "Keychron K2", 3));
        assert!(!eligible(r"USB\VID_1234&PID_0001\A", "USB", "USB Hub", 3));
        assert!(!eligible(r"USB\VID_1234&PID_0001\A", "Bluetooth", "Adapter", 3));
        assert!(!eligible(r"USB\VID_1234&PID_0001\A", "USB", "internal", 1));
    }
    #[test] fn enumerate_present() { for device in devices() { eprintln!("{}",device.name); assert!(!device.name.is_empty()); } }
}
