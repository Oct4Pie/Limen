#!/usr/bin/env python3
"""Deterministic, bounded-window compression of the immutable ext4 seed."""
from __future__ import annotations

import argparse
import glob
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile


# v2: the disk member is 0600 so a non-root extract is private under any umask.
POLICY = "gnu-tar-zstd-9-long27-v2"
ENCODER_VERSION = "1.5.7"
# zstd's worker mode gives the same bytes for any worker count of one or more
# (-T1 and -T0 give identical seeds), so use every core. `--single-thread` would be a different encoding.
THREADS = "-T0"


def _is_encoder(program: str) -> bool:
    try:
        version = subprocess.check_output([program, "--version"], text=True)
    except (OSError, subprocess.CalledProcessError):
        return False
    return "v" + ENCODER_VERSION + "," in version or version.rstrip().endswith("v" + ENCODER_VERSION)


def check_encoder() -> str:
    """The pinned zstd: LIMEN_ZSTD_HOST_BINARY, PATH, a kept Homebrew keg, then
    the checkout's copy in build/host-tools.

    Homebrew upgrades replace PATH's zstd and its cleanup deletes old kegs, so a
    version on PATH alone is no reason to fail.
    """
    root = Path(__file__).resolve().parents[1]
    candidates = [os.environ.get("LIMEN_ZSTD_HOST_BINARY"), shutil.which("zstd"),
                  *sorted(glob.glob(f"/opt/homebrew/Cellar/zstd/{ENCODER_VERSION}*/bin/zstd")),
                  *sorted(glob.glob(str(root / f"build/host-tools/zstd-{ENCODER_VERSION}*/bin/zstd")))]
    for program in filter(None, candidates):
        if _is_encoder(program):
            return program
    raise ValueError("canonical seed encoding requires zstd " + ENCODER_VERSION)


def cache_matches(archive: Path) -> bool:
    receipt = archive.with_name(archive.name + ".compression.json")
    if receipt.is_symlink() or not receipt.is_file() or receipt.stat().st_size > 4096:
        return False
    try:
        record = json.loads(receipt.read_bytes())
        if (record.get("policy") != POLICY or record.get("encoder_version") != ENCODER_VERSION
                or record.get("size") != archive.stat().st_size):
            return False
        with archive.open("rb") as source:
            return hashlib.file_digest(source, "sha256").hexdigest() == record.get("sha256")
    except (ValueError, OSError, AttributeError):
        return False


def pack(seed: Path, output: Path, receipt: Path | None = None) -> None:
    zstd = check_encoder()
    if output.exists() or output.is_symlink():
        raise ValueError("refusing to overwrite seed archive")
    if seed.is_symlink() or not seed.is_file() or seed.stat().st_size <= 0:
        raise ValueError("seed must be a nonempty regular file")
    fd, temporary = tempfile.mkstemp(prefix=".seed-", dir=output.parent)
    os.close(fd)
    try:
        with open(temporary, "wb") as destination:
            child = subprocess.Popen([zstd, "-q", "-9", "--long=27", THREADS, "-c"],
                                     stdin=subprocess.PIPE, stdout=destination)
            try:
                with tarfile.open(fileobj=child.stdin, mode="w|", format=tarfile.GNU_FORMAT,
                                  bufsize=1024 * 1024) as archive:
                    archive.copybufsize = 1024 * 1024
                    entry = tarfile.TarInfo("runtime-root.ext4")
                    entry.size = seed.stat().st_size
                    entry.mode = 0o600
                    with seed.open("rb") as source:
                        archive.addfile(entry, source)
                child.stdin.close()
                if child.wait() != 0:
                    raise ValueError("seed compression failed")
            finally:
                if child.poll() is None:
                    child.kill()
                child.wait()
                child.stdin.close()
            destination.flush()
            os.fsync(destination.fileno())
        os.link(temporary, output)
        if receipt:
            with output.open("rb") as source:
                digest = hashlib.file_digest(source, "sha256").hexdigest()
            receipt.write_text(json.dumps({"policy": POLICY, "encoder_version": ENCODER_VERSION, "size": output.stat().st_size,
                                           "sha256": digest}, sort_keys=True) + "\n")
    finally:
        Path(temporary).unlink(missing_ok=True)


def pack_symbols(root: Path, output: Path) -> None:
    """Archive debug files without the builder's uid, username or timestamps."""
    zstd = check_encoder()
    if output.exists() or root.is_symlink() or not root.is_dir():
        raise ValueError("need a symbols tree and a fresh output")
    with output.open("xb") as destination:
        child = subprocess.Popen([zstd, "-q", "-9", THREADS, "-c"],
                                 stdin=subprocess.PIPE, stdout=destination)
        try:
            with tarfile.open(fileobj=child.stdin, mode="w|", format=tarfile.GNU_FORMAT) as archive:
                for path in sorted(root.rglob("*")):
                    if path.is_symlink():
                        raise ValueError("linked symbol payload")
                    if path.is_file():
                        info = tarfile.TarInfo(path.relative_to(root).as_posix())
                        info.size, info.mode = path.stat().st_size, 0o644
                        with path.open("rb") as source:
                            archive.addfile(info, source)
            child.stdin.close()
            if child.wait():
                raise ValueError("symbol compression failed")
        finally:
            if child.poll() is None:
                child.kill()
            child.wait()


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("seed", type=Path, nargs="?")
    parser.add_argument("output", type=Path, nargs="?")
    parser.add_argument("--receipt", type=Path)
    parser.add_argument("--check-cache", type=Path)
    parser.add_argument("--symbols", action="store_true")
    args = parser.parse_args()
    if args.check_cache:
        raise SystemExit(0 if cache_matches(args.check_cache) else 1)
    if args.seed is None or args.output is None:
        parser.error("seed and output are required")
    if args.symbols:
        pack_symbols(args.seed, args.output)
    else:
        pack(args.seed, args.output, args.receipt)


if __name__ == "__main__":
    main()
