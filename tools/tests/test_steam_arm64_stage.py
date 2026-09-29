import hashlib
import importlib.util
from pathlib import Path
import sys
import tempfile
import unittest
import zipfile


MODULE_PATH = Path(__file__).resolve().parents[1] / "steam_arm64_stage.py"
SPEC = importlib.util.spec_from_file_location("steam_arm64_stage_test", MODULE_PATH)
assert SPEC and SPEC.loader
MODULE = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = MODULE
SPEC.loader.exec_module(MODULE)


def arm64_elf() -> bytes:
    header = bytearray(64)
    header[:4] = b"\x7fELF"
    header[4] = 2  # ELFCLASS64
    header[5] = 1  # ELFDATA2LSB
    header[18:20] = (183).to_bytes(2, "little")  # EM_AARCH64
    return bytes(header)


PACKAGE_NAME = "bins_linuxarm64_linuxarm64.zip.test"


def manifest_text(archive: Path) -> str:
    return (
        '"linuxarm64"\n{\n'
        '\t"version" "test-version"\n'
        '\t"bins_linuxarm64_linuxarm64"\n\t{\n'
        f'\t\t"file" "{archive.name}"\n'
        f'\t\t"size" "{archive.stat().st_size}"\n'
        f'\t\t"sha2" "{hashlib.sha256(archive.read_bytes()).hexdigest()}"\n'
        '\t}\n}\n'
    )


def lock_text(archive: Path, manifest: Path) -> str:
    return f'''schema_version = 2

[manifest]
channel = "steamdeck_publicbeta"
url = "https://client-update.steamstatic.com/steam_client_publicbeta_linuxarm64"
version = "test-version"
size = {manifest.stat().st_size}
sha256 = "{hashlib.sha256(manifest.read_bytes()).hexdigest()}"

[[package]]
key = "bins_linuxarm64_linuxarm64"
file = "{archive.name}"
size = {archive.stat().st_size}
sha256 = "{hashlib.sha256(archive.read_bytes()).hexdigest()}"
'''


class SteamArm64StageTests(unittest.TestCase):
    def make_package(self, root: Path, executable: bytes = arm64_elf()) -> Path:
        archive = root / PACKAGE_NAME
        with zipfile.ZipFile(archive, "w") as package:
            package.writestr("steamrtarm64/steam", executable)
            package.writestr("steamrtarm64/steamwebhelper.sh", "#!/bin/sh\n")
        return archive

    def make_snapshot(self, root: Path, archive: Path) -> MODULE.SteamSnapshot:
        manifest = root / "manifest.vdf"
        manifest.write_text(manifest_text(archive))
        lock = root / "snapshot.toml"
        lock.write_text(lock_text(archive, manifest))
        return MODULE.load_snapshot(lock)

    def test_committed_snapshot_names_the_native_package(self):
        root = Path(__file__).resolve().parents[2]
        snapshot = MODULE.load_snapshot(root / "config/steam-client-linuxarm64.lock.toml")
        native = next(p for p in snapshot.packages if p.key == "bins_linuxarm64_linuxarm64")
        self.assertTrue(native.file.startswith("bins_linuxarm64_linuxarm64.zip."))
        self.assertGreater(len(snapshot.packages), 30)
        MODULE.verify_manifest_snapshot(
            snapshot, root / "config/steam-client-linuxarm64.manifest.vdf"
        )

    def test_manifest_snapshot_checks_exact_native_package(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            archive = self.make_package(root)
            snapshot = self.make_snapshot(root, archive)
            manifest = root / "manifest.vdf"
            MODULE.verify_manifest_snapshot(snapshot, manifest)
            manifest.write_text(manifest.read_text().replace('"sha2"', '"sha3"'))
            with self.assertRaisesRegex(RuntimeError, "SHA-256"):
                MODULE.verify_manifest_snapshot(snapshot, manifest)

    def test_stage_accepts_exact_archive_and_aarch64_steam(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            archive = self.make_package(root)
            snapshot = self.make_snapshot(root, archive)
            MODULE.verify_archive(snapshot.packages[0], archive)
            output = root / "stage"
            MODULE.stage_packages(snapshot, root, root / "manifest.vdf", output)
            self.assertTrue(MODULE.is_aarch64_elf(output / "steamrtarm64/steam"))
            self.assertTrue((output / "steamrtarm64/steam").stat().st_mode & 0o100)
            MODULE.verify_stage(snapshot, output, root, root / "manifest.vdf")

    def test_stage_rejects_x86_steam_even_when_archive_hash_matches(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            x86 = bytearray(arm64_elf())
            x86[18:20] = (62).to_bytes(2, "little")  # EM_X86_64
            archive = self.make_package(root, bytes(x86))
            snapshot = self.make_snapshot(root, archive)
            with self.assertRaisesRegex(RuntimeError, "not ELF64 AArch64"):
                MODULE.stage_packages(snapshot, root, root / "manifest.vdf", root / "stage")

    def test_changed_archive_fails_before_extraction(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            archive = self.make_package(root)
            snapshot = self.make_snapshot(root, archive)
            archive.write_bytes(b"changed")
            with self.assertRaisesRegex(RuntimeError, "size mismatch"):
                MODULE.verify_archive(snapshot.packages[0], archive)

    def test_archive_member_escaping_client_root_is_rejected(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            archive = root / PACKAGE_NAME
            with zipfile.ZipFile(archive, "w") as package:
                package.writestr("steamrtarm64/steam", arm64_elf())
                package.writestr("../outside", b"not allowed")
            snapshot = self.make_snapshot(root, archive)
            with self.assertRaisesRegex(RuntimeError, "unsafe member path"):
                MODULE.stage_packages(snapshot, root, root / "manifest.vdf", root / "stage")

    def test_relative_library_symlink_is_preserved_but_escape_is_rejected(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            archive = root / PACKAGE_NAME
            with zipfile.ZipFile(archive, "w") as package:
                package.writestr("steamrtarm64/steam", arm64_elf())
                link = zipfile.ZipInfo("steamrtarm64/libs/libsteam.so")
                link.create_system = 3
                link.external_attr = (0o120777 << 16)
                package.writestr(link, "libsteam.so.1")
                package.writestr("steamrtarm64/libs/libsteam.so.1", b"library")
            snapshot = self.make_snapshot(root, archive)
            output = root / "stage"
            MODULE.stage_packages(snapshot, root, root / "manifest.vdf", output)
            self.assertTrue((output / "steamrtarm64/libs/libsteam.so").is_symlink())

            escaping = root / PACKAGE_NAME
            escaping.unlink()
            with zipfile.ZipFile(escaping, "w") as package:
                package.writestr("steamrtarm64/steam", arm64_elf())
                link = zipfile.ZipInfo("steamrtarm64/libs/bad")
                link.create_system = 3
                link.external_attr = (0o120777 << 16)
                package.writestr(link, "../../../outside")
            escaping_snapshot = self.make_snapshot(root, escaping)
            with self.assertRaisesRegex(RuntimeError, "escapes the client root"):
                MODULE.stage_packages(
                    escaping_snapshot, root, root / "manifest.vdf", root / "escaping-stage"
                )


if __name__ == "__main__":
    unittest.main()
