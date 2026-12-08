#!/usr/bin/env python3
"""Keep verified downloads and component outputs between release jobs.

Only the release Mac uses this: its runner settings name a cache directory
outside the job workspace in LIMEN_RUNNER_CACHE. Elsewhere every command does
nothing. `save` runs after the Linux components built; `restore` runs before.

Each unit is saved with a SHA-256 manifest of every file and link, and
restoring checks every byte against it. Downloads are then checked again by
their builders (pinned archive hashes, pinned revisions and clean checkouts).
A component output is restored only when its recipe key matches: the builder
scripts and repository files it reads, and the build settings in the
environment. Its builder then applies its own identity check before reuse.
"""
from __future__ import annotations

import argparse
from concurrent.futures import ProcessPoolExecutor
import ctypes
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[1]
SCHEMA = 1
# The release profile in runtime-build.yml. Outputs of other profiles live
# in other directories and are never cached here.
PROFILE = {
    "LIMEN_RUNTIME_GUEST_VARIANT": "mesa-26.2-stable",
    "LIMEN_RUNTIME_PROTON_PROFILE": "exp11-candidate",
    "LIMEN_RUNTIME_DESKTOP_ZINK": "1",
    "LIMEN_RUNTIME_LABWC_CURSOR_DISABLE_FIX": "1",
}
# Settings that can change what a builder produces. Job counts and output
# roots don't.
ENV_PREFIXES = ("LIMEN_RUNTIME_", "LIMEN_PROTON_", "LIMEN_FEX_", "LIMEN_KERNEL_", "LIMEN_DXVK_",
                "LIMEN_VENUS_", "LIMEN_ZINK_", "LIMEN_BASH", "LIMEN_LLVM_")
ENV_IGNORED = {"LIMEN_RUNTIME_OUTPUT_ROOT", "LIMEN_RUNTIME_PREWARM_ROOT", "LIMEN_RUNTIME_COMPONENTS_ONLY",
               "LIMEN_RUNTIME_COMPONENT_LANES"}
# Downloads have no recipe key: builders verify them on every use.
DOWNLOADS = {
    "upstream": ["build/upstream"],
    "steam": ["build/runtime/steam-linuxarm64"],
}
# Builders whose own identity, with the recipe files listed here, covers
# everything that shapes their output. Proton's lock omits its own script and
# tools/proton_portable_data.py, so the key adds them. Its build tree is kept
# with it: the media builders read Wine and GStreamer from that tree.
OUTPUTS = {
    "kernel": (["build/boot/linux-6.18.52-4k"],
               ["scripts/build-linux-4k", "tools/linux-kernel-builder", "tools/patch_identity.py"]),
    "proton": (["build/runtime/proton-exp11-candidate", "build/build/proton-exp11-candidate"],
               ["scripts/build-proton-guest", "scripts/lib", "patches/proton", "patches/proton-exp11",
                "patches/fex", "patches/fex-exp11", "patches/dxvk", "tools/proton_portable_data.py",
                "tools/patch_identity.py"]),
    "proton-media": (["build/runtime/proton-media-4.4.8"],
                     ["scripts/build-proton-media", "scripts/lib/ensure-pinned-container-image"]),
    "native-media": (["build/runtime/native-media-7.1.3", "build/runtime/native-media-8.0.1"],
                     ["scripts/build-native-media"]),
}


def log(message):
    print(f"== {time.strftime('%H:%M:%S')} runner cache: {message}", flush=True)


def cache_dir():
    value = os.environ.get("LIMEN_RUNNER_CACHE", "")
    if not value:
        return None
    if os.environ.get("LIMEN_RELEASE_RUNNER") != "1" or os.environ.get("LIMEN_RELEASE_BUILD") != "1":
        raise SystemExit("runner cache: only release builds on the release runner use it")
    path = Path(value)
    if not path.is_absolute() or path.resolve().is_relative_to(ROOT.resolve()):
        raise SystemExit("runner cache: LIMEN_RUNNER_CACHE must be absolute and outside the checkout")
    for name, expected in PROFILE.items():
        if os.environ.get(name) != expected:
            raise SystemExit(f"runner cache: {name} must be {expected}")
    return path


def file_digest(path):
    h = hashlib.sha256()
    with open(path, "rb") as source:
        while block := source.read(4 << 20):
            h.update(block)
    return h.hexdigest()


def recipe_key(name, environ=None):
    environ = os.environ if environ is None else environ
    files = {}
    for entry in OUTPUTS[name][1]:
        path = ROOT / entry
        if not path.exists():
            raise ValueError("missing recipe input: " + entry)
        for item in sorted([path] if path.is_file() else path.rglob("*")):
            if item.is_file():
                files[item.relative_to(ROOT).as_posix()] = file_digest(item)
    files["tools/release_runner_cache.py"] = file_digest(Path(__file__))
    settings = {key: value for key, value in environ.items()
                if key.startswith(ENV_PREFIXES) and key not in ENV_IGNORED and not key.endswith("_JOBS")}
    payload = {"schema": SCHEMA, "unit": name, "files": files, "environment": settings,
               "checkout": str(ROOT)}
    return hashlib.sha256(json.dumps(payload, sort_keys=True).encode()).hexdigest()


def listing(root):
    """Every entry below root as (relative path, kind, detail) without hashes."""
    entries = []
    for directory, dirs, files in os.walk(root):
        base = Path(directory)
        for name in sorted(dirs + files):
            path = base / name
            relative = path.relative_to(root).as_posix()
            if path.is_symlink():
                entries.append((relative, "link", os.readlink(path)))
                if name in dirs:
                    dirs.remove(name)
            elif path.is_dir():
                entries.append((relative, "dir", None))
            elif path.is_file():
                entries.append((relative, "file", path.stat().st_mode & 0o777))
            else:
                raise ValueError("unsupported file type: " + str(path))
    return entries


