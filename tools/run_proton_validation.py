#!/usr/bin/env python3
"""Run an explicitly selected Proton graphics profile on owned, bounded VM clones."""

from __future__ import annotations

import argparse
from dataclasses import dataclass
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[1]
TOOLS = Path(__file__).resolve().parent
if str(TOOLS) not in sys.path:
    sys.path.insert(0, str(TOOLS))

from graphics_backends import (  # noqa: E402
    configure_host_vulkan_environment,
    host_vulkan_identity,
    required_host_vulkan_artifacts,
    verify_host_vulkan_lane,
)


@dataclass(frozen=True)
class ValidationBackend:
    name: str
    graphics_profile: str
    host_vulkan_lane: str
    measurement_backend: str
    translator: str
    abi_marker: str
    execution_path: str
    supported_modes: tuple[str, ...] = ("smoke", "benchmark", "window", "ordering")
    extra_markers: tuple[str, ...] = ()
    fex_gpr_tso: str = "hardware"
    dxmt: bool = False
    wined3d: bool = False


VALIDATION_BACKENDS = {
    "dxvk-moltenvk": ValidationBackend(
        name="dxvk-moltenvk",
        graphics_profile="dxvk-moltenvk",
        host_vulkan_lane="moltenvk",
        measurement_backend="venus-molten-vk",
        translator="dxvk",
        abi_marker="ASTERION_PROTON_DXVK_ABI:arm64ec-chpe",
        execution_path="ASTERION_EXECUTION_PATH:proton-native-aarch64-wine-arm64ec-dxvk",
    ),
    "dxvk-kosmickrisp": ValidationBackend(
        name="dxvk-kosmickrisp",
        graphics_profile="dxvk-kosmickrisp",
        host_vulkan_lane="kosmickrisp",
        measurement_backend="venus-kosmickrisp",
        translator="dxvk",
        abi_marker="ASTERION_PROTON_DXVK_ABI:arm64ec-chpe",
        execution_path="ASTERION_EXECUTION_PATH:proton-native-aarch64-wine-arm64ec-dxvk",
    ),
    "dxvk-lavapipe": ValidationBackend(
        name="dxvk-lavapipe",
        graphics_profile="vulkan-software",
        host_vulkan_lane="moltenvk",
        measurement_backend="lavapipe",
        translator="dxvk",
        abi_marker="ASTERION_PROTON_DXVK_ABI:arm64ec-chpe",
        execution_path="ASTERION_EXECUTION_PATH:proton-native-aarch64-wine-arm64ec-dxvk-lavapipe",
        # This establishes a CPU diagnostic control. It deliberately cannot
        # emit benchmark/window data that a result reader could mistake for a
        # hardware comparison.
        supported_modes=("smoke",),
        extra_markers=("ASTERION_VULKAN_SOFTWARE_DEVICE:",),
        # Lavapipe is an explicitly CPU-bound control.  FEX consequently
        # reports software TSO on this path; requiring hardware TSO here
        # would reject a correctly configured diagnostic run.
        fex_gpr_tso="software",
    ),
    "dxmt": ValidationBackend(
        name="dxmt",
        graphics_profile="dxmt",
        host_vulkan_lane="moltenvk",
        measurement_backend="neptune-dxmt",
        translator="dxmt",
        abi_marker="ASTERION_PROTON_DXMT_ABI:arm64ec-chpe",
        execution_path="ASTERION_EXECUTION_PATH:proton-native-aarch64-wine-arm64ec-neptune-dxmt",
        extra_markers=("ASTERION_DXMT_PREFIX_READY:arm64ec-neptune",),
        dxmt=True,
    ),
    "wined3d-gl": ValidationBackend(
        name="wined3d-gl",
        graphics_profile="wined3d-gl",
        host_vulkan_lane="moltenvk",
        measurement_backend="virgl-angle",
        translator="wined3d",
        abi_marker="ASTERION_PROTON_WINED3D_ABI:aarch64-wine-builtin",
        execution_path="ASTERION_EXECUTION_PATH:proton-native-aarch64-wine-wined3d-virgl-angle",
        supported_modes=("window",),
        extra_markers=("ASTERION_WINED3D_LOADED",),
        wined3d=True,
    ),
    "wined3d-llvmpipe": ValidationBackend(
        name="wined3d-llvmpipe",
        graphics_profile="wined3d-llvmpipe",
        host_vulkan_lane="moltenvk",
        measurement_backend="llvmpipe",
        translator="wined3d",
        abi_marker="ASTERION_PROTON_WINED3D_ABI:aarch64-wine-builtin",
        execution_path="ASTERION_EXECUTION_PATH:proton-native-aarch64-wine-wined3d-llvmpipe",
        # LLVMpipe is a CPU diagnostic control. It can establish that the
        # selected WineD3D path loads and draws, but never a hardware result.
        supported_modes=("smoke",),
        extra_markers=("ASTERION_WINED3D_LOADED",),
        fex_gpr_tso="software",
        wined3d=True,
    ),
}


