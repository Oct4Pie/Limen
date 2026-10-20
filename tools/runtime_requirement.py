#!/usr/bin/env python3
"""Produce the small runtime lock embedded in a host-only Limen.app.

A release build can use a previously reviewed requirement JSON without having
any Linux package/image on the build machine. Runtime packaging happens once;
host UI revisions reuse its exact version, byte length, URL, and checksum.
"""
from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import tarfile
from urllib.parse import urlsplit

FIELDS = {"format_version", "runtime_version", "package_url", "package_sha256", "package_size"}
MAX_RECORD_BYTES = 64 * 1024


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate runtime metadata field: {key}")
        result[key] = value
    return result


def validate_url(url: str, release: bool) -> None:
    if not isinstance(url, str) or any(ord(c) < 32 or ord(c) == 127 for c in url):
        raise ValueError("runtime URL must be a string without control characters")
    parsed = urlsplit(url)
    https = (parsed.scheme == "https" and bool(parsed.hostname)
             and parsed.username is None and parsed.password is None and not parsed.fragment)
    local = (parsed.scheme == "file" and parsed.netloc in ("", "localhost")
             and parsed.path.startswith("/") and not parsed.query and not parsed.fragment)
    if not https and (release or not local):
        raise ValueError("A release runtime requires an HTTPS URL; local file URLs are development-only")
    # Invalid or out-of-range port syntax is rejected, not deferred to curl.
    _ = parsed.port


def validate_record(record: dict, version: str, release: bool) -> dict:
    if not isinstance(record, dict) or set(record) - {"package_parts"} != FIELDS:
        raise ValueError("runtime requirement must contain exactly the format/version/URL/hash/size fields")
    if type(record["format_version"]) is not int or record["format_version"] != 1:
        raise ValueError("unsupported runtime requirement format")
    if not re.fullmatch(r"[A-Za-z0-9._-]{1,64}", version) or version in (".", ".."):
        raise ValueError("invalid required runtime version")
    if record["runtime_version"] != version:
        raise ValueError("runtime requirement version does not match config/runtime-version")
    size = record["package_size"]
    if type(size) is not int or not 0 < size <= 2**64 - 1:
        raise ValueError("runtime package length must be a positive u64 integer")
    digest = record["package_sha256"]
    if not isinstance(digest, str) or not re.fullmatch(r"[a-f0-9]{64}", digest):
        raise ValueError("runtime package SHA-256 must be 64 lowercase hexadecimal characters")
    validate_url(record["package_url"], release)
    if "package_parts" in record:
        parts = record["package_parts"]
        if not isinstance(parts, list) or not 1 <= len(parts) <= 128:
            raise ValueError("runtime requires between 1 and 128 download parts")
        for part in parts:
            if not isinstance(part, dict) or set(part) != {"url", "sha256", "size"}:
                raise ValueError("invalid runtime download part fields")
            validate_url(part["url"], release)
            if type(part["size"]) is not int or part["size"] <= 0:
                raise ValueError("invalid runtime download part size")
            if not isinstance(part["sha256"], str) or not re.fullmatch(r"[a-f0-9]{64}", part["sha256"]):
                raise ValueError("invalid runtime download part SHA-256")
        if sum(part["size"] for part in parts) != size:
            raise ValueError("runtime download parts do not match package size")
    return record


def read_package_manifest(package: Path) -> dict:
    """Consume the archive stream so macOS tar/zstd early-close races cannot fail a valid package."""
    with package.open('rb') as stream:
        zstd = stream.read(4) == b'\x28\xb5\x2f\xfd'
    if zstd:
        # Lazy import: the release gate itself imports this module.
        try:
            from tools.runtime_release_gate import stream_tar_zst
        except ImportError:
            from runtime_release_gate import stream_tar_zst
        context = stream_tar_zst(package)
    else:
        context = tarfile.open(package, 'r|*')
    raw = None
    with context as archive:
        for member in archive:
            if member.name != 'manifest.json':
                continue
            if raw is not None or not member.isfile() or member.size > MAX_RECORD_BYTES:
                raise ValueError('duplicate, non-regular or oversized runtime manifest')
            source = archive.extractfile(member)
            if source is None:
                raise ValueError('missing runtime manifest data')
            raw = source.read(MAX_RECORD_BYTES + 1)
            if len(raw) != member.size:
                raise ValueError('truncated runtime manifest')
    if raw is None:
        raise ValueError('runtime package has no manifest')
    manifest = json.loads(raw, object_pairs_hook=unique_object)
    if not isinstance(manifest, dict):
        raise ValueError('runtime manifest must be an object')
    return manifest


def from_package(package: Path, version: str, url: str | None, release: bool) -> dict:
    if not package.is_file() or package.stat().st_size == 0:
        raise ValueError(f"missing runtime package: {package}; build it or supply LIMEN_RUNTIME_REQUIREMENT")
    if not url:
        if release:
            raise ValueError("LIMEN_RUNTIME_PACKAGE_URL is required for a release build")
        url = package.resolve().as_uri()
    validate_url(url, release)
    manifest = read_package_manifest(package)
    if not isinstance(manifest, dict) or manifest.get("format_version") != 1 or manifest.get("runtime_version") != version:
        raise ValueError("runtime package version does not match required runtime version")
    digest = hashlib.sha256()
    with package.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return validate_record({
        "format_version": 1, "runtime_version": version, "package_url": url,
        "package_sha256": digest.hexdigest(), "package_size": package.stat().st_size,
    }, version, release)


def from_record(path: Path, version: str, release: bool) -> dict:
    if not path.is_file() or path.stat().st_size > MAX_RECORD_BYTES:
        raise ValueError("runtime requirement is missing or larger than 64 KiB")
    return validate_record(json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=unique_object), version, release)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--version", required=True)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--package", type=Path)
    source.add_argument("--record", type=Path)
    parser.add_argument("--url")
    parser.add_argument("--release", action="store_true")
    args = parser.parse_args()
    if args.record and args.url:
        parser.error("a reviewed requirement record cannot have its URL silently overridden")
    try:
        record = (from_record(args.record, args.version, args.release) if args.record
                  else from_package(args.package, args.version, args.url, args.release))
    except (OSError, ValueError, subprocess.SubprocessError) as exc:
        parser.exit(2, f"{exc}\n")
    print(json.dumps(record, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
