// Private repository paths must not enter distributed binaries.
fn main() {
    let input = "../../config/title-recommendations.toml";
    println!("cargo:rerun-if-changed={input}");
    let source = std::fs::read_to_string(input).expect("read reviewed title recommendations");
    let compiled = source
        .lines()
        .map(|line| {
            line.strip_prefix("evidence = \"").map_or_else(
                || line.to_owned(),
                |value| {
                    let path = std::path::Path::new(value.trim_end_matches('"'));
                    let name = path
                        .file_name()
                        .expect("evidence report filename")
                        .to_str()
                        .expect("UTF-8 report filename");
                    format!("evidence = \"{name}\"")
                },
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let output =
        std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo output directory"));
    std::fs::write(output.join("title-recommendations.toml"), compiled)
        .expect("compile title recommendations");
}
