fn main() {
    if let Err(error) = asterion_xpc::run_vmm_service() {
        eprintln!("Asterion VMM XPC service could not start: {error}");
        std::process::exit(1);
    }
}
