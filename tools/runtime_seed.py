#!/usr/bin/env python3
"""Deterministic, bounded-window compression of the immutable ext4 seed."""
from __future__ import annotations

import argparse
import os
from pathlib import Path
import subprocess
import tarfile
import tempfile


def pack(seed: Path, output: Path) -> None:
    if output.exists() or output.is_symlink():
        raise ValueError("refusing to overwrite seed archive")
    if seed.is_symlink() or not seed.is_file() or seed.stat().st_size <= 0:
        raise ValueError("seed must be a nonempty regular file")
    fd, temporary = tempfile.mkstemp(prefix=".seed-", dir=output.parent)
    os.close(fd)
    try:
        with open(temporary, "wb") as destination:
            child = subprocess.Popen(["zstd", "-q", "-9", "--long=27", "-T1", "-c"],
                                     stdin=subprocess.PIPE, stdout=destination)
            try:
                with tarfile.open(fileobj=child.stdin, mode="w|", format=tarfile.GNU_FORMAT,
                                  bufsize=1024 * 1024) as archive:
                    archive.copybufsize = 1024 * 1024
                    entry = tarfile.TarInfo("runtime-root.ext4")
                    entry.size = seed.stat().st_size
                    entry.mode = 0o644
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
    finally:
        Path(temporary).unlink(missing_ok=True)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("seed", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    pack(args.seed, args.output)


if __name__ == "__main__":
    main()
