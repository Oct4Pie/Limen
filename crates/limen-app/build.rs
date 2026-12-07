fn main() {
    let output =
        std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo output directory"));
    println!("cargo:rerun-if-env-changed=LIMEN_KOSMICKRISP_OUTPUT_DIR");
    let identity = std::env::var_os("LIMEN_KOSMICKRISP_OUTPUT_DIR")
        .map(std::path::PathBuf::from)
        .map(|p| p.join("codegen-identity.json"));
    let bytes = identity.map_or_else(
        || b"{}".to_vec(),
        |path| {
            println!("cargo:rerun-if-changed={}", path.display());
            std::fs::read(path).expect("read packaged shader codegen identity")
        },
    );
    std::fs::write(output.join("shader-codegen.json"), bytes)
        .expect("compile shader codegen identity");
}
