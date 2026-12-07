#!/usr/bin/env python3
"""Compare an immutable seed's Limen binaries against current build inputs."""
from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

import patch_identity
from trim_runtime import image_identity


PROJECT = Path(__file__).resolve().parents[1]
GUEST_CONTROL = ("limen-agent", "limen-probe")
LAUNCHER_DIRS = ("/usr/local/bin", "/opt/limen/steam-compat", "/opt/limen/steam-compat-diagnostics")
FRAME_LIMITER = "/opt/limen/frame-limiter"
FRAME_PAYLOAD = ("libVkLayer_LIMEN_frame_limiter.so", "VkLayer_LIMEN_frame_limiter.json", "frame-rate-env")
PATCHED_BUILD_INPUTS = {
    "/usr/share/doc/labwc/limen-build": (
        "labwc-app-frames.patch", "labwc-frame-trace.patch", "labwc-client-header-drag.patch",
        "labwc-xwayland-unmapped.patch", "limen-labwc-telemetry.h",
        "labwc-background-pacing.patch", "limen-labwc-background-pacing.h",
        "wlroots-cursor-disable.patch", "wlroots-xwayland-native-scale.patch",
    ),
    "/usr/share/doc/xwayland/limen-build": ("xwayland-hidden-present.patch",),
    "/usr/share/doc/libplank1/limen-build": (
        "plank-limen-geometry.patch", "plank-window-position-refresh.patch",
        "plank-gio-theme-attributes.patch",
    ),
    "/opt/limen/sfwbar/share/doc/limen-build": (
        "sfwbar-auto-size-shrink.patch", "sfwbar-steam-game-icons.patch",
        "sfwbar-taskbar-group-actions.patch", "sfwbar-windowinfo-source-type.patch",
    ),
    "/usr/share/doc/earlyoom/limen": ("earlyoom/limen-pressure.patch", "earlyoom/limen-pressure.h"),
}


def sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def verify(image: Path, built: Path, debugfs: Path) -> None:
    def read(path: str) -> bytes:
        result = subprocess.run(
            [str(debugfs), "-R", f"cat {path}", str(image)],
            check=True, capture_output=True, timeout=15,
        )
        if not result.stdout:
            raise ValueError(f"missing or empty seed file {path}")
        return result.stdout

    with TemporaryDirectory(prefix="limen-seed-binaries-") as work:
        for name in GUEST_CONTROL:
            path = f"/usr/local/bin/{name}"
            extracted = Path(work) / name
            extracted.write_bytes(read(path))
            # Assembly splits DWARF. Compare mapped ELF bytes and GNU build ID.
            # Requiring a build ID rules out treating arbitrary empty identities as a match.
            expected = image_identity(built / name)
            if not expected[0] or not expected[1] or image_identity(extracted) != expected:
                raise ValueError(f"{path} differs from the current guest-control build")
            print(f"Verified {path} build ID {expected[1]} SHA-256 {sha(extracted.read_bytes())}")

    symbols = json.loads(read("/usr/local/share/limen/runtime-symbols.json"))
    split_debug = {entry["path"]: entry for entry in symbols["split_debug"]}
    launcher_source = sha((PROJECT / "guest/runtime/launcher-process-watch.c").read_bytes())
    for directory in LAUNCHER_DIRS:
        lock = dict(line.split("=", 1) for line in read(
            f"{directory}/launcher-process-watch.build.lock").decode().splitlines())
        path = f"{directory}/launcher-process-watch.exe"
        shipped = sha(read(path))
        split = split_debug.get(path.lstrip("/"), {})
        original = split.get("original_sha256") if split.get("sha256") == shipped else shipped
        if lock.get("source_sha256") != launcher_source or lock.get("artifact_sha256") != original:
            raise ValueError(f"{path} differs from its current-source build lock")

    sources = sorted((PROJECT / "tools/vk-frame-limiter").iterdir()) + [PROJECT / "LICENSE-MIT"]
    expected_inputs = {
        str(source.relative_to(PROJECT)): sha(source.read_bytes()) for source in sources if source.is_file()
    }

    def checksums(data: bytes) -> dict[str, str]:
        return {path: digest for digest, path in (
            line.split("  ", 1) for line in data.decode().splitlines() if "  " in line
        )}

    build_lock = read(f"{FRAME_LIMITER}/build.lock")
    if checksums(build_lock) != expected_inputs:
        raise ValueError(f"{FRAME_LIMITER}/build.lock differs from current source")
    artifacts = checksums(read(f"{FRAME_LIMITER}/artifacts.sha256"))
    if artifacts.get("build.lock") != sha(build_lock):
        raise ValueError(f"{FRAME_LIMITER}/build.lock differs from its artifact checksum")
    for name in FRAME_PAYLOAD:
        path = f"{FRAME_LIMITER}/{name}"
        if artifacts.get(name) != sha(read(path)):
            raise ValueError(f"{path} differs from its current-source build lock")

    for directory, inputs in PATCHED_BUILD_INPUTS.items():
        path = f"{directory}/source.sha256"
        recorded = checksums(read(path))
        for name in inputs:
            base = Path(name).name
            current = PROJECT / "tools" / name
            if not patch_identity.is_patch(base):
                if recorded.get(base) != sha(current.read_bytes()):
                    raise ValueError(f"{path} differs from current {name}")
                continue
            # A shipped patch matches when its diff body does; header text may differ.
            shipped = read(f"{directory}/{base}")
            if recorded.get(base) != sha(shipped):
                raise ValueError(f"{directory}/{base} differs from {path}")
            if patch_identity.digest(base, shipped) != patch_identity.sha256(current):
                raise ValueError(f"{directory}/{base} differs from current {name}")

    print("Verified three launcher-watch copies, the guest frame limiter and five patched guest build records")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("image", type=Path)
    parser.add_argument("built", type=Path)
    parser.add_argument("--debugfs", type=Path, default=Path(
        "/usr/sbin/debugfs" if sys.platform == "linux" else "/opt/homebrew/opt/e2fsprogs/sbin/debugfs"))
    args = parser.parse_args()
    try:
        verify(args.image, args.built, args.debugfs)
    except (OSError, ValueError, IndexError, subprocess.SubprocessError) as exc:
        raise SystemExit(f"Guest binary check failed. Rebuild the seed before packaging. {exc}") from exc


if __name__ == "__main__":
    main()
