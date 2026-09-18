# Asterion

Asterion is an experimental Apple-silicon gaming runtime. It aims to make the
Linux/Proton/FEX stack predictable on macOS by treating the graphics backend,
runtime versions, game workarounds, and measurements as explicit data.

This is a clean project. It is not a Varmint fork. Varmint is useful prior art,
especially for its working Hypervisor.framework VM and its Venus and Neptune
graphics paths, but Asterion starts with independent interfaces and tests.

## What works today

The first vertical slice is deliberately below the VM layer:

- versioned, validated per-game profiles;
- capability-based selection between Neptune/DXMT and Venus/MoltenVK;
- an inspectable explanation when a backend is rejected;
- a Linux guest probe for Vulkan, NTSync, FEX, and installed artifact hashes;
- a bounded, versioned host/guest protocol and Linux control agent;
- pinned runtime manifests with component sources and revisions;
- host readiness checks on macOS;
- deterministic summaries of captured frame-time runs.
- a Rust bootstrap VMM command that reaches an ARM64 Linux serial console on
  Apple's Virtualization framework.

The bootstrap backend proves our boot inputs and guest console independently of
the eventual graphics device model. The custom Hypervisor.framework and
renderer integrations come next. Keeping policy out of those layers means we
can compare implementations without rewriting game knowledge or measurements.

## Try it

```sh
cargo run -p asterion-cli -- doctor

cargo run -p asterion-cli -- profile validate \
  profiles/example-d3d11.toml

cargo run -p asterion-cli -- profile select \
  profiles/example-d3d11.toml \
  --capabilities examples/capabilities.toml

cargo run -p asterion-cli -- metrics summarize \
  examples/frame-run.json

scripts/fetch-alpine-bootstrap

scripts/run-vmm boot \
  --kernel build/boot/alpine-3.24.1/Image-virt \
  --initrd build/boot/alpine-3.24.1/initramfs-virt
```

Inside an ARM64 Linux guest, install the runtime manifest and run:

```sh
asterion-probe --format toml
```

The probe only reports a runtime-bundle identity after the installed core
artifacts and FEX version match the manifest. See
[Guest probe](docs/GUEST_PROBE.md).

The agent serves that probe over an ordered byte stream. It currently uses
stdio and is designed to move unchanged onto virtio-console. The wire format is
documented in [Control protocol](docs/CONTROL_PROTOCOL.md).

The current macOS boot command and its deliberate limits are documented in
[Bootstrap VM backend](docs/BOOTSTRAP_BACKEND.md).

Run the checks with:

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Direction

The initial product target is D3D11 and older games, with two first-class paths:

```text
Linux/Proton/FEX -> Neptune -> DXMT -> Metal
Linux/Proton/FEX -> DXVK/Vulkan -> Venus -> MoltenVK -> Metal
```

Neither path is globally preferred.

