//! Gives the Windows build its icon, so Explorer, the taskbar and desktop shortcuts
//! show the Hearth mark instead of a blank program icon.

fn main() {
    println!("cargo:rerun-if-changed=assets/hearth.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/hearth.ico")
            .set("FileDescription", "Hearth")
            .set("ProductName", "Hearth");
        if let Err(e) = res.compile() {
            println!("cargo:warning=could not embed the Windows icon: {e}");
        }
    }
}
