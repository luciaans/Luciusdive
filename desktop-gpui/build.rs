//! Gives the exe the Lucius icon. GPUI loads resource 1 as the window icon.
fn main() {
    println!("cargo:rerun-if-changed=lucius.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("lucius.ico")
            .compile()
            .expect("embed the Lucius icon");
    }
}
