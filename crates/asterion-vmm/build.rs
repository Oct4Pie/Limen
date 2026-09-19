use std::path::PathBuf;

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

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let angle_directory = std::env::var("ASTERION_ANGLE_LIB_DIR").unwrap_or_else(|_| {
            PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set"))
                .join("../../build/runtime/angle/lib")
                .to_string_lossy()
                .into_owned()
        });
        println!("cargo:rerun-if-env-changed=ASTERION_ANGLE_LIB_DIR");
        println!("cargo:rustc-link-search=native={angle_directory}");
        println!("cargo:rustc-link-lib=dylib=EGL");
        println!("cargo:rustc-link-arg=-Wl,-rpath,{angle_directory}");
    }
}