@dataclass(frozen=True)
class HostLaunchArtifacts:
    """Immutable artifacts used by one validation launch.

    A normal validation run uses the development build tree.  A bundle run
    instead uses the exact files signed into ``Asterion.app``.  Keeping this
    data together prevents a seemingly bundled test from accidentally taking
    its VMM, render server, or Vulkan driver from the checkout.
    """

    label: str
    vmm: Path
    renderer: Path
    kernel: Path
    initrd: Path
    seed_disk: Path
    frameworks: Path
    bundle: Path | None = None

    def vulkan_library(self, lane: str) -> Path:
        names = {
            "moltenvk": "libMoltenVK.dylib",
            "kosmickrisp": "libvulkan_kosmickrisp.dylib",
        }
        try:
            return self.frameworks / names[lane]
        except KeyError as error:
            raise ValueError(f"unsupported bundled host Vulkan lane: {lane}") from error

    @property
    def dxmt_library(self) -> Path:
        return self.frameworks / "libdxmt-native.dylib"


def development_runtime_paths(runtime_variant: str) -> tuple[Path, Path]:
    """Return the sealed developer disk and Venus artifacts for one variant.

    A candidate must never borrow the baseline's guest Vulkan library after its
    disk has been selected.  The host-side driver remains a separately recorded
    choice in ``ValidationBackend``; this pair identifies only the guest lane.
    """

    variants = {
        "baseline": (
            ROOT / "build/guest/runtime-dev.ext4",
            ROOT / "build/runtime/venus-guest",
        ),
        "mesa-26.2.3": (
            ROOT / "build/guest/mesa-26.2.3/runtime-dev.ext4",
            ROOT / "build/runtime/venus-guest-26.2.3",
        ),
    }
    try:
        return variants[runtime_variant]
    except KeyError as error:
        raise ValueError(f"unsupported development runtime variant: {runtime_variant}") from error


def development_host_artifacts(runtime_variant: str = "baseline") -> HostLaunchArtifacts:
    """Return the explicitly pinned development-tree launch layout."""

    seed_disk, _venus_runtime = development_runtime_paths(runtime_variant)

    return HostLaunchArtifacts(
        label=f"development-tree:{runtime_variant}",
        vmm=ROOT / "target/release/asterion-vmm",
        renderer=ROOT / "build/upstream/virglrenderer/build-asterion/server/virgl_render_server",
        kernel=ROOT / "build/boot/linux-6.18.52-4k/Image",
        initrd=ROOT / "build/boot/alpine-3.24.2/initramfs-asterion",
        seed_disk=seed_disk,
        frameworks=ROOT / "build/runtime",
    )


def bundled_host_artifacts(bundle: Path) -> HostLaunchArtifacts:
    """Resolve the fixed standard layout of a signed Asterion.app bundle."""

    bundle = bundle.resolve()
    contents = bundle / "Contents"
    artifacts = HostLaunchArtifacts(
        label="application-bundle",
        vmm=contents / "MacOS/asterion-vmm",
        renderer=contents / "MacOS/virgl_render_server",
        kernel=contents / "Resources/runtime/kernel/Image",
        initrd=contents / "Resources/runtime/initrd/initramfs-asterion",
        seed_disk=contents / "Resources/runtime/guest-seed/runtime-root.ext4",
        frameworks=contents / "Frameworks",
        bundle=bundle,
    )
    required = [
        artifacts.vmm,
        artifacts.renderer,
        artifacts.kernel,
        artifacts.initrd,
        artifacts.seed_disk,
        artifacts.vulkan_library("moltenvk"),
        artifacts.vulkan_library("kosmickrisp"),
        artifacts.dxmt_library,
    ]
    missing = [str(path) for path in required if not path.is_file()]
    if missing:
        raise FileNotFoundError(
            "incomplete Asterion.app bundle (missing launch artifacts):\n  "
            + "\n  ".join(missing)
        )
    return artifacts


def validation_backend(name: str) -> ValidationBackend:
    return VALIDATION_BACKENDS[name]

HOST_FAILURE_PATTERNS = {
    "host:renderer-fence-timeout": re.compile(r"renderer fence \d+ timed out"),
    "host:neptune-dispatch-error": re.compile(r"npt: dispatch error"),
    "host:map-blob-failure": re.compile(r"(?:MAP_BLOB|map blob).*failed", re.IGNORECASE),
    "host:fatal-renderer-worker": re.compile(r"fatal ring command stream error; terminating worker"),
}


def host_failure_markers(text: str) -> list[str]:
    return [name for name, pattern in HOST_FAILURE_PATTERNS.items() if pattern.search(text)]


def dxmt_wsi_pixmap_count(text: str) -> int | None:
    matches = re.findall(r"ASTERION_DXMT_WSI_READY:pixmaps=(\d+)", text)
    return int(matches[-1]) if matches else None


