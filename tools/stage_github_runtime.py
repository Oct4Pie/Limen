#!/usr/bin/env python3
"""Stage immutable GitHub release chunks and the app's reviewed runtime lock.

No upload, repository creation or release publication happens here. Every asset
is below GitHub's 2 GiB limit, including when the guest grows beyond that limit.
"""
from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path
import re
import shutil
from urllib.parse import quote

try:
    from tools import runtime_requirement
except ImportError:
    import runtime_requirement

PART_SIZE = 1024**3


def stage(package: Path, output: Path, repository: str, tag: str, version: str,
          *, part_size: int = PART_SIZE) -> dict:
    if not re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", repository):
        raise ValueError("repository must be an explicit GitHub owner/name")
    if not tag or any(ord(c) < 32 for c in tag):
        raise ValueError("release tag must be nonempty without control characters")
    if not 0 < part_size < 2 * 1024**3:
        raise ValueError("release parts must be smaller than 2 GiB")
    base = f"https://github.com/{repository}/releases/download/{quote(tag, safe='')}"
    # Validate and hash the original archive before producing publishable bytes.
    record = runtime_requirement.from_package(
        package, version, f"{base}/{quote(package.name, safe='')}", True)
    if output.exists():
        raise ValueError(f"refusing to overwrite release staging directory: {output}")
    output.mkdir(parents=True)
    try:
        parts = []
        with package.open("rb") as source:
            for _ in range((record["package_size"] + part_size - 1) // part_size):
                name = f"LimenRuntime-{version}-{record['package_sha256'][:16]}.part{len(parts):03d}"
                digest = hashlib.sha256()
                size = 0
                with (output / name).open("xb") as destination:
                    while size < part_size:
                        data = source.read(min(1024 * 1024, part_size - size))
                        if not data:
                            break
                        destination.write(data)
                        digest.update(data)
                        size += len(data)
                parts.append({"url": f"{base}/{name}", "sha256": digest.hexdigest(), "size": size})
                if size == 0:
                    raise ValueError("runtime truncated while staging release chunks")
        record["package_parts"] = parts
        runtime_requirement.validate_record(record, version, True)
        # Detect replacement/mutation while staging, before accepting this lock.
        overall = hashlib.sha256()
        for metadata in parts:
            part = output / metadata["url"].rsplit("/", 1)[1]
            with part.open("rb") as stream:
                for data in iter(lambda: stream.read(1024 * 1024), b""):
                    overall.update(data)
        if overall.hexdigest() != record["package_sha256"]:
            raise ValueError("runtime changed while staging release chunks")
        (output / "runtime-requirement.json").write_text(
            json.dumps(record, indent=2, sort_keys=True) + "\n")
        return record
    except BaseException:
        shutil.rmtree(output)
        raise


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--package", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--repository", required=True)
    parser.add_argument("--tag", required=True)
    parser.add_argument("--version", required=True)
    args = parser.parse_args()
    record = stage(args.package, args.output, args.repository, args.tag, args.version)
    print(f"Staged {len(record['package_parts'])} verified runtime assets in {args.output}")


if __name__ == "__main__":
    main()
