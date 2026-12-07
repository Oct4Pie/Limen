# Building from source

Building Limen is a developer task. To play games, use a release instead; see
[Getting started](GETTING_STARTED.md).

The scripts below build one component each; there is no one-command setup. A
complete build from a clean Mac hasn't been verified end to end yet.

## Prerequisites

- An Apple-silicon Mac with macOS 26 or later.
- Xcode and its command-line tools, Homebrew and Python 3.
- The Rust toolchain named in `rust-toolchain.toml`.
- An ARM64 Docker environment (for example Colima) for the Linux parts.

The `Brewfile` lists common host tools; individual builders check the
additional pinned compiler and SDK versions they need.

Builds need a lot of storage. Keep at least 100 GiB free before assembling a
complete environment, plus room for source trees and packages. Generated
inputs and outputs go in `build/`. Don't keep personal game disks there.

## Source checks

```sh
scripts/build-guest-control
export LIMEN_RUNTIME_MANIFEST_PUBLIC_KEY_PATH="$PWD/build/keys/runtime-manifest-development.pub"
export LIMEN_RUNTIME_MANIFEST_KEY_ID=development
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

The guest-control builder creates local signing inputs for development, and
the exports make its verification key available to the Cargo checks. These
inputs are for source checks only; never ship them.

## Components

The scripts pin source revisions and patch checksums. Use the matching
builders; don't substitute libraries from your Mac. The main entry points are:

- `scripts/build-proton-guest`: Limen's ARM64 Proton and its bundled
  translators.
- `scripts/build-neptune-guest`: Neptune's ARM64EC and PE32 components.
- `scripts/build-venus-host`, `scripts/build-kosmickrisp-host` and
  `scripts/build-moltenvk-host`: the Mac graphics components.
- `scripts/build-linux-4k` and `scripts/build-runtime-guest`: the kernel and
  the Linux system, including the desktop and guest control programs.
- `scripts/build-runtime-package`: the versioned, signed Linux package.
- `scripts/build-glib-host`: the GLib the app bundles for networking, built
  for macOS 26. Homebrew's copy targets the macOS it was built on and can
  call functions older macOS versions lack.
- `scripts/build-macos-app`: the ARM64-only app bundle, which can embed a
  runtime package. Run `scripts/build-glib-host` first.
- `scripts/build-dmg`: the installation disk image.

Read each recipe's input checks; some need separately prepared dependencies.
The app and disk-image builders refuse to overwrite an existing
output; some component builders, such as the MoltenVK and Proton ones, update
their `build/runtime/` output in place.

## Metal Shader Converter SDK

Limen uses the separate Metal Shader Converter 4.0 beta 3 SDK
(CLI 4.0.3). Its universal
`libmetalirconverter.dylib` must remain unmodified, including Apple's
signature and both slices. The approved dylib SHA-256 is
`cc487a757f431c83483346c06a3ae8558910ecc510ce59b1e4f905d5d6d72bd4`.
Only the ARM64 slice runs. The CLI is a build dependency and is not bundled
with the app; only the dylib is.

### Obtain the exact package

Open Apple's [Metal Shader Converter page](https://developer.apple.com/metal/shader-converter/)
and follow its [downloads link](https://developer.apple.com/download/all/?q=metal+shader+converter).
You sign in with your Apple Account and accept Apple's download terms
yourself. Select the macOS 4.0 beta 3 distribution, whose package is named
`Metal Shader Converter 4.0 beta 3.pkg`. A "current" or "latest" label on the
download page doesn't tell you it matches this pin. Limen doesn't automate
account access or move the pin to a newer release.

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
pins are in `config/metal-shader-converter.json`.
Preserve the original payload bytes and the package's EA1844 license text
when preparing that tree. Do not thin, patch or re-sign either Mach-O file.

If you obtain a new package, check its expanded payload against the manifest
before importing it. A mismatch needs investigation or an explicit pin update.
Editing the inputs to make the checker pass isn't supported.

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

Use an unused diagnostic output name. The builder records the SDK manifest
and verifier identities and includes the manifest identity in the MSC compiler
input identity. This step only prepares source and build inputs; bundling,
compiler defaults and game testing are separate steps.

## Distribution builds

Tag-based GitHub builds, signing, source delivery and local acceptance are
described in [Releasing](RELEASING.md).

Supply a signing secret and matching public key using the manifest-signing
environment variables read by `scripts/runtime-manifest-key`, and keep the
secret outside the source tree. Configure immutable package hosting and a
matching runtime requirement record. Use `LIMEN_RELEASE_BUILD=1` and give the
Developer ID identity in `LIMEN_CODESIGN_IDENTITY`.

The recipes remap compiler source paths so build-machine paths stay out of
the binaries. Code signatures always identify their signer.

Notarization needs Apple credentials configured separately. Building doesn't
authorize publishing, changing repository visibility or uploading files.
Licence notices and matching third-party sources must accompany a
distribution as their licences require.
