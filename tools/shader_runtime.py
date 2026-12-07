#!/usr/bin/env python3
"""Shader runtime identity: the guest components that shape prepared shaders.

A prepared-shader package holds a recording (Vulkan pipelines as the
translator emitted them) and AIR compiled from it. Its guest side depends on
the translator (DXVK or VKD3D-Proton and their shader compilers), Wine's
winevulkan, the Proton launcher that configures them, and the Venus guest
driver. The rest of the runtime package (desktop, agent, media, FEX) doesn't,
so a runtime rebuild with the same graphics components keeps this identity.

One identity per route, from the guest graphics provenance record: source pins
and patch identities (tools/patch_identity.py), never build outputs. A patch counts for a route when any
file it touches can affect that route. A patch whose file can't be found by
name and hash, or that touches an unknown path, counts for every route.
"""
from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys

try:
    from tools import patch_identity
except ImportError:
    import patch_identity

ROOT = Path(__file__).resolve().parents[1]
# 2: patch records hold the patch's diff-body identity, not the file's SHA-256.
RULE = "limen-shader-runtime-2"
ROUTES = ("dxvk-kosmickrisp", "vkd3d-proton-kosmickrisp", "venus-kosmickrisp")
TRANSLATOR = {"dxvk-kosmickrisp": "dxvk", "vkd3d-proton-kosmickrisp": "vkd3d-proton"}
HEX64 = re.compile(r"[0-9a-f]{64}")


def canonical(value) -> bytes:
    return json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=True).encode()


def submodules(proton: dict) -> dict[str, str]:
    """Proton's gitlinks, from the raw lock or its public digest form."""
    text = proton.get("submodules_lock_text")
    if text:
        # Same parse as tools/public_material.py, so both forms agree.
        return {m[2]: m[1] for m in re.finditer(r"^\s*([a-f0-9]{40})\s+(\S+)", text, re.MULTILINE)}
    return dict(proton.get("submodule_revisions") or {})


def touched(patch: Path) -> set[str]:
    paths = set()
    for line in patch.read_text(errors="replace").splitlines():
        match = re.match(r"^(?:---|\+\+\+) (?:[ab]/)?(\S+)", line)
        if match and match[1] != "/dev/null":
            paths.add(match[1])
    return paths


def routes_for(path: str) -> set[str]:
    """Routes a file in a Proton bundle patch can affect."""
    if path.startswith("src/") or path == "dxvk.conf":
        return {"dxvk-kosmickrisp"}
    if path.startswith(("libs/vkd3d", "include/vkd3d")):
        return {"vkd3d-proton-kosmickrisp"}
    if path.startswith(("dlls/winevulkan/", "include/wine/vulkan")):
        return set(ROUTES)
    if path.startswith(("dlls/", "programs/", "server/", "include/", "loader/", "nls/", "Source/", "External/")):
        return set()  # Wine outside winevulkan, FEX
    return set(ROUTES)  # the proton launcher and anything unknown


def patch_files(root: Path) -> dict[tuple[str, str], Path]:
    names = subprocess.check_output(
        ["git", "-C", str(root), "ls-files", "--cached", "--others", "--exclude-standard", "patches/*.patch"],
        text=True).splitlines()
    files = {}
    for name in names:
        path = root / name
        if path.is_file():
            files[(path.name, patch_identity.sha256(path))] = path
    return files


def patch_routes(patch: dict, files: dict) -> set[str]:
    path = files.get((patch["id"], patch["sha256"]))
    if path is None:
        return set(ROUTES)
    paths = touched(path)
    if not paths:
        return set(ROUTES)
    return set().union(*(routes_for(p) for p in paths))


def inputs(record: dict, route: str, files: dict) -> dict:
    components = record["components"]
    proton, venus = components["proton"], components["venus"]
    links = submodules(proton)
    prefix = TRANSLATOR.get(route)
    pins = {path: rev for path, rev in links.items()
            if path == "wine" or (prefix and (path == prefix or path.startswith(prefix + "/")))}
    if "wine" not in pins or (prefix and prefix not in pins):
        raise ValueError(f"{route}: Proton provenance lacks translator gitlinks")
    patches = sorted({(p["id"], p["sha256"]) for p in proton.get("patches", [])
                      if route in patch_routes(p, files)})
    return {
        "rule": RULE,
        "route": route,
        "proton": proton["source_revision"],
        "submodules": pins,
        "proton_patches": [dict(id=i, sha256=s) for i, s in patches],
        "venus": venus["source_revision"],
        "venus_patches": sorted((dict(id=p["id"], sha256=p["sha256"]) for p in venus.get("patches", [])),
                                key=lambda p: (p["id"], p["sha256"])),
    }


def identity(record: dict, root: Path = ROOT, files: dict | None = None) -> dict:
    """{"schema_version": 1, "routes": {route: sha256}} for a provenance record."""
    files = patch_files(root) if files is None else files
    routes = {}
    for route in ROUTES:
        body = canonical(inputs(record, route, files))
        routes[route] = hashlib.sha256(RULE.encode() + b"\n" + body).hexdigest()
    return {"schema_version": 1, "routes": routes}


def valid(value) -> bool:
    return (isinstance(value, dict) and set(value) == {"schema_version", "routes"}
            and value["schema_version"] == 1 and isinstance(value["routes"], dict)
            and set(value["routes"]) == set(ROUTES)
            and all(isinstance(v, str) and HEX64.fullmatch(v) for v in value["routes"].values()))


def of(record: dict, root: Path = ROOT) -> dict:
    """The identity a record carries, or one computed for an older record."""
    recorded = record.get("shader_runtime")
    if recorded is not None:
        if not valid(recorded):
            raise ValueError("invalid recorded shader runtime identity")
        return recorded
    return identity(record, root)


def from_app(app: Path, root: Path = ROOT) -> dict:
    """The app's identity. Apps built before it was recorded match only
    package-keyed packages; the curator's ``--legacy`` serves them."""
    return of(json.loads((app / "Contents/Resources/config/guest-graphics-provenance.json").read_text()), root)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--provenance", type=Path, help="guest graphics provenance JSON")
    source.add_argument("--app", type=Path, help="Limen app bundle")
    parser.add_argument("--inputs", action="store_true", help="print the hashed inputs too")
    args = parser.parse_args()
    try:
        if args.app:
            print(json.dumps(from_app(args.app), indent=2, sort_keys=True))
            return
        record = json.loads(args.provenance.read_text())
        result = of(record)
        if args.inputs:
            files = patch_files(ROOT)
            result = dict(result, inputs={r: inputs(record, r, files) for r in ROUTES})
        print(json.dumps(result, indent=2, sort_keys=True))
    except (OSError, ValueError, KeyError) as error:
        parser.exit(1, f"Shader runtime identity failed: {error}\n")


if __name__ == "__main__":
    sys.exit(main())
