# Asterion

Asterion is an experimental Apple-silicon gaming runtime. It aims to make the
Linux/Proton/FEX stack predictable on macOS by treating the graphics backend,
runtime versions, game workarounds, and measurements as explicit data.

The shipping host stack is ARM64-only. Rosetta and D3DMetal are deliberately
outside the architecture; x86/x64 translation happens inside the ARM64 Linux
guest through FEX. The production VMM is Asterion's Rust implementation on
Hypervisor.framework. UTM and QEMU are reference implementations, not runtime
dependencies.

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
- deterministic summaries of captured frame-time runs;
- a Rust bootstrap VMM with a persistent ext4 root disk and two virtio-console
  channels on Apple's Virtualization framework;
- live host/guest capability negotiation and clean host-requested shutdown;
- a direct Hypervisor.framework backend that boots the pinned raw ARM64 Linux
  kernel and initramfs to userspace with a native GICv3 and emulated PL011;
- a reusable modern virtio-mmio split-ring transport and virtio-blk device
  that mounts the pinned ext4 root read-write and preserves a counter across
  two direct-backend boots;
- a direct two-port virtio console that runs protocol v2 on `hvc1`, reports
  guest capabilities, acknowledges shutdown, and reaches PSCI poweroff with a
  journal-clean root on the following boot;
- one worker per direct-backend vCPU, PSCI secondary-CPU startup, and verified
  clean lifecycle runs with 1, 2, and 4 online ARM64 CPUs;
- a native ARM64 renderer helper with a bounded versioned protocol, explicit
  resource and fence ownership, clean lifecycle, timing, and tested crash
  isolation from the VMM;
- a direct virtio-gpu 2D device that Linux's real DRM driver binds to, with a
  working 1280×720 framebuffer resource, scanout, transfer, flush, and cursor
  lifecycle;
- a native ARM64 Venus path with contexts, resource blobs, a host-visible
  shared-memory window, command submission, and context-ring fences;
- a reproducible 16 KiB-page Linux kernel and Alpine Mesa Venus guest that
  creates `Virtio-GPU Venus (Apple M5 Max)` and verifies a deterministic
  4,096-pixel shader readback through MoltenVK;
- a reproducible 4 KiB-page ARM64 Linux runtime with NTSync, native ARM64 FEX
  2609, x86-64 Wine, and the pinned Neptune guest driver;
- native ARM64 DXMT behind Neptune, with a deterministic Windows D3D11 clear
  and staging readback that verifies all 4,096 pixels through Metal.
- Linux-validated virtio-input keyboard, relative-pointer, and gamepad
  devices, plus replaceable virtio-net and virtio-snd backend interfaces;

The bootstrap backend proves our boot inputs, persistent disk, control channel,
and guest lifecycle independently of the eventual graphics device model. The
custom Hypervisor.framework and renderer integrations come next. Keeping policy
out of those layers means we can compare implementations without rewriting game
knowledge or measurements.

## Try it

```sh
scripts/setup-host

cargo run -p asterion-cli -- doctor

cargo run -p asterion-cli -- profile validate \
  profiles/example-d3d11.toml

cargo run -p asterion-cli -- profile select \
  profiles/example-d3d11.toml \
  --capabilities examples/capabilities.toml

cargo run -p asterion-cli -- metrics summarize \
  examples/frame-run.json

cargo run -p asterion-cli -- host audit \
  target/debug/asterion

scripts/run-vmm hvf-probe --memory-mib 16

scripts/build-bootstrap-guest
scripts/run-vmm hvf-boot \
  --kernel build/boot/alpine-3.24.2/Image-virt \
  --initrd build/boot/alpine-3.24.2/initramfs-asterion
scripts/run-direct-block-smoke
scripts/run-direct-control-smoke
scripts/run-renderer-smoke
scripts/run-direct-gpu-smoke
scripts/run-venus-host-smoke
scripts/run-direct-venus-smoke
scripts/run-direct-presentation-smoke
scripts/run-direct-venus-scanout-smoke
scripts/run-direct-neptune-smoke
scripts/run-direct-input-smoke
scripts/run-internet-smoke
scripts/run-linux-shell-smoke
scripts/run-bootstrap-guest --shutdown-after-probe
```

Inside an ARM64 Linux guest, install the runtime manifest and run:

```sh
asterion-probe --format toml
```

The probe only reports a runtime-bundle identity after the installed core
artifacts and FEX version match the manifest. See
[Guest probe](docs/GUEST_PROBE.md).

The agent serves that probe over a dedicated virtio-console channel. Its stdio
transport remains available for tests and standalone guest debugging. The wire
format is documented in [Control protocol](docs/CONTROL_PROTOCOL.md).

The current macOS boot command and its deliberate limits are documented in
[Bootstrap VM backend](docs/BOOTSTRAP_BACKEND.md).
The native VM/memory/vCPU bring-up is documented in
[Direct Hypervisor.framework backend](docs/DIRECT_HVF_BACKEND.md).
The isolated graphics-process contract is documented in
[Renderer process boundary](docs/RENDERER_BOUNDARY.md).
The implemented graphics-device surface and its remaining accelerated work are
documented in [Virtio-gpu implementation](docs/VIRTIO_GPU.md).
The pinned native virglrenderer/MoltenVK bring-up is documented in
[Native Venus host backend](docs/VENUS_HOST.md).
The native FEX/Wine/Neptune/DXMT bring-up is documented in
[Native Neptune runtime](docs/NEPTUNE_RUNTIME.md).
The guest-memory and zero-copy Venus display proofs are documented in
[Virtio-gpu implementation](docs/VIRTIO_GPU.md#native-presentation).
The exact host and container setup is documented in
[Build environment](docs/BUILD_ENVIRONMENT.md).

Run the checks with:

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

`host audit` recursively inspects Mach-O files, rejects Intel or
mixed-architecture artifacts, and reports each artifact's linked libraries.
Release bundles will run the same check before signing.

## Direction

The initial product target is D3D11 and older games, with two first-class paths:

```text
Linux/Proton/FEX -> Neptune -> DXMT -> Metal
Linux/Proton/FEX -> DXVK/Vulkan -> Venus -> MoltenVK -> Metal
```

Neither path is globally preferred.

