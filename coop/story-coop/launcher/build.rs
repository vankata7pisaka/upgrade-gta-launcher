// The exe's icon and version info (the neon palm), for Windows builds only.
fn main() {
    println!("cargo:rerun-if-changed=assets/revived.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/revived.ico")
            .set("ProductName", "GTA VI Story Co-op Launcher")
            .set("FileDescription", "GTA VI Story Co-op Launcher (Jason & Lucia)")
            .set("LegalCopyright", "GPL-3.0-or-later");
        if let Err(e) = res.compile() {
            println!("cargo:warning=exe built without its icon: {e}");
        }
    }
}
