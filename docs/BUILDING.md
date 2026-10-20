# Building Limen from source

Building Limen is a developer task. Testers should use a pre-release app
bundle instead; see the [user guide](USER_GUIDE.md).

Today a build needs an Apple-silicon Mac, Homebrew, an ARM64 Docker/Colima VM
for the Linux parts, and many pinned upstream trees under `build/upstream`.

## Host setup

The exact host and container setup, pinned tool versions and checksums are in
[Build environment](BUILD_ENVIRONMENT.md). The one-time setup is:

```sh
scripts/setup-host
```

## Building the app and its runtime

The macOS app and the Linux runtime package are built separately:

- `scripts/build-runtime-guest` builds the Debian arm64 guest image.
- `scripts/build-runtime-package` seals a guest image into a versioned
  runtime package.
- `scripts/build-macos-app` builds the ARM64-only app bundle and can embed a
  runtime package.
- `scripts/build-user-test-app` builds an isolated user test bundle.
- `tools/stage_github_runtime.py` stages hash-pinned GitHub runtime assets below
  the per-asset size limit; `scripts/build-dmg` packages a signed thin app.

Exact commands, environment variables and safety rules are in
[Runtime packaging](APP_RUNTIME_PACKAGING.md#building-and-testing). Builders
refuse to overwrite an existing output. Build bundles from the main checkout,
not from a worktree or a copied `.cache`, because absolute paths are baked
into the caches.

For a small downloadable installer, see
[GitHub runtime releases](APP_RUNTIME_PACKAGING.md#github-runtime-releases-and-a-small-dmg).
The manual GitHub workflow requires a prepared dedicated ARM64 runner; repository
hosting and end-to-end public download acceptance have not run yet.

The Proton runtime and its graphics components are described in
[Proton runtime](PROTON_RUNTIME.md), [Native Venus host backend](VENUS_HOST.md),
[KosmicKrisp host](KOSMICKRISP_HOST.md) and
[Native Neptune runtime](NEPTUNE_RUNTIME.md).

## Developer commands

These commands were previously listed in the README. They exercise individual
foundations separately; most are historical smoke tests and are kept here for
contributors.

For prepared runtime artifacts, the existing experimental game command is:

```sh
scripts/run-proton-game "/path/to/Game/Game.exe"
```

See [Proton runtime](PROTON_RUNTIME.md) for build prerequisites,
state-preserving updates, and `scripts/run-proton-game --list-backends`.
Advanced runs can instead choose an approved component stack, such as
`--api-path dxvk --transport venus --host-target moltenvk`. Explicit choices
use a configuration-hashed state clone and reject missing or mismatched
artifacts; they never fall back to DXVK. The commands below exercise existing
foundations separately.

```sh
scripts/setup-host

cargo run -p limen-cli -- doctor

cargo run -p limen-cli -- profile validate \
  profiles/example-d3d11.toml

cargo run -p limen-cli -- profile select \
  profiles/example-d3d11.toml \
  --capabilities examples/capabilities.toml

cargo run -p limen-cli -- metrics summarize \
  examples/frame-run.json

cargo run -p limen-cli -- host audit \
  target/debug/limen

scripts/run-vmm hvf-probe --memory-mib 16

scripts/build-bootstrap-guest
scripts/run-vmm hvf-boot \
  --kernel build/boot/alpine-3.24.2/Image-virt \
  --initrd build/boot/alpine-3.24.2/initramfs-limen
scripts/run-direct-block-smoke
scripts/run-direct-control-smoke
scripts/run-renderer-smoke
scripts/run-direct-gpu-smoke
scripts/run-venus-host-smoke
scripts/run-direct-venus-smoke
scripts/run-direct-presentation-smoke
scripts/run-direct-venus-scanout-smoke
scripts/run-direct-input-smoke
scripts/run-internet-smoke
scripts/run-linux-shell-smoke
scripts/run-bootstrap-guest --shutdown-after-probe
```

Inside an ARM64 Linux guest, install the runtime manifest and run:

```sh
limen-probe --format toml
```

The probe only reports a runtime-bundle identity after the installed core
artifacts and FEX version match the manifest. See
[Guest probe](GUEST_PROBE.md).

The agent serves that probe over a dedicated virtio-console channel. Its stdio
transport remains available for tests and standalone guest debugging. The wire
format is documented in [Control protocol](CONTROL_PROTOCOL.md).

`host audit` recursively inspects Mach-O files, rejects Intel or
mixed-architecture artifacts, and reports each artifact's linked libraries.
Release bundles will run the same check before signing.

## Checks

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Component documents

- [Bootstrap VM backend](BOOTSTRAP_BACKEND.md): the reference boot command and
  its deliberate limits.
- [Direct Hypervisor.framework backend](DIRECT_HVF_BACKEND.md): VM, memory and
  vCPU bring-up.
- [Renderer process boundary](RENDERER_BOUNDARY.md): the isolated graphics
  process contract.
- [Virtio-gpu implementation](VIRTIO_GPU.md), including
  [native presentation paths](VIRTIO_GPU.md#native-presentation-paths).
- [Native Venus host backend](VENUS_HOST.md) and
  [Native Neptune runtime](NEPTUNE_RUNTIME.md).
- [Architecture](ARCHITECTURE.md) for how the pieces fit together.
