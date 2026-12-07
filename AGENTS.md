# Working on Limen

Limen runs Windows games from Steam on Apple-silicon Macs. A Rust app and
virtual machine monitor on macOS boot an ARM64 Linux guest. Steam, Proton and
FEX run the games there, and their graphics commands travel back out to Metal.
`docs/HOW_IT_WORKS.md` describes the parts and the graphics routes.

Several directories have their own `AGENTS.md`: `crates/limen-vmm`,
`crates/limen-app`, `guest`, `patches`, `services/telemetry` and `tools`.
Read the one for the code you are changing as well as this file.

## What to read

- `README.md`, `docs/HOW_IT_WORKS.md` and `CONTRIBUTING.md` for the product
  and the rules for contributions.
- `docs/BUILDING.md` for host setup, the component builders and the checks;
  `docs/RELEASING.md` for packaging and release assets.
- `docs/PROFILING_GUIDE.md` before you claim a performance change.
- `config/graphics-catalogue.toml` for the graphics routes, their components
  and which one each API uses when nothing else is chosen.
- `docs/USER_GUIDE.md`, `docs/TROUBLESHOOTING.md` and
  `docs/COMPATIBILITY.md` describe what players see. Update them in the same
  change when visible behavior changes, and use the app's exact labels.
  These pages are also published as a website: keep links relative, give
  each topic one page and link to it from the others.
- The smoke programs under `guest/` exercise single components. Don't
  extend one whose path has been replaced.

## Architecture constraints

- Every macOS executable and library Limen ships is ARM64-only: no Rosetta
  and no x86-64 host helper. The one exception is Apple's unmodified Metal
  Shader Converter library, a universal binary of which only the ARM64 slice
  loads. FEX belongs inside the ARM64 Linux guest.
- The Linux runtime is native AArch64. Proton, Wine and the graphics
  components are AArch64 or ARM64EC wherever their ABI allows. x86 and x64
  code is game code for Proton and FEX to run; it is no reason to keep a
  parallel x86 Wine or graphics runtime.
- D3DMetal is excluded because it needs an x86-64 helper under Rosetta.
  Changing that takes an explicit project decision, never a backend option
  added in passing.
- The VMM is Rust on Hypervisor.framework. UTM and QEMU are references and
  optional development oracles, never shipping dependencies.
- Game policy, component selection and measurement stay outside the VMM.
- Keep the layers apart when you describe or change a route: API translator
  (DXVK, DXMT, VKD3D-Proton, Wine vkd3d, WineD3D, Zink), transport (Venus,
  VirGL, Neptune, later gfxstream), host driver (KosmicKrisp, MoltenVK,
  ANGLE, DXMT host) and presentation.
- A shorter path isn't automatically faster or more compatible. No route wins
  overall without real-game measurements for the exact versions and machine.
- Neptune/DXMT means the native AArch64 Proton runtime with ARM64EC Neptune
  PE components and an AArch64 `nptunix.so`. The old offscreen x86-64 Wine
  Neptune smoke is retired: don't extend it, fall back to it, or compare
  Proton gameplay with it as though that isolated the graphics backend.

## Implementation rules

- Pin sources, SDKs, ABI and protocol versions, and patch hashes. Put a
  dependency fix in its reproducible builder, never only in a generated
  source tree under `build/`.
- Query capabilities inside the guest for the runtime you selected. Host
  Vulkan version strings, extension names and upstream conformance don't
  qualify a virtualized path; check feature bits and limits too.
- Don't let a renderer fall back silently during a comparison. Log what
  actually loaded.
- Prove which libraries loaded from the dynamic loader. A renderer log line,
  an identity file or the path passed to `dlopen` is not proof: dyld resolves
  by file name through `DYLD_LIBRARY_PATH`, so an earlier directory wins
  without a message, and a Homebrew MoltenVK or `libSPIRV-Tools` can load in
  place of the pinned one. Record a
  `DYLD_PRINT_LIBRARIES=1` trace (or `VK_LOADER_DEBUG=driver`) and compare the
  Vulkan driver and its dependencies with the pinned paths. Never put
  `/opt/homebrew/lib` ahead of Limen's directories, and set `VK_DRIVER_FILES`
  to exactly one manifest, because Homebrew installs its own MoltenVK ICD.
  Device names don't identify the driver (MoltenVK and KosmicKrisp report the
  same Apple GPU name); use `driverID` or `driverName`.
- A test harness is part of the result. Before blaming a driver, translator
  or FEX, confirm the harness drove the scenario it claims, for example that
  it sent input and close events to the windows of the route under test.
- Keep renderer failures visible and separate from game exit codes. The
  isolated worker contract doesn't prove that a live game recovers.

## Upstream projects

