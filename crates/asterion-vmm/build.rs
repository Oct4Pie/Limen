fn main() {
    if std::env::var_os("CARGO_FEATURE_VENUS").is_none() {
        return;
    }
    let directory = std::env::var("ASTERION_VIRGL_LIB_DIR").unwrap_or_else(|_| {
        panic!("the venus feature requires ASTERION_VIRGL_LIB_DIR to name the native virglrenderer library directory")
    });
    println!("cargo:rerun-if-env-changed=ASTERION_VIRGL_LIB_DIR");
    println!("cargo:rustc-link-search=native={directory}");
    println!("cargo:rustc-link-lib=dylib=virglrenderer");
    println!("cargo:rustc-link-arg=-Wl,-rpath,{directory}");
}
