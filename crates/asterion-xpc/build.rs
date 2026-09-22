fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    println!("cargo:rerun-if-changed=src/xpc_bridge.c");
    let mut bridge = cc::Build::new();
    bridge.file("src/xpc_bridge.c");
    bridge.flag("-fblocks");
    bridge.warnings(true);
    bridge.compile("asterion_xpc_bridge");
    println!("cargo:rustc-link-lib=framework=CoreFoundation");
    println!("cargo:rustc-link-lib=framework=IOSurface");
}
