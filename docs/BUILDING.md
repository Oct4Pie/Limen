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

## Metal Shader Converter SDK

[ADR 0012](decisions/0012-metal-shader-converter.md) accepts the separate
**Metal Shader Converter 4.0 beta 3** SDK (CLI **4.0.3**). Its universal
`libmetalirconverter.dylib` must remain unmodified, including Apple's
signature and both slices. The approved dylib SHA-256 is
`cc487a757f431c83483346c06a3ae8558910ecc510ce59b1e4f905d5d6d72bd4`.
Only the ARM64 slice runs. The CLI is a build dependency and is not part of
ADR 0012's one-file bundle exception.

### Obtain the exact package

Open Apple's [Metal Shader Converter page](https://developer.apple.com/metal/shader-converter/)
and follow its [downloads link](https://developer.apple.com/download/all/?q=metal+shader+converter).
The builder performs any required Apple Account login and accepts Apple's
download terms. Select the macOS **4.0 beta 3** distribution, whose package is
named `Metal Shader Converter 4.0 beta 3.pkg`; the current/latest download
label alone does not establish this pin. Limen does not automate account
access or replace the pin with a newer release.

A package can be inspected and expanded without running its installer:

```sh
msc_package="/absolute/path/to/Metal Shader Converter 4.0 beta 3.pkg"
msc_expanded="$PWD/build/sdk-download/metal-shader-converter-4.0-beta3-expanded"
pkgutil --check-signature "$msc_package"
pkgutil --expand-full "$msc_package" "$msc_expanded"
```

Use a new expansion destination. The retained development SDK is a normalized
tree containing `bin/metal-shaderconverter`, `lib/libmetalirconverter.dylib`,
the `include/metal_irconverter*` directories, `docs/UserManual.md`, and
`LICENSE-EA1844.txt`. The complete 28-file inventory, executable flags, sizes and SHA-256
pins are in [the manifest](../config/metal-shader-converter.json).
Preserve the original payload bytes and the package's EA1844 license text
when preparing that tree. Do not thin, patch or re-sign either Mach-O file.

**Fresh package expansion is not yet qualified.** The original package and
its internal payload paths were not retained; this task verified migration of
the already approved normalized SDK. A developer obtaining a new package
must reconcile its expanded payload against the manifest before importing
it. A mismatch requires investigation or an explicit pin update and fresh
qualification; editing inputs to satisfy the checker is not supported.

### Import and verify the pin

On an Apple-silicon Mac using native ARM64 Python, import a normalized SDK:

```sh
python3 tools/msc_sdk.py install --source /absolute/path/to/normalized/msc-sdk
python3 tools/msc_sdk.py verify
python3 tools/msc_sdk.py path
```

The stable location is
`build/sdk/metal-shader-converter-4.0-beta3/`. It is an independent ignored
copy, outside result retention. Import verifies every file, both Apple
signatures and their architectures, and the ARM64 CLI version. A repeat
import verifies the existing copy without replacing it. Missing, changed,
extra or symlinked files fail; the helper has no overwrite/repair mode.
It does not download software, run an installer or modify an installed Limen
runtime.

For the existing development checkout, the approved input remains at
`build/results/msc-probe-20261020/msc-sdk/` while older runs still use it.
Its presence is not required after the stable copy has been prepared.

### Opt in to an MSC diagnostic build

The shared KosmicKrisp builder accepts `LIMEN_KOSMICKRISP_MSC_SDK=pinned`
to resolve and verify the stable copy. A caller-supplied SDK path is checked
against the same manifest. Leaving the variable unset keeps the existing
build selection; importing an SDK does not switch the compiler.

```sh
LIMEN_KOSMICKRISP_MSC_SDK=pinned \
LIMEN_KOSMICKRISP_SOURCE_DIR="$PWD/build/results/msc-backend-example/source" \
LIMEN_KOSMICKRISP_OUTPUT_DIR="$PWD/build/results/msc-backend-example/driver" \
scripts/build-kosmickrisp-host
```

Use an unused diagnostic output name and follow the coordinator's build
queue. The builder records the SDK manifest/verifier identities and uses the
manifest identity in the MSC compiler input identity. This step prepares
source/build inputs; runtime bundling, compiler defaults, game qualification
and installation retain their separate gates in the [MSC harness
plan](plans/MSC_HARNESS_PLAN_2026-10-21.md).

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
