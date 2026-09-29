# Working on Limen

## Read the right plan

- Read the relevant runtime document before changing its builder or launcher.
  Keep these documents consistent when behavior or status changes.
- Do not extend an obsolete runtime when the accepted plans have already
  selected its replacement.
- When current upstream behavior or ABI support is uncertain, check current
  primary sources.

## Talk to the person at the terminal

- Explain what you learned, what it means for their game, and what remains
  uncertain. Do not substitute file links or activity reports for conclusions.
- Use ordinary language, first person, and checkable claims.
- State important assumptions and tradeoffs before acting on them. Give the
  player a chance to redirect a long task with concise findings as you
  work.
- Separate an observation, a suspected cause, and a verified fix. A crash stack
  locates a failure; it does not by itself establish the triggering API misuse.
- Finish with what now works, what failed, and what was actually tested.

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
- Distinguish API translator (DXVK, DXMT, VKD3D-Proton, WineD3D), transport
  (Neptune, Venus, later gfxstream), host driver, and display/presentation path.
- A shorter path is not automatically faster or more compatible. No global
  winner without real-game measurements for the exact versions and machine.

## Current limits and implementation rules

- `scripts/run-proton-game` currently uses Proton/DXVK/Venus/MoltenVK. The
  Rust selector's backend choices are not yet wired into that launcher.
- Neptune/DXMT has an old offscreen x86-64-Wine smoke proof; it is not a
  supported runtime or a qualified windowed-game path. New Neptune work targets
  ARM64EC PE components in the native AArch64 Proton runtime and an AArch64
  `nptunix.so`. Do not retain or silently fall back to the old lane.
- Use the backend plan's proposed names only as proposals until implemented;
  do not document flags or schema values that the current code rejects.
- Pin sources, SDKs, ABI/protocol versions, and patch hashes. Put dependency
  fixes in reproducible builders, not only in generated `.cache` source trees.
- Query capabilities inside the guest for the selected runtime. Host Vulkan
  version strings, extension names alone, or upstream conformance are not
  enough to qualify a virtualized path. Check feature bits and limits too.
- No silent renderer fallback during comparisons. Log what actually loaded.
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
