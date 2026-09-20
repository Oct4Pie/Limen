#!/usr/bin/env python3
"""Boot Asterion's ARM64 Linux runtime into an interactive Xorg/xterm session."""

from __future__ import annotations

import argparse
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
CACHE = ROOT / "build"
E2FS = Path("/opt/homebrew/opt/e2fsprogs/sbin")
DEBUGFS = E2FS / "debugfs"
RESIZE2FS = E2FS / "resize2fs"
E2FSCK = E2FS / "e2fsck"

SOURCE_DISK = CACHE / "guest/runtime-root.ext4"
STATE_DIR = CACHE / "linux-shell"
DEFAULT_DISK = STATE_DIR / "runtime.ext4"
KERNEL = CACHE / "boot/linux-6.18.52-4k/Image"
INITRD = CACHE / "boot/alpine-3.24.2/initramfs-asterion"
VMM = ROOT / "target/release/asterion-vmm"
RENDERER = CACHE / "upstream/virglrenderer/build-asterion"
RENDER_SERVER = RENDERER / "server/virgl_render_server"
VIRGL_LIB = RENDERER / "src"
MOLTENVK = CACHE / "runtime/moltenvk/libMoltenVK.dylib"
ANGLE_LIB = CACHE / "runtime/angle/lib"
EPOXY_LIB = CACHE / "runtime/epoxy-angle/lib"


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Boot the persistent Asterion ARM64 Linux runtime into Xorg + xterm."
    )
    parser.add_argument("--fresh", action="store_true", help="recreate the persistent Linux disk")
    parser.add_argument(
        "--copy",
        type=Path,
        action="append",
        default=[],
        metavar="FILE",
        help="copy a host file into /root/Shared before boot (repeatable)",
    )
    parser.add_argument("--memory-mib", type=int, default=8192)
    parser.add_argument("--cpus", type=int, default=4)
    parser.add_argument("--disk-size-gb", type=int, default=64)
    parser.add_argument("--drawable-count", type=int, choices=(2, 3), default=3)
    parser.add_argument(
        "--no-browser",
        action="store_true",
        help="do not automatically launch Firefox in the Linux session",
    )
    return parser.parse_args()


def fail(message: str) -> "NoReturn":
    raise SystemExit(message)


def debugfs_quote(value: str) -> str:
    if "\n" in value or "\x00" in value:
        fail(f"unsupported path: {value!r}")
    return '"' + value.replace("\\", "\\\\").replace('"', '\\"') + '"'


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


def ensure_artifacts() -> None:
    required = [
        SOURCE_DISK,
        KERNEL,
        INITRD,
        VMM,
        RENDER_SERVER,
        VIRGL_LIB / "libvirglrenderer.1.dylib",
        MOLTENVK,
        ANGLE_LIB / "libEGL.dylib",
        ANGLE_LIB / "libGLESv2.dylib",
        EPOXY_LIB / "libepoxy.0.dylib",
        DEBUGFS,
        RESIZE2FS,
        E2FSCK,
    ]
    missing = [str(path) for path in required if not path.exists()]
    if missing:
        fail(
            "Missing prepared Asterion artifacts:\n  "
            + "\n  ".join(missing)
            + "\nRun: scripts/prepare-proton-validation --build-runtime"
        )

    for guest_path in ("/usr/bin/xterm", "/usr/local/bin/proton-run"):
        result = subprocess.run(
            [str(DEBUGFS), "-R", f"stat {guest_path}", str(SOURCE_DISK)],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            check=False,
        )
        if result.returncode != 0:
            fail(
                f"The base runtime does not contain {guest_path}. Rebuild it with:\n"
                "  scripts/prepare-proton-validation --build-runtime"
            )

    init = subprocess.run(
        [str(DEBUGFS), "-R", "cat /sbin/asterion-runtime-init", str(SOURCE_DISK)],
        capture_output=True,
        text=True,
        check=False,
    )
    if init.returncode != 0 or "asterion.linux_shell=1" not in init.stdout:
        fail(
            "The base runtime predates interactive Linux mode. Rebuild it with:\n"
            "  scripts/prepare-proton-validation --build-runtime"
        )


def create_disk(path: Path, size_gb: int) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    if path.exists():
        path.unlink()
    subprocess.run(["cp", "-c", str(SOURCE_DISK), str(path)], check=True)
    target = size_gb * 1024**3
    if target < SOURCE_DISK.stat().st_size:
        fail("--disk-size-gb is smaller than the base runtime image")
    if target > path.stat().st_size:
        subprocess.run(["truncate", "-s", str(target), str(path)], check=True)
        subprocess.run(
            [str(RESIZE2FS), "-f", str(path)],
            check=True,
            stdout=subprocess.DEVNULL,
        )
    subprocess.run(
        [str(E2FSCK), "-fy", str(path)],
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )


