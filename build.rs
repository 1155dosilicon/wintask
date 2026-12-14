fn main() {
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=assets/wintask.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set("FileDescription", "WinTask - Gerenciador de Tarefas Dark");
        res.set("ProductName", "WinTask");
        res.set("InternalName", "wintask");
        res.set("OriginalFilename", "wintask.exe");
        res.set_icon_with_id("assets/wintask.ico", "1");
        res.set_manifest_file("app.manifest");
        res.compile().expect("falha ao embutir recursos do Windows");
    }
}
