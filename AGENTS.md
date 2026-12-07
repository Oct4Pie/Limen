# Working on Limen

## Read the right plan

- An unchecked item is incomplete in its stated scope; an unchecked live
  acceptance test does not mean the source implementation is absent.
- `docs/USER_GUIDE.md`, `docs/TROUBLESHOOTING.md` and `docs/STATUS.md` are
  the tester-facing docs; update them when user-visible behavior changes.
- The public pages, exported by `internal/config/public-export.json` and published as
  the Starlight docs site, each have one editable source: `README.md`,
  `docs/GETTING_STARTED.md`, `USER_GUIDE.md`, `COMPATIBILITY.md`,
  `TROUBLESHOOTING.md`, `HOW_IT_WORKS.md`, `BUILDING.md`, `RELEASING.md`, `PROFILING_GUIDE.md`, and
  `public/CONTRIBUTING.md`, `SECURITY.md`, `CHANGELOG.md`. Keep private-only
  exact labels, give each topic one home page and link to it, and add new
  pages to `docs/site/SUMMARY.md` under their titles. The builder
  (`internal/tools/docs_site.py`) derives everything else from the pages. Run
  `internal/scripts/build-docs-site check` after editing them.
- `internal/` holds private-only tooling: the export, its manifest and
  privacy scan, and the docs-site builder. Nothing under it is exported, and
  no exported file may call or mention it; builders do not scan. Scan release
  outputs with `internal/tools/check_public_leaks.py` before publishing.
- Read the relevant runtime document before changing its builder or launcher.
  Keep these documents consistent when behavior or status changes.
- Do not extend an obsolete runtime when the accepted plans have already
  selected its replacement.

## Check upstream before building

Limen's components change weekly upstream. Before starting a driver feature,
translator fix, local patch, or design decision, check the current upstream
state so you don't duplicate or contradict work already underway:

- Search open and recently merged work in the owning project: Mesa MRs and
  issues (KosmicKrisp `kk:`, Venus, Zink, `poly`), MoltenVK PRs,
  virglrenderer MRs (including Neptune), DXVK, VKD3D-Proton, Wine and Wine
  vkd3d, DXMT, Proton, and FEX. Use the GitLab API and `gh`, not memory.
- Read the review discussion, not only an MR's state: a maintainer's NAK or
  stated direction decides whether to carry a patch. The GitLab API's notes
  endpoints need a token, but `<project>/-/merge_requests/<iid>/discussions.json`
  is public on gitlab.freedesktop.org and gitlab.winehq.org.
- Compare the upstream head with our pin. If upstream has merged or is
  reviewing the change, adopt or rebase onto it rather than writing our own;
  note the MR or PR in the patch header.
- Record what you checked, with the date and links, in the relevant plan or
  report, so the next person starts from it instead of repeating the search.
- If a local patch duplicates something that later lands upstream, replace
  the patch with the upstream version.
- Follow each upstream's contribution rules.
- Never open PRs, MRs, issues or comments.

## Architecture constraints

- All bundled macOS executables and libraries must be ARM64-only. No Rosetta
  dependency or x86-64 host helper; FEX belongs inside the ARM64 Linux guest.
- The production Linux runtime is native AArch64. Proton/Wine support and
  graphics components must be AArch64 or ARM64EC wherever their ABI permits;
  x86/x64 is for game code handled by Proton/FEX, not a reason to preserve a
  parallel legacy Wine or graphics runtime.
- D3DMetal is excluded by ADR 0002. Changing that requires an explicit new
  decision, not a backend option added incidentally.
- The production VMM is Rust/Hypervisor.framework. UTM and QEMU are references
  and optional development oracles, not shipping VMM dependencies.
- Keep game policy, component selection, and measurement outside the VMM.
- Distinguish API translator (DXVK, DXMT, VKD3D-Proton, Wine vkd3d, WineD3D,
  Zink), transport (Venus, VirGL, Neptune, later gfxstream), host driver
  (MoltenVK, KosmicKrisp, ANGLE, DXMT host), and display/presentation path.
- A shorter path is not automatically faster or more compatible. No global
  winner without real-game measurements for the exact versions and machine.

## Current limits and implementation rules

- `scripts/run-proton-game` is the developer single-workload launcher. It
  selects a stack with `--backend` (`--list-backends` lists presets) or with
  `--api-path`/`--transport`/`--host-target`; its omitted-choice behavior comes
  from `config/graphics-catalogue.toml`. Do not infer the app's fresh-install
  defaults or desktop/Steam workflow from that developer entry point. The app
  stores a desktop profile and per-API preferences; process routing keeps a
  coherent graphics DLL family. Old single-stack helper APIs and historical
  smoke runs are not the current product workflow.
