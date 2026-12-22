fn main() {
    // Embed the app icon (resource id 1) so Explorer, the taskbar and the
    // tray all show it. Needs rc.exe from the Windows SDK.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=app.rc");
        println!("cargo:rerun-if-changed=../../resources/icon.ico");
        embed_resource::compile("app.rc", embed_resource::NONE).manifest_optional().unwrap();
    }
}
