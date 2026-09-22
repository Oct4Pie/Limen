#!/usr/bin/env python3
"""Verify and stage Asterion's pinned native Linux ARM64 Steam seed.

Valve's public-beta endpoint is deliberately not consulted during a normal
build: it moves.  The committed lock records one manifest snapshot and one
native archive from it.  This tool only accepts that exact archive, then makes
the extracted seed available for the guest-image builder.
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass
import hashlib
from pathlib import Path, PurePosixPath
import re
import shutil
import stat
import tempfile
import tomllib
import zipfile


EXPECTED_CHANNEL = "steamdeck_publicbeta"
EXPECTED_TARGET = "steamrtarm64/steam"
ELF_MAGIC = b"\x7fELF"
ELFCLASS64 = 2
ELFDATA2LSB = 1
EM_AARCH64 = 183


@dataclass(frozen=True)
class SteamSnapshot:
    manifest_url: str
    manifest_version: str
    manifest_size: int
    manifest_sha256: str
    archive_key: str
    archive_file: str
    archive_size: int
    archive_sha256: str


def fail(message: str) -> RuntimeError:
    return RuntimeError(f"invalid Steam ARM64 snapshot: {message}")


def require_string(table: dict[str, object], key: str) -> str:
    value = table.get(key)
    if not isinstance(value, str) or not value:
        raise fail(f"{key} must be a non-empty string")
    return value


def require_positive_int(table: dict[str, object], key: str) -> int:
    value = table.get(key)
    if not isinstance(value, int) or isinstance(value, bool) or value <= 0:
        raise fail(f"{key} must be a positive integer")
    return value


def require_sha256(table: dict[str, object], key: str) -> str:
    value = require_string(table, key)
    if len(value) != 64 or any(character not in "0123456789abcdef" for character in value):
        raise fail(f"{key} must be a lower-case SHA-256")
    return value


def load_snapshot(path: Path) -> SteamSnapshot:
    with path.open("rb") as stream:
        document = tomllib.load(stream)
    if document.get("schema_version") != 1:
        raise fail("schema_version must be 1")
    manifest = document.get("manifest")
    archive = document.get("archive")
    if not isinstance(manifest, dict) or not isinstance(archive, dict):
        raise fail("manifest and archive must be tables")
    if require_string(manifest, "channel") != EXPECTED_CHANNEL:
        raise fail(f"channel must be {EXPECTED_CHANNEL}")
    snapshot = SteamSnapshot(
        manifest_url=require_string(manifest, "url"),
        manifest_version=require_string(manifest, "version"),
        manifest_size=require_positive_int(manifest, "size"),
        manifest_sha256=require_sha256(manifest, "sha256"),
        archive_key=require_string(archive, "key"),
        archive_file=require_string(archive, "file"),
        archive_size=require_positive_int(archive, "size"),
        archive_sha256=require_sha256(archive, "sha256"),
    )
    if "/" in snapshot.manifest_version or snapshot.manifest_version in {".", ".."}:
        raise fail("manifest version must be a single cache-directory name")
    if not snapshot.manifest_url.startswith("https://client-update.steamstatic.com/"):
        raise fail("manifest URL must use Valve's client-update host")
    if "/" in snapshot.archive_file or snapshot.archive_file.startswith("."):
        raise fail("archive file must be a single archive filename")
    if snapshot.archive_key != "bins_linuxarm64_linuxarm64":
        raise fail("archive key must name Valve's ARM64 native binary package")
    if not snapshot.archive_file.startswith("bins_linuxarm64_linuxarm64.zip."):
        raise fail("archive filename must name Valve's ARM64 native binary package")
    return snapshot


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def verify_archive(snapshot: SteamSnapshot, archive: Path) -> None:
    if not archive.is_file():
        raise RuntimeError(f"Steam archive is missing: {archive}")
    size = archive.stat().st_size
    if size != snapshot.archive_size:
        raise RuntimeError(
            f"Steam archive size mismatch: expected {snapshot.archive_size}, got {size}"
        )
    actual_sha256 = sha256(archive)
    if actual_sha256 != snapshot.archive_sha256:
        raise RuntimeError(
            "Steam archive SHA-256 mismatch: "
            f"expected {snapshot.archive_sha256}, got {actual_sha256}"
        )


def verify_manifest_snapshot(snapshot: SteamSnapshot, manifest: Path) -> None:
    """Check an official VDF against the lock before an intentional upgrade."""

    if not manifest.is_file():
        raise RuntimeError(f"Steam manifest is missing: {manifest}")
    if manifest.stat().st_size != snapshot.manifest_size:
        raise RuntimeError(
            "Steam manifest size mismatch: "
            f"expected {snapshot.manifest_size}, got {manifest.stat().st_size}"
        )
    if sha256(manifest) != snapshot.manifest_sha256:
        raise RuntimeError("Steam manifest SHA-256 does not match the committed snapshot")
    text = manifest.read_text(encoding="utf-8")
    if not text.lstrip().startswith('"linuxarm64"'):
        raise RuntimeError("Steam manifest is not a linuxarm64 manifest")
    version = re.search(r'"version"\s+"([^"]+)"', text)
    package = re.search(
        rf'"{re.escape(snapshot.archive_key)}"\s*\{{(?P<body>.*?)\n\s*\}}',
        text,
        re.DOTALL,
    )
    if version is None or version.group(1) != snapshot.manifest_version:
        raise RuntimeError("Steam manifest version does not match the committed snapshot")
    if package is None:
        raise RuntimeError("Steam manifest lacks the locked native package")
    fields = dict(re.findall(r'"([^"]+)"\s+"([^"]+)"', package.group("body")))
    if (
        fields.get("file") != snapshot.archive_file
        or fields.get("size") != str(snapshot.archive_size)
        or fields.get("sha2") != snapshot.archive_sha256
    ):
        raise RuntimeError("Steam manifest native package differs from the committed snapshot")


def normalized_member_path(name: str) -> PurePosixPath:
    path = PurePosixPath(name.replace("\\", "/"))
    if path.is_absolute() or ".." in path.parts or not path.parts:
        raise RuntimeError(f"Steam archive contains an unsafe member path: {name!r}")
    return path


def safe_link_target(member: PurePosixPath, value: bytes) -> str:
    """Accept a relative link only when it resolves inside steamrtarm64."""

    try:
        target = value.decode("utf-8")
    except UnicodeDecodeError as error:
        raise RuntimeError(f"Steam archive symlink target is not UTF-8: {member}") from error
    raw_target = PurePosixPath(target.replace("\\", "/"))
    if raw_target.is_absolute() or not raw_target.parts:
        raise RuntimeError(f"Steam archive has an unsafe symlink target: {member} -> {target!r}")
    parts = list(member.parent.parts)
    for component in raw_target.parts:
        if component in {"", "."}:
            continue
        if component == "..":
            if len(parts) <= 1:
                raise RuntimeError(
                    f"Steam archive symlink escapes steamrtarm64: {member} -> {target!r}"
                )
            parts.pop()
        else:
            parts.append(component)
    if not parts or parts[0] != "steamrtarm64":
        raise RuntimeError(f"Steam archive symlink escapes steamrtarm64: {member} -> {target!r}")
    return target


def is_aarch64_elf(path: Path) -> bool:
    header = path.read_bytes()[:20]
    return (
        len(header) >= 20
        and header[:4] == ELF_MAGIC
        and header[4] == ELFCLASS64
        and header[5] == ELFDATA2LSB
        and int.from_bytes(header[18:20], "little") == EM_AARCH64
    )


def stage_archive(snapshot: SteamSnapshot, archive: Path, output: Path) -> None:
    """Safely extract the locked native package, atomically on first stage."""

    if output.exists():
        verify_stage(snapshot, output)
        return
    output.parent.mkdir(parents=True, exist_ok=True)
    temporary = Path(tempfile.mkdtemp(prefix=f".{output.name}.", dir=output.parent))
    try:
        with zipfile.ZipFile(archive) as package:
            files: set[PurePosixPath] = set()
            for member in package.infolist():
                path = normalized_member_path(member.filename)
                if path.parts[0] != "steamrtarm64":
                    raise RuntimeError(
                        "Steam native package contains a member outside steamrtarm64: "
                        f"{member.filename!r}"
                    )
                mode = member.external_attr >> 16
                destination = temporary.joinpath(*path.parts)
                if member.is_dir() or member.filename.endswith(("/", "\\")):
                    destination.mkdir(parents=True, exist_ok=True)
                    continue
                if path in files:
                    raise RuntimeError(f"Steam archive duplicates member path: {path}")
                files.add(path)
                destination.parent.mkdir(parents=True, exist_ok=True)
                if stat.S_ISLNK(mode):
                    destination.symlink_to(safe_link_target(path, package.read(member)))
                    continue
                with package.open(member) as source, destination.open("xb") as target:
                    shutil.copyfileobj(source, target)
                if is_aarch64_elf(destination) or destination.suffix == ".sh":
                    destination.chmod(0o755)
                else:
                    destination.chmod(0o644)
        write_stage_metadata(snapshot, temporary)
        verify_stage(snapshot, temporary)
        temporary.rename(output)
    except BaseException:
        shutil.rmtree(temporary, ignore_errors=True)
        raise


def verify_stage(snapshot: SteamSnapshot, output: Path) -> None:
    steam = output / EXPECTED_TARGET
    if not steam.is_file():
        raise RuntimeError(f"Steam stage lacks {EXPECTED_TARGET}")
    if not is_aarch64_elf(steam):
        raise RuntimeError(f"Steam stage executable is not ELF64 AArch64: {steam}")
    if not steam.stat().st_mode & stat.S_IXUSR:
        raise RuntimeError(f"Steam stage executable is not executable: {steam}")
    metadata = output / "asterion-steam-stage.lock"
    expected = (
        f"manifest_version={snapshot.manifest_version}\n"
        f"archive_file={snapshot.archive_file}\n"
        f"archive_sha256={snapshot.archive_sha256}\n"
    )
    if not metadata.is_file() or metadata.read_text() != expected:
        raise RuntimeError(f"Steam stage metadata does not match the committed snapshot: {metadata}")


def write_stage_metadata(snapshot: SteamSnapshot, output: Path) -> None:
    (output / "asterion-steam-stage.lock").write_text(
        f"manifest_version={snapshot.manifest_version}\n"
        f"archive_file={snapshot.archive_file}\n"
        f"archive_sha256={snapshot.archive_sha256}\n"
    )


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--lock", type=Path, required=True)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("verify-lock")
    manifest_command = commands.add_parser("verify-manifest")
    manifest_command.add_argument("--manifest", type=Path, required=True)
    archive_command = commands.add_parser("verify-archive")
    archive_command.add_argument("--archive", type=Path, required=True)
    stage_command = commands.add_parser("stage")
    stage_command.add_argument("--archive", type=Path, required=True)
    stage_command.add_argument("--output", type=Path, required=True)
    stage_command.add_argument("--verify-only", action="store_true")
    arguments = parser.parse_args()

    snapshot = load_snapshot(arguments.lock)
    if arguments.command == "verify-lock":
        return
    if arguments.command == "verify-manifest":
        verify_manifest_snapshot(snapshot, arguments.manifest)
        return
    verify_archive(snapshot, arguments.archive)
    if arguments.command == "verify-archive":
        return
    if arguments.verify_only:
        verify_stage(snapshot, arguments.output)
    else:
        stage_archive(snapshot, arguments.archive, arguments.output)


if __name__ == "__main__":
    try:
        main()
    except (OSError, RuntimeError, tomllib.TOMLDecodeError, zipfile.BadZipFile) as error:
        raise SystemExit(f"ASTERION_STEAM_STAGE_FAILED:{error}")
