//! Windows: the app icon and name in the executable, for Explorer, the
//! taskbar and the window (gpui loads icon resource 1, the one set here).

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=../../packaging/icons/windows/work-chat.ico");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut resource = winresource::WindowsResource::new();
        resource
            .set_icon("../../packaging/icons/windows/work-chat.ico")
            .set("ProductName", "Work Chat")
            .set("FileDescription", "Work Chat");
        resource.compile().expect("embedding the Windows icon");
    }
}
