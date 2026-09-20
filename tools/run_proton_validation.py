#!/usr/bin/env python3
"""Run an explicitly selected Proton graphics profile on owned, bounded VM clones."""

from __future__ import annotations

import argparse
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


def run_one(arguments, result_dir: Path, disk: Path, cache: str, bundle_id: str) -> int:
    log = result_dir / f"{cache}.log"
    host_log = result_dir / f"{cache}-host.log"
    pidfile = result_dir / f"{cache}.pid"
    sample_path = result_dir / f"{cache}-resources.tsv"
    process_path = result_dir / f"{cache}-processes.tsv"
    vmm = ROOT / "target/release/asterion-vmm"
    renderer = ROOT / "build/upstream/virglrenderer/build-asterion"
    ensure_vmm_signed(vmm)
    mode = arguments.mode
    command_line = (
        "console=ttyAMA0 loglevel=3 root=/dev/vda rootfstype=ext4 rw "
        "init=/sbin/asterion-runtime-init arm64.nosve arm64.nosme "
        f"asterion.proton_{mode}=1"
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
        str(ROOT / "build/boot/linux-6.18.52-4k/Image"),
        "--initrd",
        str(ROOT / "build/boot/alpine-3.24.2/initramfs-asterion"),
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
    env["VIRGL_VULKAN_LIBRARY"] = str(
        ROOT / "build/runtime/moltenvk/libMoltenVK.dylib"
    )
    env["RENDER_SERVER_EXEC_PATH"] = str(renderer / "server/virgl_render_server")
    env["DYLD_LIBRARY_PATH"] = ":".join(
        [
            str(ROOT / "build/runtime/angle/lib"),
            str(ROOT / "build/runtime/epoxy-angle/lib"),
            str(ROOT / "build/runtime/moltenvk"),
            str(renderer / "src"),
            "/opt/homebrew/opt/libslirp/lib",
            "/opt/homebrew/opt/glib/lib",
            "/opt/homebrew/opt/gettext/lib",
            "/opt/homebrew/lib",
        ]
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
    required = [
        "ASTERION_RUNTIME_ARCH:aarch64",
        "ASTERION_NTSYNC_OK",
        "ASTERION_X11_READY:1",
        "ASTERION_PROTON_DXVK_ABI:arm64ec-chpe",
        "ASTERION_RUNTIME_ROOT_READONLY",
        "completion: workload completed and guest powered off",
    ]
    if arguments.mode == "smoke":
        required.append("pixels=4096 hash=08e6fc36af9ca325")
        if not arguments.graphics_debug:
            required.append("ASTERION_PROTON_D3D11_OK")
    if arguments.mode == "window":
        required.append(
            "ASTERION_WINDOW_BENCHMARK_OK:frames=600"
            if arguments.window_benchmark
            else "ASTERION_WINDOW_OK:frames=180"
        )
        if not arguments.graphics_debug:
            required.append("ASTERION_PROTON_WINDOW_OK")
    missing = [marker for marker in required if marker not in text]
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
                "--cache-state",
                cache,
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
        "--mode", choices=("smoke", "benchmark", "window"), required=True
    )
    parser.add_argument(
        "--dxvk-compat",
        action="store_true",
        help="Explicitly use experimental ARM64EC DXVK 2.6.2; official bundled DLLs remain unchanged",
    )
    parser.add_argument("--graphics-debug", action="store_true")
    parser.add_argument(
        "--window-benchmark",
        action="store_true",
        help="Run the real window path for 600 steady-state presented frames; requires --mode window",
    )
    parser.add_argument("--result-dir", type=Path)
    parser.add_argument(
        "--drawable-count",
        type=int,
        choices=(2, 3),
        help="CAMetalLayer drawable pool size for window-mode A/B measurements",
    )
    args = parser.parse_args()
    if args.window_benchmark and args.mode != "window":
        parser.error("--window-benchmark requires --mode window")
    if args.window_benchmark and args.dxvk_compat:
        parser.error("--window-benchmark currently validates the official Proton-bundled DXVK path only")
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
    directory = (
        args.result_dir or ROOT / "build/results" / f"proton-{args.mode}-{stamp}"
    )
    directory = directory.resolve()
    directory.mkdir(parents=True, exist_ok=False)
    paths = [
        "build/guest/runtime-root.ext4",
        "build/boot/linux-6.18.52-4k/Image",
        "build/boot/alpine-3.24.2/initramfs-asterion",
        "target/release/asterion-vmm",
        "build/runtime/moltenvk/libMoltenVK.dylib",
        "build/runtime/angle/lib/EGL.framework/Versions/A/EGL",
        "build/runtime/angle/lib/GLESv2.framework/Versions/A/GLESv2",
        "build/runtime/epoxy-angle/lib/libepoxy.0.dylib",
        "build/upstream/virglrenderer/build-asterion/src/libvirglrenderer.1.dylib",
        "build/upstream/virglrenderer/build-asterion/server/virgl_render_server",
        "build/runtime/proton-arm64/build.lock",
        "build/runtime/proton-arm64/artifacts.lock",
        "build/runtime/dxvk-compat/artifacts.sha256",
    ]
    hashes = {path: sha256(ROOT / path) for path in paths}
    identity = json.dumps(hashes, sort_keys=True).encode()
    bundle = "sha256-" + hashlib.sha256(identity).hexdigest()
    metadata = {
        "bundle": bundle,
        "artifacts": hashes,
        "dxvk_variant": "2.6.2-compat" if args.dxvk_compat else "proton-bundled",
        "macos": checked(["sw_vers"]),
        "machine": checked(["uname", "-m"]),
        "host_build": "release-with-symbols",
        "cpus": 4,
        "memory_mib": 4096,
        "cpu_policy": ["arm64.nosve", "arm64.nosme"],
        "graphics_debug": args.graphics_debug,
        "window_benchmark": args.window_benchmark,
        "drawable_count": args.drawable_count or 3,
        "cpu_sampling": "ps pcpu sampled about once per second; OS-decayed percentage, not a per-interval energy measurement",
        "memory_sampling": "sum of VMM and descendant RSS; shared physical pages may be counted more than once",
        "sample_scope": "VM boot, workload, and clean shutdown; not workload-only CPU averages",
        "cold_scope": "fresh guest prefix/cache disk; host file and driver caches are not forcibly purged",
        "warm_scope": "same writable guest disk and runtime after clean cold shutdown",
    }
    (directory / "inputs.json").write_text(
        json.dumps(metadata, indent=2, sort_keys=True) + "\n"
    )
    disk = directory / "runtime.ext4"
    subprocess.run(
        ["cp", "-c", str(ROOT / "build/guest/runtime-root.ext4"), str(disk)],
        check=True,
        timeout=30,
    )
    for cache in ["cold", "warm"] if (args.mode == "benchmark" or args.window_benchmark) else ["cold"]:
        status = run_one(args, directory, disk, cache, bundle)
        if status:
            print(f"validation failed: {directory}", file=sys.stderr)
            return status
    print(f"validated results: {directory}")
    return 0


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, lambda _sig, _frame: sys.exit(143))
    raise SystemExit(main())