def checked(command: list[str], **kwargs) -> str:
    return subprocess.check_output(command, text=True, timeout=30, **kwargs).strip()


def ensure_vmm_signed(path: Path) -> None:
    subprocess.run([
        "codesign",
        "--force",
        "--sign",
        "-",
        "--entitlements",
        str(ROOT / "config/asterion-vmm.entitlements"),
        str(path),
    ], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def verify_bundle_signature(bundle: Path) -> None:
    """Refuse an altered app before asking its code to start a VM."""

    subprocess.run(
        ["codesign", "--verify", "--deep", "--strict", "--verbose=2", str(bundle)],
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )


def sha256(path: Path) -> str:
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def sample_host(
    pid: int, elapsed: float, samples, processes, seen: set[tuple[int, str]]
) -> None:
    output = checked(["ps", "-axo", "pid=,ppid=,pcpu=,rss=,comm="])
    rows = {}
    for line in output.splitlines():
        parts = line.strip().split(None, 4)
        if len(parts) == 5:
            rows[int(parts[0])] = (
                int(parts[1]),
                float(parts[2]),
                int(parts[3]),
                parts[4],
            )
    if pid not in rows:
        return
    owned = {pid}
    while True:
        expanded = owned | {key for key, value in rows.items() if value[0] in owned}
        if expanded == owned:
            break
        owned = expanded
    vmm_cpu = rows[pid][1]
    renderer_cpu = sum(rows[key][1] for key in owned - {pid})
    resident = sum(rows[key][2] * 1024 for key in owned)
    memory = checked(["/usr/bin/memory_pressure", "-Q"], stderr=subprocess.DEVNULL)
    match = re.search(r"System-wide memory free percentage:\s*(\d+)%", memory)
    available = match[1] if match else "-"
    samples.write(
        f"{elapsed * 1000:.3f}\t{vmm_cpu}\t{renderer_cpu}\t{resident}\t{available}\t-\n"
    )
    samples.flush()
    for key in sorted(owned):
        path = rows[key][3]
        if (key, path) in seen:
            continue
        seen.add((key, path))
        kind = checked(["file", "-b", path]) if Path(path).is_file() else "unavailable"
        processes.write(f"{key}\t{path}\t{kind}\n")
        processes.flush()
        if "Mach-O" in kind and (
            "x86_64" in kind or "universal" in kind or "Intel" in kind
        ):
            raise RuntimeError(f"non-ARM64 host artifact: {path}: {kind}")


def bundle_processes_seen(process_path: Path, artifacts: HostLaunchArtifacts) -> list[str]:
    """Return bundled executable paths absent from a live owned-process trace."""

    if artifacts.bundle is None:
        return []
    observed = {
        row.split("\t", 2)[1]
        for row in process_path.read_text(errors="replace").splitlines()
        if len(row.split("\t", 2)) == 3
    }
    return [
        str(path)
        for path in (artifacts.vmm, artifacts.renderer)
        if str(path) not in observed
    ]


def run_one(
    arguments,
    result_dir: Path,
    disk: Path,
    cache: str,
    bundle_id: str,
    configuration_id: str,
    host: HostLaunchArtifacts,
) -> int:
    log = result_dir / f"{cache}.log"
    host_log = result_dir / f"{cache}-host.log"
    pidfile = result_dir / f"{cache}.pid"
    sample_path = result_dir / f"{cache}-resources.tsv"
    process_path = result_dir / f"{cache}-processes.tsv"
    vmm = host.vmm
    if host.bundle is None:
        ensure_vmm_signed(vmm)
    mode = arguments.mode
    boot_mode = (
        "d3d9smoke"
        if arguments.legacy_d3d9
        else "smoke32"
        if arguments.workload_abi == "i386"
        else mode
    )
    backend = validation_backend(arguments.backend)
    command_line = (
        "console=ttyAMA0 loglevel=3 root=/dev/vda rootfstype=ext4 rw "
        "init=/sbin/asterion-runtime-init arm64.nosve arm64.nosme"
    )
    # The immutable user seed deliberately excludes developer workloads. A
    # bundle launch audit therefore proves the bundled host process tree with
    # the guest desktop, rather than knowingly failing on a missing test EXE.
    command_line += (
        " asterion.linux_shell=1 asterion.linux_shell_test=1"
        if arguments.host_launch_audit
        else f" asterion.proton_{boot_mode}=1"
    )
    command_line += (
        f" asterion.graphics_profile={backend.graphics_profile}"
        f" asterion.vulkan_lane={backend.host_vulkan_lane}"
        " asterion.vulkan_lane_qualified=1"
        " asterion.require_ntsync=1"
        f" asterion.fex_cache={arguments.fex_cache_mode}"
        f" asterion.cache_key={configuration_id.removeprefix('sha256-')}"
    )
    if arguments.dxvk_compat:
        command_line += " asterion.dxvk_compat=1"
    if arguments.graphics_debug:
        command_line += " asterion.graphics_debug=1"
    if arguments.window_benchmark:
        command_line += " asterion.window_benchmark=1"
    command = [
        str(vmm),
        "hvf-boot",
        "--kernel",
        str(host.kernel),
        "--initrd",
        str(host.initrd),
        "--disk",
        str(disk),
        "--gpu",
        "--graphics",
        "--cpus",
        "4",
        "--memory-mib",
        "4096",
        "--command-line",
        command_line,
        "--success-marker",
        "ASTERION_RUNTIME_COMPLETE",
        "--wait-for-poweroff",
    ]
    if mode == "window":
        command.extend(["--display", "--input"])
    env = dict(os.environ)
    env["RENDER_SERVER_EXEC_PATH"] = str(host.renderer)
    if host.bundle is None:
        renderer = ROOT / "build/upstream/virglrenderer/build-asterion"
        env["DYLD_LIBRARY_PATH"] = ":".join(
            [
                str(ROOT / "build/runtime/angle/lib"),
                str(ROOT / "build/runtime/epoxy-angle/lib"),
                str(renderer / "src"),
                "/opt/homebrew/opt/libslirp/lib",
                "/opt/homebrew/opt/glib/lib",
                "/opt/homebrew/opt/gettext/lib",
                "/opt/homebrew/lib",
            ]
        )
        configure_host_vulkan_environment(env, ROOT, backend.host_vulkan_lane)
    else:
        # This mirrors the app controller: direct driver selection and the
        # signed bundle's rpaths, never a loader or library from the checkout.
        env["VIRGL_VULKAN_LIBRARY"] = str(host.vulkan_library(backend.host_vulkan_lane))
        env.pop("VK_ICD_FILENAMES", None)
        env.pop("VK_DRIVER_FILES", None)
        inherited = [
            entry
            for entry in env.get("DYLD_LIBRARY_PATH", "").split(os.pathsep)
            if entry
        ]
        env["DYLD_LIBRARY_PATH"] = os.pathsep.join(
            dict.fromkeys([str(host.frameworks), *inherited])
        )
    if backend.dxmt:
        env["NPT_BACKEND"] = "dxmt"
        dxmt_library = (
            host.dxmt_library
            if host.bundle is not None
            else ROOT / "build/runtime/dxmt/lib/libdxmt-native.dylib"
        )
        env["NPT_D3D11_LIBRARY_PATH"] = str(dxmt_library)
        env["NPT_DXGI_LIBRARY_PATH"] = str(dxmt_library)
        env["DYLD_LIBRARY_PATH"] = ":".join(
            [str(dxmt_library.parent), env["DYLD_LIBRARY_PATH"]]
        )
    if arguments.graphics_debug:
        env["ASTERION_GRAPHICS_TRACE"] = "1"
    else:
        env.pop("ASTERION_GRAPHICS_TRACE", None)
    if arguments.window_benchmark:
        env["ASTERION_PRESENTATION_TRACE"] = "1"
    else:
        env.pop("ASTERION_PRESENTATION_TRACE", None)
    if arguments.drawable_count is not None:
        env["ASTERION_MAX_DRAWABLES"] = str(arguments.drawable_count)
    else:
        env.pop("ASTERION_MAX_DRAWABLES", None)
    started = time.monotonic()
    with sample_path.open("w") as samples, process_path.open("w") as processes:
        wrapper = subprocess.Popen(
            [
                sys.executable,
                str(ROOT / "tools/run_bounded.py"),
                "--timeout",
                "165",
                "--log",
                str(log),
                "--stderr-log",
                str(host_log),
                "--pid-file",
                str(pidfile),
                "--",
                *command,
            ],
            env=env,
        )
        try:
            next_sample = started
            seen: set[tuple[int, str]] = set()
            while wrapper.poll() is None:
                now = time.monotonic()
                if pidfile.exists() and now >= next_sample:
                    sample_host(
                        int(pidfile.read_text()),
                        now - started,
                        samples,
                        processes,
                        seen,
                    )
                    next_sample = time.monotonic() + 1
                time.sleep(0.05)
            status = wrapper.wait()
        finally:
            if wrapper.poll() is None:
                wrapper.terminate()
                wrapper.wait(timeout=10)
    text = log.read_text(errors="replace")
    if arguments.host_launch_audit:
        # This is deliberately narrower than a graphics or game qualification.
        # The immutable release seed excludes developer-only workloads, so the
        # check proves what macOS code actually launched and nothing about a
        # game's correctness or performance.
        missing = [
            marker
            for marker in (
                "ASTERION_RUNTIME_ARCH:aarch64",
                "ASTERION_LINUX_SHELL_READY",
                "ASTERION_LINUX_XTERM_OK",
                "ASTERION_RUNTIME_COMPLETE",
            )
            if marker not in text
        ]
        missing.extend(host_failure_markers(host_log.read_text(errors="replace")))
        missing.extend(
            f"host:bundled executable absent from process trace: {path}"
            for path in bundle_processes_seen(process_path, host)
        )
        if missing or not process_path.stat().st_size:
            print(
                f"{cache}: host launch audit missing: {missing}; see {log}",
                file=sys.stderr,
            )
            return 1
        print(
            f"{cache}: bundled ARM64 launch trace passed; "
            "this is not a graphics or game qualification"
        )
        return 0
    required = [
        "ASTERION_RUNTIME_ARCH:aarch64",
        "ASTERION_NTSYNC_OK",
        "ASTERION_WINE_SYNC_MODE:ntsync",
        "ASTERION_X11_READY:1",
        "ASTERION_RUNTIME_ROOT_READONLY",
        "completion: workload completed and guest powered off",
        f"ASTERION_GRAPHICS_PROFILE:{backend.graphics_profile}",
        (
            "ASTERION_PROTON_DXVK_D3D9_I386_ABI:i386-pe"
            if arguments.legacy_d3d9
            else "ASTERION_PROTON_DXVK_I386_ABI:i386-pe"
            if arguments.workload_abi == "i386"
            else backend.abi_marker
        ),
        (
            "ASTERION_EXECUTION_PATH:proton-native-aarch64-wine-wow64-fex-i386-dxvk"
            if arguments.workload_abi == "i386"
            else backend.execution_path
        ),
        *backend.extra_markers,
    ]
    # The ordering litmus establishes the guest-visible x86 memory rule under
    # the strategy actually selected by FEX.
    required.append(
        "ASTERION_FEX_GPR_TSO:"
        if arguments.mode == "ordering"
        else f"ASTERION_FEX_GPR_TSO:{arguments.expect_fex_gpr_tso or backend.fex_gpr_tso}"
    )
    required.append(
        "ASTERION_FEX_CACHE:disabled"
        if arguments.fex_cache_mode == "disabled"
        else "ASTERION_FEX_CACHE:ephemeral-bounded:size_mib=256:"
    )
    if backend.dxmt and arguments.mode == "window":
        required.append("ASTERION_DXMT_WSI_PRESENTED:1")
    if arguments.mode == "smoke":
        required.append("pixels=4096 hash=08e6fc36af9ca325")
        if arguments.workload_abi == "i386":
            required.extend(
                [
                    "ASTERION_PROTON_WORKLOAD_ABI:i386",
                    (
                        "ASTERION_PROTON_D3D9_I386_OK"
                        if arguments.legacy_d3d9
                        else "ASTERION_PROTON_D3D11_I386_OK"
                    ),
                ]
            )
        if not arguments.graphics_debug:
            if arguments.workload_abi != "i386":
                required.append("ASTERION_PROTON_D3D11_OK")
    if arguments.mode == "ordering":
        required.append("ASTERION_FEX_ORDERING_OK:iterations=")
    if arguments.mode == "window":
        required.append(
            "ASTERION_WINDOW_BENCHMARK_OK:frames=600"
            if arguments.window_benchmark
            else "ASTERION_WINDOW_OK:frames=180"
        )
        if not arguments.graphics_debug:
            required.append("ASTERION_PROTON_WINDOW_OK")
    missing = [marker for marker in required if marker not in text]
    host_text = host_log.read_text(errors="replace")
    missing.extend(host_failure_markers(host_text))
    missing.extend(
        f"host:bundled executable absent from process trace: {path}"
        for path in bundle_processes_seen(process_path, host)
    )
    if backend.dxmt:
        if "loaded D3D11 library:" not in host_text or "libdxmt-native.dylib" not in host_text:
            missing.append("host:loaded D3D11 library: libdxmt-native.dylib")
        if "ASTERION_DXMT_WSI_FAILED:" in text:
            missing.append("guest:DXMT WSI reported failure")
        if arguments.mode == "window":
            pixmaps = dxmt_wsi_pixmap_count(text)
            if pixmaps is None or pixmaps < 3:
                missing.append("guest:DXMT imported fewer than three WSI pixmaps")
    if missing or not process_path.stat().st_size:
        status = status or 1
        print(f"{cache}: validation missing: {missing}; see {log}", file=sys.stderr)
    if arguments.mode == "benchmark" or arguments.window_benchmark:
        if arguments.window_benchmark:
            profile = "asterion-d3d11-window-benchmark"
            workload_marker = "ASTERION_WINDOW_BENCHMARK_OK:frames=600"
            proton_marker = "ASTERION_PROTON_WINDOW_OK"
        else:
            profile = (
                "asterion-d3d11-loop-compat"
                if arguments.dxvk_compat
                else "asterion-d3d11-loop"
            )
            workload_marker = "ASTERION_D3D11_LOOP_OK"
            proton_marker = "ASTERION_PROTON_BENCHMARK_OK"
        output = result_dir / f"{cache}.json"
        parsed = subprocess.run(
            [
                sys.executable,
                str(ROOT / "tools/measurement_from_log.py"),
                "--log",
                str(log),
                "--host-log",
                str(host_log),
                "--samples",
                str(sample_path),
                "--output",
                str(output),
                "--run-id",
                f"{result_dir.name}-{cache}",
                "--configuration-id",
                configuration_id,
                "--cache-state",
                cache,
                "--backend",
                backend.measurement_backend,
                "--translator",
                backend.translator,
                "--exit-status",
                str(status),
                "--profile-id",
                profile,
                "--runtime-bundle",
                bundle_id,
                "--workload-marker",
                workload_marker,
                "--proton-marker",
                proton_marker,
                *(["--presented-window"] if arguments.window_benchmark else []),
                "--power-note",
                "No privileged collector was run. See docs/POWER_MEASUREMENT.md.",
            ],
            check=False,
            timeout=20,
        )
        status = status or parsed.returncode
        summary = subprocess.run(
            [
                str(ROOT / "target/release/asterion"),
                "metrics",
                "summarize",
                str(output),
                "--json",
            ],
            capture_output=True,
            text=True,
            check=False,
            timeout=20,
        )
        (result_dir / f"{cache}-summary.json").write_text(summary.stdout)
        print(summary.stdout or summary.stderr)
        status = status or summary.returncode
    else:
        for line in text.splitlines():
            if line.startswith(
                (
                    "d3d11-smoke",
                    "ASTERION_WINDOW_",
                    "ASTERION_PROTON_D3D11",
                    "ASTERION_PROTON_WINDOW",
                    "completion:",
                )
            ):
                print(line)
    fsck = subprocess.run(
        [
            "/opt/homebrew/opt/e2fsprogs/sbin/e2fsck",
            "-fn",
            str(disk),
        ],
        capture_output=True,
        text=True,
        check=False,
        timeout=30,
    )
    (result_dir / f"{cache}-fsck.log").write_text(fsck.stdout + fsck.stderr)
    return status or fsck.returncode


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--mode", choices=("smoke", "benchmark", "window", "ordering"), required=True
    )
    parser.add_argument(
        "--backend",
        choices=tuple(VALIDATION_BACKENDS),
        default="dxvk-moltenvk",
        help="explicit guest/host graphics path to validate",
    )
    parser.add_argument(
        "--workload-abi",
        choices=("x86_64", "i386"),
        default="x86_64",
        help=(
            "Windows workload ABI to validate; i386 is a distinct native "
            "AArch64 Wine/WoW64/FEX smoke and never reuses x86-64 evidence"
        ),
    )
    parser.add_argument(
        "--legacy-d3d9",
        action="store_true",
        help=(
            "run the separate i386 D3D9 smoke; a development-only ABI probe, "
            "not a legacy-game support or performance claim"
        ),
    )
    parser.add_argument(
        "--dxvk-compat",
        action="store_true",
        help="Explicitly use experimental ARM64EC DXVK 2.6.2 instead of the patched Proton-bundled DLLs",
    )
    parser.add_argument("--graphics-debug", action="store_true")
    parser.add_argument(
        "--fex-cache-mode",
        choices=("disabled", "ephemeral-bounded"),
        default="disabled",
        help=(
            "FEX JIT-cache policy: disabled for reproducible runs, or a 256 MiB "
            "boot-local diagnostic cache that never survives a shutdown"
        ),
    )
    parser.add_argument(
        "--expect-fex-gpr-tso",
        choices=("hardware", "software"),
        help=(
            "assert FEX's reported GPR TSO strategy for this validation; this "
            "does not select a strategy or qualify hardware TSO"
        ),
    )
    parser.add_argument(
        "--window-benchmark",
        action="store_true",
        help="Run the real window path for 600 steady-state presented frames; requires --mode window",
    )
    parser.add_argument("--result-dir", type=Path)
    parser.add_argument(
        "--host-bundle",
        type=Path,
        metavar="ASTERION.APP",
        help=(
            "launch only the signed VMM, renderer, drivers, kernel, initrd, "
            "and immutable seed inside this Asterion.app bundle"
        ),
    )
    parser.add_argument(
        "--runtime-variant",
        choices=("baseline", "mesa-26.2.3"),
        default="baseline",
        help=(
            "sealed development guest runtime to validate; candidates stay "
            "separate from the baseline and are never a user-facing version choice"
        ),
    )
    parser.add_argument(
        "--host-launch-audit",
        action="store_true",
        help=(
            "prove the signed bundle launches only traced ARM64 host code; "
            "not a graphics or game qualification"
        ),
    )
    parser.add_argument(
        "--drawable-count",
        type=int,
        choices=(2, 3),
        help="CAMetalLayer drawable pool size for window-mode A/B measurements",
    )
    args = parser.parse_args()
    backend = validation_backend(args.backend)
    if args.host_launch_audit and args.host_bundle is None:
        parser.error("--host-launch-audit requires --host-bundle")
    if args.host_launch_audit and args.mode != "window":
        parser.error("--host-launch-audit requires --mode window to start the renderer")
    if args.host_bundle is not None and args.runtime_variant != "baseline":
        parser.error("--runtime-variant is only available for an explicit development-tree validation")
    if args.window_benchmark and args.mode != "window":
        parser.error("--window-benchmark requires --mode window")
    if args.window_benchmark and args.dxvk_compat:
        parser.error("--window-benchmark currently validates the patched Proton-bundled DXVK path only")
    if args.dxvk_compat and args.backend != "dxvk-moltenvk":
        parser.error("--dxvk-compat is qualified only with --backend dxvk-moltenvk")
    if args.workload_abi == "i386" and args.mode != "smoke":
        parser.error("--workload-abi i386 currently supports --mode smoke only")
    if args.workload_abi == "i386" and args.backend != "dxvk-moltenvk":
        parser.error("--workload-abi i386 is currently qualified only with --backend dxvk-moltenvk")
    if args.workload_abi == "i386" and args.dxvk_compat:
        parser.error("--workload-abi i386 cannot use the x86-64-only --dxvk-compat overlay")
    if args.legacy_d3d9 and args.workload_abi != "i386":
        parser.error("--legacy-d3d9 requires --workload-abi i386")
    if args.legacy_d3d9 and args.mode != "smoke":
        parser.error("--legacy-d3d9 currently supports --mode smoke only")
    if args.legacy_d3d9 and args.backend != "dxvk-moltenvk":
        parser.error("--legacy-d3d9 is currently qualified only with --backend dxvk-moltenvk")
    if args.legacy_d3d9 and args.dxvk_compat:
        parser.error("--legacy-d3d9 cannot use the x86-64-only --dxvk-compat overlay")
    if args.mode not in backend.supported_modes:
        parser.error(
            f"--backend {args.backend} does not support --mode {args.mode}; "
            f"supported modes: {', '.join(backend.supported_modes)}"
        )
    try:
        host = (
            bundled_host_artifacts(args.host_bundle)
            if args.host_bundle is not None
            else development_host_artifacts(args.runtime_variant)
        )
        if host.bundle is None:
            verify_host_vulkan_lane(ROOT, backend.host_vulkan_lane)
        else:
            verify_bundle_signature(host.bundle)
            if not host.vulkan_library(backend.host_vulkan_lane).is_file():
                raise FileNotFoundError(
                    f"missing bundled {backend.host_vulkan_lane} Vulkan library"
                )
    except (subprocess.CalledProcessError, FileNotFoundError, RuntimeError, ValueError, json.JSONDecodeError) as error:
        parser.error(f"host launch path is not usable: {error}")
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
    directory = (
        args.result_dir or ROOT / "build/results" / f"proton-{args.mode}-{stamp}"
    )
    directory = directory.resolve()
    directory.mkdir(parents=True, exist_ok=False)
    paths = [host.seed_disk, host.kernel, host.initrd, host.vmm, host.renderer]
    if host.bundle is None:
        _seed_disk, venus_runtime = development_runtime_paths(args.runtime_variant)
        paths.extend([
            ROOT / "build/runtime/angle/lib/EGL.framework/Versions/A/EGL",
            ROOT / "build/runtime/angle/lib/GLESv2.framework/Versions/A/GLESv2",
            ROOT / "build/runtime/epoxy-angle/lib/libepoxy.0.dylib",
            ROOT / "build/upstream/virglrenderer/build-asterion/src/libvirglrenderer.1.dylib",
            ROOT / "build/runtime/proton-arm64/build.lock",
            ROOT / "build/runtime/proton-arm64/artifacts.lock",
            venus_runtime / "lib/libvulkan_virtio.so",
            ROOT / "build/runtime/d3d11-smoke/ordering-smoke.exe",
            venus_runtime / "icd.d/virtio_icd.json",
            venus_runtime / "build.lock",
            venus_runtime / "artifacts.sha256",
        ])
        if args.workload_abi == "i386":
            paths.append(ROOT / "build/runtime/d3d11-smoke/d3d11-smoke-i386.exe")
        if args.legacy_d3d9:
            paths.append(ROOT / "build/runtime/d3d11-smoke/d3d9-smoke-i386.exe")
        paths.extend(required_host_vulkan_artifacts(ROOT, backend.host_vulkan_lane))
    else:
        paths.extend([
            host.frameworks / "EGL.framework/Versions/A/EGL",
            host.frameworks / "GLESv2.framework/Versions/A/GLESv2",
            host.frameworks / "libepoxy.0.dylib",
            host.vulkan_library(backend.host_vulkan_lane),
        ])
    if args.dxvk_compat:
        paths.append(ROOT / "build/runtime/dxvk-compat/artifacts.sha256")
    if backend.dxmt:
        if host.bundle is None:
            paths.extend([
                ROOT / "build/runtime/dxmt/lib/libdxmt-native.dylib",
                ROOT / "build/runtime/neptune-arm64ec/d3d11.dll",
                ROOT / "build/runtime/neptune-arm64ec/dxgi.dll",
                ROOT / "build/runtime/neptune-arm64ec/nptunix.dll",
                ROOT / "build/runtime/neptune-arm64ec/nptunix.so",
                ROOT / "build/runtime/neptune-arm64ec/build.lock",
                ROOT / "build/runtime/neptune-arm64ec/artifacts.sha256",
            ])
        else:
            paths.append(host.dxmt_library)
    missing = [str(path) for path in paths if not path.is_file()]
    if missing:
        parser.error("missing validation artifacts:\n  " + "\n  ".join(missing))
    unique_paths = list(dict.fromkeys(path.resolve() for path in paths))
    def identity_key(path: Path) -> str:
        try:
            return str(path.relative_to(ROOT.resolve()))
        except ValueError:
            return str(path)

    hashes = {identity_key(path): sha256(path) for path in unique_paths}
    identity = json.dumps(hashes, sort_keys=True).encode()
    bundle = "sha256-" + hashlib.sha256(identity).hexdigest()
    metadata = {
        "configuration_schema_version": 1,
        "bundle": bundle,
        "artifacts": hashes,
        "backend": args.backend,
        "workload_abi": args.workload_abi,
        "workload_api": "d3d9" if args.legacy_d3d9 else "d3d11",
        "guest_runtime_variant": args.runtime_variant,
        "graphics_profile": backend.graphics_profile,
        "measurement_backend": backend.measurement_backend,
        "translator": backend.translator,
        "host_vulkan_lane": (
            host_vulkan_identity(ROOT, backend.host_vulkan_lane)
            if host.bundle is None
            else {
                "lane": backend.host_vulkan_lane,
                "driver": backend.host_vulkan_lane,
                "library": {
                    "path": str(host.vulkan_library(backend.host_vulkan_lane)),
                    "sha256": sha256(host.vulkan_library(backend.host_vulkan_lane)),
                },
                "manifest": None,
                "artifacts": {},
            }
        ),
        "host_launch": {
            "source": host.label,
            "bundle": str(host.bundle) if host.bundle is not None else None,
            "bundle_signature_verified": host.bundle is not None,
            "vmm": str(host.vmm),
            "renderer": str(host.renderer),
        },
        "dxvk_variant": (
            "2.6.2-compat"
            if args.dxvk_compat
            else "proton-bundled"
            if backend.translator == "dxvk"
            else None
        ),
        "macos": checked(["sw_vers"]),
        "machine": checked(["uname", "-m"]),
        "host_build": "release-with-symbols",
        "cpus": 4,
        "memory_mib": 4096,
        "cpu_policy": ["arm64.nosve", "arm64.nosme"],
        "graphics_debug": args.graphics_debug,
        "mode": args.mode,
        "fex_cache_mode": args.fex_cache_mode,
        "expected_fex_gpr_tso": args.expect_fex_gpr_tso or backend.fex_gpr_tso,
        "window_benchmark": args.window_benchmark,
        "drawable_count": args.drawable_count or 3,
        "cpu_sampling": "ps pcpu sampled about once per second; OS-decayed percentage, not a per-interval energy measurement",
        "memory_sampling": "sum of VMM and descendant RSS; shared physical pages may be counted more than once",
        "sample_scope": "VM boot, workload, and clean shutdown; not workload-only CPU averages",
        "cold_scope": "fresh guest prefix/cache disk; FEX cache is disabled or boot-local as recorded; host file and driver caches are not forcibly purged",
        "warm_scope": "same writable guest disk and runtime after clean cold shutdown; the FEX cache does not persist",
    }
    # Cold and warm samples belong to this same resolved launch. Their cache
    # state is a measured condition, not a second graphics configuration.
    configuration_id = "sha256-" + hashlib.sha256(
        json.dumps(metadata, sort_keys=True, separators=(",", ":")).encode()
    ).hexdigest()
    metadata["configuration_id"] = configuration_id
    (directory / "inputs.json").write_text(
        json.dumps(metadata, indent=2, sort_keys=True) + "\n"
    )
    disk = directory / "runtime.ext4"
    subprocess.run(
        ["cp", "-c", str(host.seed_disk), str(disk)],
        check=True,
        timeout=30,
    )
    for cache in ["cold", "warm"] if (args.mode == "benchmark" or args.window_benchmark) else ["cold"]:
        status = run_one(args, directory, disk, cache, bundle, configuration_id, host)
        if status:
            print(f"validation failed: {directory}", file=sys.stderr)
            return status
    print(f"validated results: {directory}")
    return 0


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, lambda _sig, _frame: sys.exit(143))
    raise SystemExit(main())