Limen's components change weekly upstream. Before starting a driver feature,
translator fix, local patch or design decision, check what upstream has:

- Search open and recently merged work in the owning project: Mesa MRs and
  issues (KosmicKrisp `kk:`, Venus, Zink, `poly`), MoltenVK, virglrenderer
  (including Neptune), DXVK, VKD3D-Proton, Wine and Wine vkd3d, DXMT, Proton
  and FEX. Use the GitLab API and `gh`, not memory.
- Read the review discussion as well as an MR's state; a maintainer's NAK or
  stated direction decides whether to carry a patch. The GitLab notes API
  needs a token, but `<project>/-/merge_requests/<iid>/discussions.json` is
  public on gitlab.freedesktop.org and gitlab.winehq.org.
- Compare the upstream head with our pin. If upstream has merged the change
  or is reviewing it, adopt or rebase onto that and name the MR or PR in the
  patch header. When a local patch later lands upstream, replace it with the
  upstream version.
- Check the project's roadmap or wish-list issues for planned work and for
  direction that conflicts with ours.
- Put the upstream links you checked in the patch header or the change
  description.
- Old local implementations are evidence, not constraints. If current primary
  sources still leave a design-changing question open, ask a maintainer.

Each project sets its own contribution rules; follow the current version.
Mesa (`docs/submittingpatches.rst` and its `AGENTS.md`) does not allow AI
agents to open merge requests or comment on its GitLab, requires a
`Generated-by:` or `Assisted-by:` trailer on machine-assisted commits,
requires published text to be written by the human submitter, and does not
accept AI-generated changes under `src/asahi` or
`src/gallium/drivers/asahi`. DXMT and FEX do not accept AI-written code.
Automated tooling never opens upstream issues, merge requests, pull requests
or comments for this project. Keep upstreamable work as local patches; a
human contributor reviews, rewrites and submits it under their own name.

## Protect existing state

- Preserve unrelated worktree changes. Use `rg` to search and `apply_patch`
  to edit; avoid destructive resets and blanket cleanup.
- Never use `--fresh` on an existing game or Linux-shell disk without explicit
  permission to discard its state. Use a separately named clone instead.
- Don't mount, repair or write a disk while its VM is running. A read-only
  look at a live image may be stale, so don't treat it as a final log.
- Prefer a normal game exit and guest shutdown. Don't kill and relaunch VMs
  repeatedly to collect data. If you must force one to stop, say why, and
  keep the evidence and a recoverable disk before any repair.
- Keep saves and prefix state apart from backend-specific shader caches.
  Never switch translators in someone's only prefix for an A/B experiment.
- For a documentation-only change, don't launch VMs, rebuild runtimes or
  change implementation code on the side.
- Run experiments on a disposable disk, for example one extracted from a
  runtime's `guest-seed/runtime-root.ext4.tar.zst`. In the guest image `/sbin` is a
  symlink to `/usr/sbin`, so edit files with `debugfs` in their real
  directory, and run `e2fsck -fn` before booting an edited image. Keep
  compact evidence with component revisions and hashes, and note every change
  you made to the disposable guest.
- A disposable disk is not evidence. Once a run's evidence is copied, delete
  its disk clones and seed copies, along with GPU captures and traces the
  write-up no longer needs.
- Check free space with `df -h /System/Volumes/Data` (APFS clones make `du`
  overcount) and don't start a VM with less than 100 GiB free.

## Verification that matches the claim

- Successful Present calls, fences, checksums of an intermediate image and an
  exit code of zero don't prove that a player saw a correct frame.
- Test clear-only presentation without staging copies or readbacks, which
  hide deferred-clear bugs. Label diagnostic variants as such.
- Check screenshots and real input and resize behavior before timing a path.
  When diagnosing corruption, inspect the source and the displayed output at
  the same stage; persistence alone doesn't identify the faulty layer.
- A splash screen or menu is not sustained gameplay. CPU software rendering
  is a diagnostic control, never a hardware performance result.
- Record runtime differences in A/B results.
- Use the existing tests before building new verification tools:
  - Rust: targeted tests, then `cargo fmt --check`,
    `cargo clippy --workspace --all-targets -- -D warnings` and
    `cargo test --workspace` as appropriate.
  - Python tools: `python3 -m unittest tools.tests.<module>`.
  - Telemetry service: `npm run check` and `npm test` in
    `services/telemetry`.
  - Docs: check links and the diff. A VM boot is not a documentation test.

## Writing

- Interface text is short, plain consumer language. Keep build and internal
  detail in logs or behind an explicit Details control.
- Comments explain why, briefly, and only where the code doesn't say it.
  Patch headers name the base revision, the upstream MR or PR if any, and what
  the patch changes. Leave history to version control.