- Neptune/DXMT means the native AArch64 Proton runtime with ARM64EC Neptune PE
  components and an AArch64 `nptunix.so` (`--backend dxmt`). Do not extend it,
  compare against it as if it were the current path, or fall back to it.
- Use the backend plan's proposed names only as proposals until implemented;
  do not document flags or schema values that the current code rejects.
- Pin sources, SDKs, ABI/protocol versions, and patch hashes. Put dependency
  fixes in reproducible builders, not only in generated `.cache` source trees.
- Query capabilities inside the guest for the selected runtime. Host Vulkan
  version strings, extension names alone, or upstream conformance are not
  enough to qualify a virtualized path. Check feature bits and limits too.
- No silent renderer fallback during comparisons. Log what actually loaded.
- Prove loaded libraries from the dynamic loader, not from configuration. A
  renderer log line such as "using explicit Vulkan library", an identity file,
  or the path passed to `dlopen` is not proof: macOS dyld resolves by file
  name through `DYLD_LIBRARY_PATH`, so an earlier directory silently wins.
  Record a `DYLD_PRINT_LIBRARIES=1` trace (or `VK_LOADER_DEBUG=driver`) and
  check the Vulkan driver and its dependencies against the pinned paths. Never
  put `/opt/homebrew/lib` ahead of Limen's pinned directories; the host has a
  Homebrew MoltenVK ICD in `/opt/homebrew/etc/vulkan/icd.d`, so always set
  `VK_DRIVER_FILES` to exactly one manifest. Device names do not identify the
  driver (MoltenVK and KosmicKrisp both report "Apple M5 Max"); use
  `driverID`/`driverName`.
- A test harness is part of the result.
- Keep renderer failures visible and separate from game exit codes. The
  isolated worker contract does not prove live-game recovery is complete.

## Protect the player's state

- Preserve unrelated worktree changes. Use `rg` for discovery and
  `apply_patch` for edits; avoid destructive resets and blanket cleanup.
- Never use `--fresh` on an existing game or Linux-shell disk without explicit
  permission to discard its state. Prefer a separately named clone.
- Do not mount, repair, or write a disk while its VM is running. A read-only
  inspection of a live image may be stale; do not treat it as a final log.
- Prefer normal game exit and guest shutdown.
- Keep saves and prefix state separate from backend-specific shader caches.
  Never change translators in the player's only prefix for an A/B
  experiment.
- For a documentation-only request, do not launch VMs, rebuild runtimes, or
  change implementation code as an incidental cleanup.
- For experiments, boot a disposable disk under `build/results/<name>/`, for
  example one extracted from a runtime `guest-seed/runtime-root.ext4.tar.zst`.
  In the guest image `/sbin` is a symlink to `/usr/sbin`, so edit files with
  `debugfs` in their real directory. Run `e2fsck -fn` before booting an edited
  image.
- Keep only a disk an open diagnosis still needs, or one quarantined after a
  failed filesystem check, and record why in `build/results/retention.json`
  with an `until` date at most 7 days out. `tools/results_retention.py
  --delete` removes every large artefact (disk images,
  apitrace/GPU/Instruments recordings) that file doesn't claim, and whole
  unclaimed run directories older than 3 days. The task queue runs it between
  tasks, and kept items have a 60 GiB budget. Keep one canonical trace per
  investigation and delete GPU captures once the report has what it needs.
  Check `df -h /System/Volumes/Data` first, and do not start a VM with less
  than 100 GiB free. APFS clones make `du` overcount, so check free space with
  `df`.

## Verification that matches the claim

- Successful Present calls, fences, checksums from an intermediate image, and
  process exit zero do not prove that the player saw a correct game frame.
- Test clear-only presentation without staging copies/readbacks that hide
  deferred-clear bugs. Keep diagnostic variants explicitly labeled.
- Check screenshots and actual input/resize behavior before timing a path.
  Inspect source and displayed output at the same stage when diagnosing
  corruption; do not assume persistence alone identifies the faulty layer.
- A splash/menu is not sustained gameplay. CPU software rendering is a
  diagnostic control, never a winning hardware-performance result.
- Record runtime differences in A/B results. Do not compare the retired
  x86-64-Wine Neptune smoke with Proton gameplay as though that isolated the
  graphics backend.
- Use existing tests before building new verification infrastructure. For
  Rust changes use targeted tests, then `cargo fmt --check`,
  `cargo clippy --workspace --all-targets -- -D warnings`, and
  `cargo test --workspace` as appropriate. For docs, check links and diffs;
  a VM boot is not a documentation test.