def _hash_one(path):
    return file_digest(path)


def manifest(root, workers):
    entries = listing(root)
    files = [root / relative for relative, kind, _ in entries if kind == "file"]
    with ProcessPoolExecutor(workers) as pool:
        digests = iter(pool.map(_hash_one, files, chunksize=64))
        result = {}
        for relative, kind, detail in entries:
            if kind == "file":
                result[relative] = ["file", detail, next(digests)]
            else:
                result[relative] = [kind, detail]
    return result


def clone(source, destination):
    """APFS copy-on-write clone of a whole tree; falls back to a copy."""
    destination.parent.mkdir(parents=True, exist_ok=True)
    if sys.platform == "darwin":
        libc = ctypes.CDLL(None, use_errno=True)
        if libc.clonefile(os.fsencode(source), os.fsencode(destination), 0) == 0:
            return
    shutil.copytree(source, destination, symlinks=True)


def remove(path):
    if path.is_symlink() or path.is_file():
        path.unlink()
    elif path.exists():
        shutil.rmtree(path)


def dirty_checkouts(root):
    """Git checkouts below root with tracked changes; they are not saved."""
    dirty = []
    for marker in root.rglob(".git"):
        checkout = marker.parent
        result = subprocess.run(["git", "-C", str(checkout), "status", "--porcelain", "--untracked-files=no",
                                 "--ignore-submodules=all"], capture_output=True, text=True,
                                env=dict(os.environ, GIT_CEILING_DIRECTORIES=str(root)))
        if result.returncode or result.stdout.strip():
            dirty.append(checkout)
    return dirty


def drop_worktree_registrations(root):
    """Builders add worktrees under build/build, which is not kept; a restored
    registration for a missing worktree makes the next `git worktree add` fail."""
    for registry in list(root.rglob("worktrees")):
        repository = registry.parent
        if registry.is_dir() and (repository / "HEAD").is_file() and (repository / "objects").is_dir():
            remove(registry)


def units():
    for name, paths in DOWNLOADS.items():
        yield name, paths, None
    for name, (paths, _) in OUTPUTS.items():
        yield name, paths, recipe_key(name)


def save(cache, workers):
    for name, paths, key in units():
        present = [p for p in paths if (ROOT / p).exists()]
        if not present:
            continue
        try:
            save_unit(cache, workers, name, present, key)
        except (ValueError, OSError, subprocess.SubprocessError) as error:
            # A missing cache costs time, never correctness.
            remove(cache / "units" / (name + ".new"))
            log(f"{name}: not saved: {error}")


def save_unit(cache, workers, name, present, key):
    started = time.monotonic()
    staging = cache / "units" / (name + ".new")
    remove(staging)
    staging.mkdir(parents=True)
    record = {"schema": SCHEMA, "unit": name, "key": key, "checkout": str(ROOT), "paths": {}}
    for relative in present:
        clone(ROOT / relative, staging / "tree" / relative)
        if name in DOWNLOADS:
            # Drop a whole source with any modified checkout, submodules
            # included; its builder fetches it again.
            for child in sorted((staging / "tree" / relative).iterdir()):
                if child.is_dir() and not child.is_symlink() and dirty_checkouts(child):
                    log(f"{name}: not keeping modified checkout {child.relative_to(staging / 'tree')}")
                    remove(child)
            drop_worktree_registrations(staging / "tree" / relative)
        record["paths"][relative] = manifest(staging / "tree" / relative, workers)
    (staging / "manifest.json").write_text(json.dumps(record, sort_keys=True))
    target = cache / "units" / name
    old = cache / "units" / (name + ".old")
    remove(old)
    if target.exists():
        target.rename(old)
    staging.rename(target)
    remove(old)
    count = sum(len(entries) for entries in record["paths"].values())
    log(f"saved {name} ({count} entries) in {time.monotonic() - started:.0f}s")


def restore(cache, workers):
    for name, paths, key in units():
        unit = cache / "units" / name
        record_path = unit / "manifest.json"
        if not record_path.is_file():
            log(f"{name}: nothing saved")
            continue
        record = json.loads(record_path.read_text())
        if record.get("schema") != SCHEMA or record.get("checkout") != str(ROOT):
            log(f"{name}: saved for another checkout or format, not used")
            continue
        if record.get("key") != key:
            log(f"{name}: recipe changed, building it")
            continue
        started = time.monotonic()
        restored = []
        try:
            for relative, expected in record["paths"].items():
                if relative not in paths:
                    raise ValueError("unexpected path " + relative)
                destination = ROOT / relative
                if destination.exists() or destination.is_symlink():
                    raise ValueError(relative + " already exists in the checkout")
                clone(unit / "tree" / relative, destination)
                restored.append(destination)
                if manifest(destination, workers) != expected:
                    raise ValueError(relative + " differs from its saved manifest")
        except (ValueError, OSError) as error:
            for path in restored:
                remove(path)
            log(f"{name}: not restored: {error}")
            continue
        log(f"restored and verified {name} in {time.monotonic() - started:.0f}s")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("command", choices=["save", "restore", "key"])
    parser.add_argument("--unit", choices=sorted(OUTPUTS))
    args = parser.parse_args()
    if args.command == "key":
        print(recipe_key(args.unit))
        return
    cache = cache_dir()
    if cache is None:
        return
    workers = max(1, min(os.cpu_count() or 1, 12))
    {"save": save, "restore": restore}[args.command](cache, workers)


if __name__ == "__main__":
    main()
