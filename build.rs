fn main() {
    #[cfg(windows)]
    {
        let mut res = winres::WindowsResource::new();
        res.set_icon("assets/farol.ico");
        res.set("ProductName", "Farol");
        res.set("FileDescription", "Brillo de pantallas y dispositivos Bluetooth");
        let _ = res.compile();
    }
    println!("cargo:rerun-if-changed=assets/farol.ico");
}