def copy_files(path: Path, files: list[Path]) -> None:
    if not files:
        return
    with tempfile.NamedTemporaryFile("w", delete=False, prefix="asterion-linux-", suffix=".cmd") as out:
        command_file = Path(out.name)
        out.write("mkdir /root/Shared\n")
        for source_arg in files:
            source = source_arg.expanduser().resolve()
            if not source.is_file():
                fail(f"--copy currently accepts regular files only: {source}")
            destination = f"/root/Shared/{source.name}"
            out.write(f"rm {debugfs_quote(destination)}\n")
            out.write(
                f"write {debugfs_quote(str(source))} {debugfs_quote(destination)}\n"
            )
    try:
        result = subprocess.run(
            [str(DEBUGFS), "-w", "-f", str(command_file), str(path)],
            capture_output=True,
            text=True,
            check=False,
        )
        if "Allocated inode:" not in result.stdout:
            fail("Could not copy file into Linux disk:\n" + result.stdout + result.stderr)
    finally:
        command_file.unlink(missing_ok=True)

    subprocess.run(
        [str(E2FSCK), "-fy", str(path)],
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )


def boot(path: Path, args: argparse.Namespace) -> int:
    ensure_vmm_signed(VMM)
    env = dict(os.environ)
    env["VIRGL_VULKAN_LIBRARY"] = str(MOLTENVK)
    env["RENDER_SERVER_EXEC_PATH"] = str(RENDER_SERVER)
    env["DYLD_LIBRARY_PATH"] = ":".join(
        [
            str(ANGLE_LIB),
            str(EPOXY_LIB),
            str(CACHE / "runtime/moltenvk"),
            str(VIRGL_LIB),
            "/opt/homebrew/opt/libslirp/lib",
            "/opt/homebrew/opt/glib/lib",
            "/opt/homebrew/opt/gettext/lib",
            "/opt/homebrew/lib",
        ]
    )
    env["ASTERION_MAX_DRAWABLES"] = str(args.drawable_count)

    command_line = (
        "console=ttyAMA0 loglevel=3 root=/dev/vda rootfstype=ext4 rw "
        "init=/sbin/asterion-runtime-init arm64.nosve arm64.nosme "
        "asterion.linux_shell=1 asterion.internet=1"
    )
    if not args.no_browser:
        command_line += " asterion.linux_browser=1"

    command = [
        str(VMM),
        "hvf-boot",
        "--kernel",
        str(KERNEL),
        "--initrd",
        str(INITRD),
        "--disk",
        str(path),
        "--gpu",
        "--graphics",
        "--display",
        "--input",
        "--internet",
        "--cpus",
        str(args.cpus),
        "--memory-mib",
        str(args.memory_mib),
        "--command-line",
        command_line,
        "--success-marker",
        "ASTERION_RUNTIME_COMPLETE",
        "--wait-for-poweroff",
    ]

    print(f"Booting persistent Asterion Linux disk: {path}", flush=True)
    print("Close the xterm window or run 'exit' to shut the guest down cleanly.", flush=True)
    print("Host-copied files are under /root/Shared.", flush=True)
    print("Windows programs can be started with: proton-run /root/Shared/foo.exe", flush=True)
    print("Internet/NAT: libslirp (guest 10.0.2.15, gateway 10.0.2.2, DNS 10.0.2.3)", flush=True)
    print("Browser: firefox-esr", flush=True)
    return subprocess.run(command, env=env, check=False).returncode


def main() -> int:
    args = parse_args()
    if args.memory_mib < 1024:
        fail("--memory-mib must be at least 1024")
    if not 1 <= args.cpus <= 64:
        fail("--cpus must be between 1 and 64")
    if args.disk_size_gb < 8:
        fail("--disk-size-gb must be at least 8")

    ensure_artifacts()
    if args.fresh and STATE_DIR.exists():
        shutil.rmtree(STATE_DIR)
    if not DEFAULT_DISK.exists():
        print(
            f"Creating persistent {args.disk_size_gb} GiB sparse Linux disk...",
            flush=True,
        )
        create_disk(DEFAULT_DISK, args.disk_size_gb)

    copy_files(DEFAULT_DISK, args.copy)
    return boot(DEFAULT_DISK, args)


if __name__ == "__main__":
    raise SystemExit(main())
