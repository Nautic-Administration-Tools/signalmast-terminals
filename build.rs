fn main() {
    println!("cargo:rerun-if-changed=assets/signalmast-term.ico");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set("ProductName", "Signalmast Terminals")
            .set("FileDescription", "Signalmast Terminals")
            .set("CompanyName", "Nautic Administration Tools")
            .set("LegalCopyright", "GNU General Public License, version 3")
            .set_icon("assets/signalmast-term.ico")
            .compile()
            .expect("Embed the Signalmast Terminals icon with the Windows SDK");
    }
}
