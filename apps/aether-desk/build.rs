fn main() {
    println!("cargo:rerun-if-changed=../../assets/icon/aether-desk.ico");
    #[cfg(target_os = "windows")]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../assets/icon/aether-desk.ico");
        res.set("ProductName", "AetherDesk");
        res.set(
            "FileDescription",
            "AetherDesk Ultra-Low-Latency Remote Desktop",
        );
        res.compile()
            .expect("failed to compile Windows icon resource");
    }
}
