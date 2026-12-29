fn main() {
    println!("cargo:rustc-check-cfg=cfg(has_custom_logo)");
    println!("cargo:rerun-if-changed=assets/logo.ico");
    println!("cargo:rerun-if-changed=assets/logo_32.rgba");

    if std::path::Path::new("assets/logo_32.rgba").exists() {
        println!("cargo:rustc-cfg=has_custom_logo");
    }

    if std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default() == "windows" {
        let mut res = winresource::WindowsResource::new();
        res.set_manifest_file("app.manifest");
        if std::path::Path::new("assets/logo.ico").exists() {
            res.set_icon("assets/logo.ico");
        }
        res.compile().expect("Failed to embed app.manifest");
    }
}
