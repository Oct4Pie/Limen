# Limen

Limen runs Windows games from Steam on Apple-silicon Macs. It is a macOS app
that starts a small Debian arm64 Linux machine on its own Rust virtual machine
monitor (built on Apple's Hypervisor.framework). Inside, the native ARM64
Steam client runs games through Limen's ARM64 build of Proton, with FEX
translating the games' x86/x64 code. Graphics are forwarded out of the VM over
virtio-gpu (Venus, VirGL or Neptune) to KosmicKrisp, MoltenVK or DXMT, which
draw with Metal on the Mac. Everything Limen ships for macOS is ARM64-only: no
Rosetta and no D3DMetal.

## Status: pre-release

Limen is an **experimental pre-release** for testers. Expect bugs, crashes
and games that don't start. No graphics route is qualified as stable yet, and
only a handful of games have been tried. Don't use it for anything you can't
afford to lose, and don't use it for online games with anti-cheat.

What has been shown to work so far (all experimental):

- The app installs its Linux runtime, boots a desktop (labwc with a dock, file
  manager, terminal and Chromium), shares text clipboard and Mac folders, plays
  sound, and shuts down cleanly. Updates keep your disk and games.
- The native Steam client signs in, installs and launches games.
- Direct3D 11 and 12 games through DXVK and VKD3D-Proton on KosmicKrisp:
  Warframe has been played on both APIs, GTA IV reaches its menus and has been
  played, and the RE4 demo runs its D3D12 pipelines. Each has open issues.


## Requirements

- A Mac with Apple silicon (M1 or later). Testing so far has mostly been on
  a recent high-end Mac; reports from other models are welcome.
- macOS 26 or newer.
- Free disk space for the Linux disk plus room for updates. The disk starts
  at 32 GB; raise it in Settings before installing large games. It only uses
  the Mac space actually written.

## Quick start

1. Download a pre-release build and copy **Limen.app** to Applications.
2. Open it (pre-releases aren't notarized yet: Control-click → **Open** if
   macOS refuses). The first launch installs the Linux runtime and creates your
   disk.
3. Click **Steam** in the dock, sign in, install a Windows game and press
   **Play**. Limen sets up its own Proton for every game.
4. Press **Cmd+Esc** to give the mouse and keyboard back to macOS, and
   **Cmd+Q** to shut down.

## Guides

- [User guide](docs/USER_GUIDE.md): installing, the desktop, Steam, standalone
  programs, sharing, display, shortcuts, updates, disk space, every Setting and
  the graphics routes.
- [Troubleshooting](docs/TROUBLESHOOTING.md): known issues and workarounds.
- [Status](docs/STATUS.md): what works, current work and what's next.
- [Architecture](docs/ARCHITECTURE.md): how the pieces fit together.
- [Building from source](docs/BUILDING.md).

## Reporting problems

Please open an issue at <https://github.com/example/limen/issues>. Run the game
once in diagnostics mode and attach the logs; check them first, because they
can contain your Mac user name and Steam account names.
[Reporting a problem](docs/TROUBLESHOOTING.md#reporting-a-problem) explains the
steps and what to include.

## Building from source

Building needs an Apple-silicon Mac, Homebrew, an ARM64 Docker (Colima) VM and
many pinned upstream sources. See [Building](docs/BUILDING.md) and the
[build environment](docs/BUILD_ENVIRONMENT.md). The developer commands that
used to be listed here are in [Building](docs/BUILDING.md#developer-commands).
Rust checks:

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Contributing and upstream work

Limen depends on many upstream projects (Mesa/KosmicKrisp, Venus, Zink,
virglrenderer, MoltenVK, DXVK, VKD3D-Proton, Wine, Proton, DXMT, FEX). Limen
never opens upstream issues, merge requests or comments automatically.

## Licence and third-party software

Limen bundles and builds on many third-party components under their own
licences; complete notices for every bundle are still being assembled.

[fxgl/steamac](https://github.com/fxgl/steamac), by FX GAMES FZ LLC and the recorded
patch authors, contributed the sparse-residency, large query-pool and diagnostic work
adapted for Limen's KosmicKrisp/Venus lane, and the kernel-based host file-descriptor
limit policy. We retain the original patch authors and credit the pinned source in
every adopted patch. steamac is distributed under Apache-2.0; its Mesa and
virglrenderer changes retain their MIT file licences.

