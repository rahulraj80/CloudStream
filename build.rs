fn main() {
    #[cfg(windows)]
    {
        let mut res = winres::WindowsResource::new();
        res.set_icon("assets/cloudstream.ico");
        res.set("ProductName", "CloudStream");
        res.set(
            "FileDescription",
            "CloudStream — Lightweight Windows Cloud Streaming, Smart Sync & SSD Thermal Guard",
        );
        if let Err(e) = res.compile() {
            println!("cargo:warning=winres icon compile warning: {}", e);
        }
    }
}
