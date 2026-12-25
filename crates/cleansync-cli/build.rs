fn main() {
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let icon = "../../assets/icon/cleansync.ico";
        println!("cargo:rerun-if-changed={icon}");
        winresource::WindowsResource::new()
            .set_icon(icon)
            .set("ProductName", "CleanSync")
            .set("FileDescription", "CleanSync command line")
            .compile()
            .expect("embed CleanSync Windows application icon");
    }
}
