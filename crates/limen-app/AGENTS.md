# limen-app

The macOS app, `Limen`: setup, the Home window, Library, Settings, storage,
updates, telemetry upload and the VM lifecycle. It is a native AppKit app
written in Rust through `objc2`; there is no Swift or web UI.

- Keep views and models apart. `macos_*.rs` modules are the AppKit boundary
  and never compute a graphics route or write preferences themselves.
  `SettingsModel` (`settings_model.rs`) owns preferences, backed by
  `limen-core`. Put logic where a unit test can reach it without AppKit.
- Interface text is short, plain language for someone who knows Steam but not
  Linux or graphics drivers. Keep build details, paths and internal names in
  logs or behind a Details control.
- The public docs quote the app's labels in bold. If you rename a menu item,
  button or setting, change `docs/USER_GUIDE.md` and the other pages that
  name it in the same change.
- Graphics routes come from `config/graphics-catalogue.toml` and the guest's
  route checks. Offer only routes that run with the selected desktop
  graphics, and don't add an app-only route list.
- A runtime update rewrites only the guest paths listed in `ROOTS` in
  `runtime_migration.rs`. When a guest change installs a file outside those
  roots, add the path there, or existing disks keep the old file.
- `telemetry.rs` defines the upload format. It must match
  `services/telemetry/src/validate.ts`; the shared fixtures in
  `services/telemetry/test/fixtures/` are checked on both sides. Uploads
  carry no account details, serial numbers, file names or logs.
- Never write to a game disk without a `limen-disk-lease` session, and keep
  saves and prefixes apart from shader caches.

Checks: `cargo test -p limen-app`, the workspace `cargo fmt --check` and
`cargo clippy --workspace --all-targets -- -D warnings`, then
`cargo build -p limen-app --bin Limen --features developer-tools` and
`python3 tools/check_native_views.py --binary target/debug/Limen` for view
changes. Look at a screenshot of any window you change, and test resize and
input by hand.
