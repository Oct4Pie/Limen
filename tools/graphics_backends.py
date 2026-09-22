#!/usr/bin/env python3
"""Pinned host Vulkan lane selection shared by Asterion launchers.

A lane is explicit and fail-closed.  MoltenVK is loaded directly, while
KosmicKrisp is selected through Asterion's app-local Vulkan loader and an exact
ICD manifest.  No function in this module searches system Vulkan state or
silently substitutes another driver.
"""

from __future__ import annotations

from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path


@dataclass(frozen=True)
class HostVulkanLane:
    name: str
    library: str
    library_directories: tuple[str, ...]
    manifest: str | None
    artifact_manifests: tuple[tuple[str, str], ...]
    identity_artifacts: tuple[str, ...]
    driver_name: str


HOST_VULKAN_LANES: dict[str, HostVulkanLane] = {
    "moltenvk": HostVulkanLane(
        name="moltenvk",
        library="build/runtime/moltenvk/libMoltenVK.dylib",
        library_directories=("build/runtime/moltenvk",),
        manifest=None,
        artifact_manifests=(("build/runtime/moltenvk", "artifacts.sha256"),),
        identity_artifacts=(
            "build/runtime/moltenvk/libMoltenVK.dylib",
            "build/runtime/moltenvk/build.inputs",
            "build/runtime/moltenvk/artifacts.sha256",
        ),
        driver_name="patched MoltenVK",
    ),
    "kosmickrisp": HostVulkanLane(
        name="kosmickrisp",
        library="build/runtime/kosmickrisp/loader/lib/libvulkan.1.dylib",
        library_directories=(
            "build/runtime/kosmickrisp/loader/lib",
            "build/runtime/kosmickrisp/lib",
        ),
        manifest="build/runtime/kosmickrisp/icd.d/kosmickrisp_mesa_icd.aarch64.json",
        artifact_manifests=(
            ("build/runtime/kosmickrisp/loader", "artifacts.sha256"),
            ("build/runtime/kosmickrisp", "artifacts.sha256"),
        ),
        identity_artifacts=(
            "build/runtime/kosmickrisp/loader/lib/libvulkan.1.dylib",
            "build/runtime/kosmickrisp/loader/build.lock",
            "build/runtime/kosmickrisp/loader/artifacts.sha256",
            "build/runtime/kosmickrisp/icd.d/kosmickrisp_mesa_icd.aarch64.json",
            "build/runtime/kosmickrisp/lib/libvulkan_kosmickrisp.dylib",
            "build/runtime/kosmickrisp/lib/libSPIRV-Tools.dylib",
            "build/runtime/kosmickrisp/build.lock",
            "build/runtime/kosmickrisp/artifacts.sha256",
        ),
        driver_name="KosmicKrisp",
    ),
}


def host_vulkan_lane(name: str) -> HostVulkanLane:
    try:
        return HOST_VULKAN_LANES[name]
    except KeyError as error:
        raise ValueError(f"unknown host Vulkan lane: {name}") from error


def _sha256(path: Path) -> str:
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def _verify_checksum_manifest(base: Path, manifest: Path) -> None:
    if not manifest.is_file():
        raise FileNotFoundError(f"missing artifact checksum manifest: {manifest}")
    for number, raw_line in enumerate(manifest.read_text().splitlines(), 1):
        line = raw_line.strip()
        if not line:
            continue
        fields = line.split(maxsplit=1)
        if len(fields) != 2:
            raise RuntimeError(f"invalid checksum line {number} in {manifest}: {raw_line!r}")
        expected, relative = fields
        relative = relative.lstrip("*")
        artifact = base / relative
        if not artifact.is_file():
            raise FileNotFoundError(f"missing pinned artifact: {artifact}")
        actual = _sha256(artifact)
        if actual != expected:
            raise RuntimeError(
                f"artifact checksum mismatch for {artifact}: expected {expected}, got {actual}"
            )


def verify_host_vulkan_lane(root: Path, name: str) -> HostVulkanLane:
    lane = host_vulkan_lane(name)
    library = root / lane.library
    if not library.is_file():
        raise FileNotFoundError(f"missing {lane.driver_name} Vulkan library: {library}")

    for base_relative, manifest_relative in lane.artifact_manifests:
        base = root / base_relative
        _verify_checksum_manifest(base, base / manifest_relative)

    if lane.manifest is not None:
        manifest = root / lane.manifest
        if not manifest.is_file():
            raise FileNotFoundError(f"missing KosmicKrisp ICD manifest: {manifest}")
        data = json.loads(manifest.read_text())
        driver_relative = data.get("ICD", {}).get("library_path")
        if not isinstance(driver_relative, str) or not driver_relative:
            raise RuntimeError(f"invalid ICD library_path in {manifest}")
        if "moltenvk" in driver_relative.casefold():
            raise RuntimeError(f"KosmicKrisp manifest points at MoltenVK: {manifest}")
        driver = (manifest.parent / driver_relative).resolve()
        expected_driver = (root / "build/runtime/kosmickrisp/lib/libvulkan_kosmickrisp.dylib").resolve()
        if driver != expected_driver or not driver.is_file():
            raise RuntimeError(
                f"KosmicKrisp manifest resolves to {driver}, expected {expected_driver}"
            )
    return lane


def required_host_vulkan_artifacts(root: Path, name: str) -> list[Path]:
    lane = host_vulkan_lane(name)
    return [root / relative for relative in lane.identity_artifacts]


def host_vulkan_identity(root: Path, name: str) -> dict[str, object]:
    lane = verify_host_vulkan_lane(root, name)
    return {
        "lane": lane.name,
        "driver": lane.driver_name,
        "library": {
            "path": str(root / lane.library),
            "sha256": _sha256(root / lane.library),
        },
        "manifest": (
            {
                "path": str(root / lane.manifest),
                "sha256": _sha256(root / lane.manifest),
            }
            if lane.manifest is not None
            else None
        ),
        "artifacts": {
            relative: _sha256(root / relative)
            for relative in lane.identity_artifacts
            if (root / relative).is_file()
        },
    }


def configure_host_vulkan_environment(
    environment: dict[str, str], root: Path, name: str
) -> HostVulkanLane:
    lane = verify_host_vulkan_lane(root, name)
    environment["VIRGL_VULKAN_LIBRARY"] = str((root / lane.library).resolve())

    # Prevent inherited user/system Vulkan selection from changing the resolved
    # Asterion lane.  KosmicKrisp uses exactly one app-local manifest; MoltenVK
    # is opened directly and therefore needs no loader manifest at all.
    environment.pop("VK_ICD_FILENAMES", None)
    if lane.manifest is None:
        environment.pop("VK_DRIVER_FILES", None)
    else:
        environment["VK_DRIVER_FILES"] = str((root / lane.manifest).resolve())

    existing = [entry for entry in environment.get("DYLD_LIBRARY_PATH", "").split(os.pathsep) if entry]
    prepend = [str((root / relative).resolve()) for relative in lane.library_directories]
    environment["DYLD_LIBRARY_PATH"] = os.pathsep.join(
        list(dict.fromkeys([*prepend, *existing]))
    )
    return lane
