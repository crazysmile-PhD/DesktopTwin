fn main() {
    println!("cargo:rerun-if-changed=assets/DesktopTwin.ico");
    println!("cargo:rerun-if-changed=assets/app.manifest");
    let mut r = winresource::WindowsResource::new();
    r.set_icon("assets/DesktopTwin.ico")
        .set_manifest_file("assets/app.manifest")
        .set("ProductName", "DesktopTwin")
        .set("FileDescription", "DesktopTwin · Rust")
        .compile()
        .unwrap();
}
