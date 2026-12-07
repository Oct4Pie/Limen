# Pinned upstream workloads

`upstream_workloads.json` pins four benchmark sources. `import_upstream.py` fetches their exact commits into `build/upstream/gfxsuite`, verifies the commits and tracked source state, and records tree IDs, commit dates, license-file hashes and dependency pins. It runs no measurements. Builds use at most four jobs and keep a receipt with the command lines and executable hash. A checkout at a different pin is rejected, not reset. A tracked source change is accepted only when its full Git diff matches the hash-pinned build patch in the manifest; staged changes are rejected.

The imports keep their upstream license notices. Benchmark sources live outside the tracked tree, and none is relicensed as gfxsuite.

| Project | Pin | Purpose | License |
|---|---|---|---|
| [vkoverhead](https://github.com/zmike/vkoverhead/tree/c61ea2a1a4e7012f7b7320be96a7859bc881a597) | `c61ea2a1a4e7012f7b7320be96a7859bc881a597` (2026-10-23) | Vulkan CPU draw, descriptor and submit overhead | MIT |
| [Piglit](https://gitlab.freedesktop.org/mesa/piglit/-/tree/fb2884b0835a25a1bd53f1163858c653d8b1c06d) | `fb2884b0835a25a1bd53f1163858c653d8b1c06d` (2026-11-23) | `drawoverhead`, through guest Zink | MIT for `tests/perf/drawoverhead.c`; retain other file notices |
| [vkmark](https://github.com/vkmark/vkmark/tree/83a128d65b1adddfacb4fa2e555a7e90817a7266) | `83a128d65b1adddfacb4fa2e555a7e90817a7266` (2025-09-09) | Vulkan vertex, shading, texture and desktop scenes | LGPL-2.1-or-later, plus asset notices |
| [glmark2](https://github.com/glmark2/glmark2/tree/22c527cb0556f3a1ac4445aaa52cc532760928d5) | `22c527cb0556f3a1ac4445aaa52cc532760928d5` (2025-09-29) | OpenGL scenes through guest Zink | GPL-3.0-or-later, plus asset notices |

vkoverhead's [Mesa wrap](https://github.com/zmike/vkoverhead/blob/c61ea2a1a4e7012f7b7320be96a7859bc881a597/subprojects/mesa.wrap) pins Mesa `9444b9c2c5aa90a8167fc88599c941d68d7ae86e`. The importer checks that the wrap URL and revision match the manifest before importing it, and never substitutes Limen's patched Mesa tree.

At this pin, vkoverhead's Darwin `moltenvk-dir` branch initializes `inc_vk` as a single Meson IncludeDirs object and then appends to it as an array, which Meson 1.12 rejects at configure time. The build-only patch `upstream-patches/vkoverhead-darwin-build.patch` makes it a one-element array and defines the MoltenVK platform macros before any Vulkan header, so generated translation units don't see incomplete platform types. Its SHA-256 is `81b23c9fe7a388d688ecd19e1ffdfa8cfd9c660fd83ac1b98c5a134574955a03`. It changes no workload or shader logic. Fetch applies it; verify and build require its exact diff.

## Import and verify

From the repository root:

```sh
python3 tools/tests/gfxsuite/import_upstream.py list
python3 tools/tests/gfxsuite/import_upstream.py fetch
python3 tools/tests/gfxsuite/import_upstream.py verify
```

A project name limits an action, for example `fetch vkoverhead`. Fetching is a separate step so a measured run never downloads or rebuilds code. Per-project receipts are in `build/upstream/gfxsuite/receipts/`. `--cache-root` selects another cache; all generated checkouts, build outputs and installed scene assets remain under it.

## Build vkoverhead on the host

The pinned source has a `moltenvk-dir` Meson option. Its Darwin build needs the MoltenVK compatibility headers even when it runs on another Vulkan driver. Point it at an SDK directory containing `include/MoltenVK/vk_mvk_moltenvk.h`:

```sh
PATH="$PWD/build/toolchains/kosmickrisp-test/python/bin:$PATH" \
  python3 tools/tests/gfxsuite/import_upstream.py build vkoverhead \
  --meson "$PWD/build/toolchains/kosmickrisp-test/python/bin/meson" \
  --moltenvk-dir build/upstream/moltenvk-utm/MoltenVK --jobs 4
```

When the default Python lacks Mako or other Mesa generator dependencies, use the toolchain in `build/toolchains/kosmickrisp-test/python/bin` as above. Otherwise the importer uses `meson` from PATH, or `build/tools/meson/bin/meson` if present; `--meson /absolute/path/to/meson` overrides both. Meson fallback downloads are disabled, and a missing compiler, Python or pkg-config dependency fails the build; the importer installs no system packages. The build receipt records the SDK header hashes.

The expected executable is `build/upstream/gfxsuite/build/vkoverhead-c61ea2a1a4e7-darwin/vkoverhead`. The native CLI supports `-list`, `-test ID`, `-duration SECONDS`, `-csv` and `-nocolor`. Listing exits before Vulkan initialization. At this pin, representative IDs are:

| ID | Native case | Metric |
|---:|---|---|
| 0 | `draw` | 1000 operations/s |
| 8 | `draw_rp_begin_end_dynrender` | 1000 operations/s |
| 17 | `draw_vbo_change` | 1000 operations/s |
| 26 | `draw_1ubo_change` | 1000 operations/s |
| 48 | `descriptor_1ubo` | 1000 operations/s |

On Darwin the program opens `libvulkan.1.dylib`. Put the intended loader directory in `DYLD_LIBRARY_PATH`, give one absolute `VK_DRIVER_FILES`/`VK_ICD_FILENAMES` manifest, and capture `DYLD_PRINT_LIBRARIES=1` for provenance runs. Keep stdout, stderr, the driver library hash, the benchmark binary hash, the environment and the full command line. The source pin alone doesn't show which driver loaded.

Recheck IDs against `-list` after a pin update. Units depend on the category: draw and descriptor rates are thousands of operations per second, submit cases are operations per second, and a percentage is relative to the category's base case. Don't put these values in gfxsuite's millisecond columns or invert them into GPU frame time. One smoke run shows the workload executes; comparing speed needs repeated alternating runs with warm-up on a quiet machine.

## Linux guest recipes

The other three imports run in the Linux guest. Print the exact commands without starting a VM or build:

```sh
python3 tools/tests/gfxsuite/import_upstream.py plan piglit vkmark glmark2 --platform linux
```

In a guest checkout with sources imported and development dependencies installed, use `build PROJECT --jobs 4`. Piglit uses CMake/Ninja and builds only the `drawoverhead` target. Its recipe requires Waffle, OpenGL, X11 and Wayland development files. vkmark requires the Vulkan loader/headers, GLM, Assimp, XCB and Wayland development files. glmark2 requires OpenGL/EGL, libpng, libjpeg, X11 and Wayland development files. The scene builds install assets and window-system modules into the selected cache prefix, without a system-wide install.

The vkmark recipe enables XCB and Wayland and disables direct KMS; glmark2 builds `wayland-gl` and `x11-gl`. A headless or direct-display build measures something else and needs its own result identity. `--platform` can print another OS's plan, but the importer won't run a build for a different OS.

For a short workload, use the manifest's arguments: `drawoverhead -test 0 -duration 1 -nocolor`, `vkmark -b vertex:duration=3.0` or `glmark2-wayland -b build:duration=3.0`. Record the guest image and route, GL or Vulkan renderer, loaded libraries, window-system backend, resolution, presentation mode and scene arguments. For GL cases, select the Zink/Venus route explicitly and check which implementation loaded. The importer never starts or stops a VM.

CPU overhead rates and scene scores say nothing about rendering correctness. Judge a driver change with the in-tree deterministic validation and by looking at scene output. Record unsupported features and startup or build failures as such, never as zero throughput.

## Validation status

`verify` accepts the four imports, the nested Mesa pin and the plan paths, and rejects an extra tracked source edit. Host vkoverhead built with the Meson patch; its executable SHA-256 is `d29bd5d5d9d8dfbb504e6a154af1942c8944213005002ad1dd3e2d4ff76a49c9`.

On KosmicKrisp, IDs 0 (`draw`), 17 (`draw_vbo_change`) and 26 (`draw_1ubo_change`) ran with the loaded library verified. These runs show execution only; other work shared the machine. With the pinned MoltenVK, test 0 aborted during eager fragment-pipeline creation: the generated Metal source had invalid operands between a constant uint pointer and an unsigned integer, then `VK_ERROR_INITIALIZATION_FAILED`. There is no MoltenVK throughput result.

The guest recipes have not been built or run yet. The only changes to upstream sources are the pinned Meson include-list and platform-macro fixes above.
