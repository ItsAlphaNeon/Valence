//! Windows: embeds the app icon and version info in valence.exe (Explorer, the taskbar and the
//! installer use them).

fn main() {
    println!("cargo:rerun-if-changed=../../packaging/valence.ico");
    println!("cargo:rerun-if-env-changed=VALENCE_BUILD_VERSION");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../packaging/valence.ico")
            .set("ProductName", "Valence")
            .set("FileDescription", "Valence")
            .set("CompanyName", "Valence")
            .set("LegalCopyright", "Valence");
        if let Err(e) = res.compile() {
            // Builds still work without the Windows SDK's rc.exe; the exe just has no icon.
            println!("cargo:warning=couldn't embed the Windows icon: {e}");
        }
    }
}
