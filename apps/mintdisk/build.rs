fn main() {
    println!("cargo:rerun-if-changed=../../assets/logo/mintdisk.ico");

    #[cfg(windows)]
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../assets/logo/mintdisk.ico");
        res.set("ProductName", "MintDisk");
        res.set(
            "FileDescription",
            "MintDisk — 极速、安全、零后台常驻的跨平台磁盘清理工具",
        );
        if let Err(err) = res.compile() {
            panic!("编译 Windows 图标资源失败: {err}");
        }
    }
}
