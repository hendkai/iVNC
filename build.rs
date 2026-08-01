fn main() {
    println!("cargo:rerun-if-changed=assets/ivnc-windows.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon("assets/ivnc-windows.ico");
        resource
            .compile()
            .expect("compile Windows executable resources");
    }
}
