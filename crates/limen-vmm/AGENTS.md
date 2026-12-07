# limen-vmm

The virtual machine monitor: a Rust program on Hypervisor.framework that
boots the ARM64 Linux guest and provides its virtio devices (block, network
through libslirp, console, input, sound, balloon, shared folders and GPU).
It is the only Limen program with the hypervisor entitlement
(`config/limen-vmm.entitlements`). The app and the CLI start it through the
launch service in `src/lib.rs`.

- The caller owns policy: disk choice, preferences, game and graphics
  routes, and measurement. Keep that logic in `limen-app`, `limen-core` or the
  guest launchers. This crate owns virtual hardware and the VM boundary.
- Guest-facing devices parse untrusted input. Bound every length, index and
  allocation taken from guest memory or a virtqueue, and fail the request
  instead of panicking the VMM.
- GPU commands are executed by virglrenderer's render server in separate
  processes, started through `limen-render-sandbox` when the sandbox is on.
  Keep Metal and Vulkan driver work out of the VMM process, and keep renderer
  failures reported separately from guest or game exit.
- The `venus`, `neptune` and `virgl-cgl` features select transports. A change
  to one transport must build with the others off.
- Messages to the app go through the bounded protocols in
  `limen-presentation-protocol`, `limen-protocol` and `limen-xpc`. Change a
  message on both sides, with a version check, in the same change.
- Disk access goes through `limen-disk-lease`. Never open a guest disk for
  writing any other way.
- The crate denies `unsafe_code` (the workspace forbids it). FFI,
  Hypervisor.framework and guest-memory modules opt in with
  `#[allow(unsafe_code)]`; keep new unsafe code in those modules, each block
  with a short safety comment. Clippy pedantic warnings are errors in CI.

Checks: `cargo test -p limen-vmm`, then the workspace `cargo fmt --check` and
`cargo clippy --workspace --all-targets -- -D warnings`. One embedded
presentation test submits real Metal work; run it on a quiet Mac, not in CI.
A change to device timing, audio or presentation also needs a booted guest
and a running game, checked as the root `AGENTS.md` describes.
