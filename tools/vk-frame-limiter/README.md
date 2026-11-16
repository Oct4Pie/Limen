# Game frame limiter

`layer.c` is a game-only implicit Vulkan layer for native Vulkan and OpenGL
on Zink, including WineD3D. DXVK and vkd3d instances bypass pacing and keep
their translator limiters. This does not cover GL on VirGL/llvmpipe, DXMT,
or an x86 Linux Vulkan loader in the optional Linux Games provider. That
provider needs matching x86 guest layers; an ARM64 `.so` cannot load into it.

Build the small component (not a runtime image):

```sh
sh tools/vk-frame-limiter/build.sh /absolute/output/directory
```

The immutable AArch64 steamrt4 SDK matches the Proton builder. It supplies
the compiler, Vulkan headers and libc. The build runs arithmetic and mocked
dispatch tests, checks the ELF machine/dependencies, and records the SDK,
source hashes, header notice, package versions and output hashes.

Runtime assembly installs the library, manifest and shell policy together
under `/opt/limen/frame-limiter`, within the existing refresh allowlist and
Steam's read-only container bind. It does **not** install a manifest into
the loader's standard search directories. Both a game-only search path and
`LIMEN_FRAME_LIMITER_ENABLE=1` are required. `proton-run` and the native Linux
compatibility tools source the policy after resolving the title's settings;
the desktop and Steam never source it.

`LIMEN_VK_FRAME_RATE` overrides the Vulkan/Zink limit (0 disables it).
`LIMEN_FRAME_LIMITER_DISABLE` suppresses activation. A player's MangoHud
`MANGOHUD_FPS_LIMIT`/`MANGOHUD_CONFIG` `fps_limit`, or `STRANGLE_FPS`, including
zero, suppresses Limen's defaults across APIs. Player `DXVK_CONFIG` keys and
`VKD3D_FRAME_RATE` continue to win for their own translators.

Pacing uses absolute monotonic deadlines, sleeping **after** Present so a
finished frame isn't held before display. Each swapchain keeps its own
deadline; a batch sleeps only once. Late frames reset the cadence instead
of paying back missed frames. Maps and pacers are locked; independent devices
can pace concurrently. All present arguments/results pass through unchanged;
errors don't consume a pacing slot. No busy wait, present-mode rewrite, GPU
readback, telemetry or driver patch is involved.

The first frame is unpaced. This is a frequency cap, not display phase locking
or a guarantee of lower input latency. Driver/compositor backpressure can
still produce a lower delivered rate. Use `LIMEN_DISPLAY_REPORT` and guest
screenshots for live qualification; the CPU fixtures cannot prove presentation.
