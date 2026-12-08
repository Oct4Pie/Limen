"""Offline Alpine initrd inventory fixtures; never execute guest programs."""
from collections import defaultdict
import gzip
import hashlib
import io
import json
from pathlib import Path
import tarfile
import tempfile
import unittest
from unittest.mock import patch

from tools import alpine_initrd_notices as alpine
from tools import third_party_notices as notices

ROOT = Path(__file__).resolve().parents[2]
RESULTS = ROOT / "build/results/test-scratch/initrd-notices"


def cpio(entries):
    result = bytearray()
    for index, (name, data, mode) in enumerate([*entries, ("TRAILER!!!", b"", 0)]):
        encoded = name.encode() + b"\0"
        fields = [index, mode, 0, 0, 1, 0, len(data), 0, 0, 0, 0, len(encoded), 0]
        result.extend(b"070701" + b"".join(f"{field:08x}".encode() for field in fields))
        result.extend(encoded)
        result.extend(b"\0" * (-len(result) % 4))
        result.extend(data)
        result.extend(b"\0" * (-len(result) % 4))
    return bytes(result)


class AlpineNoticeTests(unittest.TestCase):
    def setUp(self):
        RESULTS.mkdir(parents=True, exist_ok=True)
        temporary = tempfile.TemporaryDirectory(dir=RESULTS)
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)

    def initrd(self, entries):
        path = self.root / "initrd.gz"
        path.write_bytes(gzip.compress(cpio(entries)))
        return path

    def test_cpio_preserves_bytes_without_extracting_guest_symlinks(self):
        image = self.initrd([("./usr/bin/busybox", b"ELF\0\xff", 0o100755),
                             ("./bin", b"/usr/bin", 0o120777)])
        rows = alpine.read_newc(image)
        self.assertEqual(rows["usr/bin/busybox"]["data"], b"ELF\0\xff")
        self.assertEqual(rows["bin"]["data"], b"/usr/bin")
        self.assertFalse((self.root / "usr").exists())

    def test_cpio_rejects_traversal_duplicate_and_truncation(self):
        for entries in ([("../escape", b"x", 0o100644)],
                        [("/absolute", b"x", 0o100644)],
                        [("name", b"x", 0o100644), ("./name", b"y", 0o100644)]):
            with self.subTest(entries=entries), self.assertRaises(ValueError):
                alpine.read_newc(self.initrd(entries))
        image = self.initrd([("name", b"content", 0o100644)])
        raw = gzip.decompress(image.read_bytes())
        image.write_bytes(gzip.compress(raw[:120]))
        with self.assertRaises(ValueError):
            alpine.read_newc(image)

    def test_cpio_rejects_second_archive_and_decompression_limit(self):
        image = self.initrd([("name", b"x", 0o100644)])
        image.write_bytes(gzip.compress(gzip.decompress(image.read_bytes()) + cpio([])))
        with self.assertRaisesRegex(ValueError, "additional"):
            alpine.read_newc(image)
        image = self.initrd([("name", b"x", 0o100644)])
        with patch.object(alpine, "MAX_CPIO_BYTES", 10):
            with self.assertRaisesRegex(ValueError, "size limit"):
                alpine.read_newc(image)

    def test_apk_identity_requires_actual_matching_bytes(self):
        apk = self.root / "fixture.apk"
        data = b"guest executable\0"
        metadata = b"pkgname = fixture\npkgver = 1.2-r0\norigin = fixture\ncommit = " + b"a" * 40 + b"\n"
        with tarfile.open(apk, "w:gz") as archive:
            for name, body in ((".PKGINFO", metadata), ("bin/fixture", data),
                               (".post-install", b"exit 99\n")):
                member = tarfile.TarInfo(name)
                member.size = len(body)
                archive.addfile(member, io.BytesIO(body))
        wanted = defaultdict(list)
        wanted[hashlib.sha256(data).hexdigest()].append(("usr/bin/fixture", data))
        row = alpine.apk_matches(apk, wanted)
        self.assertEqual(row["matches"][0]["apk_member"], "bin/fixture")
        self.assertEqual(row["metadata"], metadata)
        self.assertIsNone(alpine.apk_matches(apk, {}))
        wanted[hashlib.sha256(data).hexdigest()] = [("usr/bin/fixture", b"changed")]
        self.assertIsNone(alpine.apk_matches(apk, wanted))

    def test_source_recipe_must_match_pinned_git_blob(self):
        directory = self.root / "source"
        directory.mkdir()
        original = b'pkgver=1.2\nlicense="MIT"\n'
        (directory / "APKBUILD").write_bytes(original)
        blob = hashlib.sha1(b"blob " + str(len(original)).encode() + b"\0" + original).hexdigest()
        commit = "a" * 40
        listing = self.root / "listing.json"
        listing.write_text(json.dumps([dict(name="APKBUILD", type="file", sha=blob,
            download_url=f"https://raw.githubusercontent.com/alpinelinux/aports/{commit}/main/fixture/APKBUILD")]))
        source = dict(aports_commit=commit, aports_listing=str(listing),
                      aports_directory=str(directory), source_archives=[])
        (directory / "APKBUILD").write_bytes(b"changed")
        collector = notices.Collector(self.root, self.root / "output", {"components": {}})
        with self.assertRaisesRegex(ValueError, "Git blob"):
            alpine.collect_source(collector, "fixture", commit, source)

    def source_fixture(self):
        directory = self.root / "source"
        directory.mkdir()
        original = b'license="GPL-2.0-only"\n'
        (directory / "APKBUILD").write_bytes(original)
        commit = "a" * 40
        blob = hashlib.sha1(b"blob " + str(len(original)).encode() + b"\0" + original).hexdigest()
        listing = self.root / "listing.json"
        listing.write_text(json.dumps([dict(name="APKBUILD", type="file", sha=blob,
            download_url=f"https://raw.githubusercontent.com/alpinelinux/aports/{commit}/main/fixture/APKBUILD")]))
        text = self.root / "licence.txt"
        text.write_bytes(b"Original licence bytes\n")
        source = dict(aports_commit=commit, aports_listing=str(listing),
            aports_directory=str(directory), source_archives=[], notice_review_required=True,
            supplemental_notices=[dict(license="GPL-2.0-only", path=str(text),
                sha256=hashlib.sha256(text.read_bytes()).hexdigest(),
                url="https://www.gnu.org/licenses/old-licenses/gpl-2.0.txt",
                checked_at="2026-10-23", scope="The selected fixture executable")])
        return source, commit, text

    def test_supplement_preserves_original_bytes_and_requires_scope_review(self):
        source, commit, original = self.source_fixture()
        collector = notices.Collector(self.root, self.root / "output", {"components": {}})
        paths = alpine.collect_source(collector, "fixture", commit, source)
        self.assertEqual((collector.output / paths[0]).read_bytes(), original.read_bytes())
        self.assertEqual(collector.gaps[0]["kind"], "inline_notice_applicability_review")
        source["notice_review"] = dict(checked_at="2026-10-23", scope="Selected member",
                                     sources=["https://example.test/pinned-source"])
        second = notices.Collector(self.root, self.root / "reviewed", {"components": {}})
        alpine.collect_source(second, "fixture", commit, source)
        self.assertEqual(second.gaps, [])

    def test_supplement_rejects_changed_original_text(self):
        source, commit, original = self.source_fixture()
        original.write_bytes(b"replacement text")
        collector = notices.Collector(self.root, self.root / "output", {"components": {}})
        with self.assertRaisesRegex(ValueError, "recorded original bytes"):
            alpine.collect_source(collector, "fixture", commit, source)

    def kernel_fixture(self, pkgrel="0", built=b"CONFIG_A=y\n# CONFIG_B is not set\nCONFIG_C=m\n"):
        import shutil
        import zipfile
        if not shutil.which("7z"):
            self.skipTest("7z is required to read the release image")
        directory = self.root / "linux-lts"
        directory.mkdir()
        commit = "b" * 40
        source = self.root / "linux-1.0.tar.gz"
        with tarfile.open(source, "w:gz") as archive:
            member = tarfile.TarInfo("linux-1.0/COPYING")
            member.size = 8
            archive.addfile(member, io.BytesIO(b"GPL-2.0\n"))
        sha512 = hashlib.sha512(source.read_bytes()).hexdigest()
        files = {"APKBUILD": f"pkgver=1.0\npkgrel={pkgrel}\nsha512sums=\"\n{sha512}  linux-1.0.tar.gz\n\"\n".encode(),
                 "virt.aarch64.config": b"CONFIG_A=y\n# CONFIG_B is not set\n"}
        listing = []
        for name, data in files.items():
            (directory / name).write_bytes(data)
            listing.append(dict(name=name, type="file",
                sha=hashlib.sha1(b"blob " + str(len(data)).encode() + b"\0" + data).hexdigest(),
                download_url=f"https://raw.githubusercontent.com/alpinelinux/aports/{commit}/main/linux-lts/{name}"))
        (self.root / "listing.json").write_text(json.dumps(listing))
        modloop = b"squashfs fixture"
        image = self.root / "release.iso"
        with zipfile.ZipFile(image, "w") as archive:
            archive.writestr("boot/modloop-virt", modloop)
            archive.writestr("boot/config-1.0-0-virt", built)
        record = dict(origin="linux-lts", flavor="virt", arch="aarch64", aports_commit=commit,
                      aports_directory=str(directory), aports_listing=str(self.root / "listing.json"),
                      source_archives=[dict(path=str(source), url="https://example.test/linux-1.0.tar.gz",
                                            sha512=sha512)], release_image=dict(path=str(image),
                      sha256=hashlib.sha256(image.read_bytes()).hexdigest()))
        return record, hashlib.sha256(modloop).hexdigest()

    def test_kernel_packaging_binds_release_config_and_modloop(self):
        record, modloop = self.kernel_fixture()
        collector = notices.Collector(self.root, self.root / "output", {"components": {}})
        _, packaging = alpine.kernel_packaging(collector, record, modloop, ["1.0-0-virt"])
        self.assertEqual(packaging["release"], "1.0-0-virt")
        self.assertEqual((collector.output / packaging["config"]["path"]).read_bytes(),
                         b"CONFIG_A=y\n# CONFIG_B is not set\nCONFIG_C=m\n")
        self.assertEqual(collector.gaps, [])
        self.assertEqual(packaging["release_image"]["path"], "build/input/release.iso")

    def test_kernel_packaging_rejects_other_state(self):
        cases = ((dict(), "b" * 64, ["1.0-0-virt"], "modloop"),
                 (dict(pkgrel="1"), None, ["1.0-0-virt"], "module release"),
                 (dict(built=b"CONFIG_A=m\n"), None, ["1.0-0-virt"], "CONFIG_A"))
        for index, (options, modloop, releases, message) in enumerate(cases):
            with self.subTest(message=message):
                self.root = self.root.parent / f"{self.root.name}-{index}"
                self.root.mkdir()
                self.addCleanup(__import__("shutil").rmtree, self.root)
                record, actual = self.kernel_fixture(**options)
                collector = notices.Collector(self.root, self.root / "output", {"components": {}})
                with self.assertRaisesRegex(ValueError, message):
                    alpine.kernel_packaging(collector, record, modloop or actual, releases)


    def test_inventory_inputs_use_neutral_locators(self):
        record = dict(aports_commit="a" * 40, aports_directory=str(self.root / "work/aports/busybox"),
                      aports_listing=str(self.root / "work/aports/busybox-aaaa.json"),
                      source_archives=[dict(path=str(self.root / "distfiles/busybox-1.37.0.tar.bz2"),
                                            url="https://busybox.net/downloads/busybox-1.37.0.tar.bz2",
                                            sha512="b" * 128)],
                      release_image=dict(path="/elsewhere/alpine-virt.iso", sha256="c" * 64))
        public = alpine.public_inputs(record)
        self.assertEqual(public["aports_directory"], "build/input/busybox")
        self.assertEqual(public["aports_listing"], "build/input/busybox-aaaa.json")
        self.assertEqual(public["source_archives"][0]["path"], "build/input/busybox-1.37.0.tar.bz2")
        self.assertEqual(public["source_archives"][0]["url"], record["source_archives"][0]["url"])
        self.assertEqual(public["release_image"], dict(path="build/input/alpine-virt.iso", sha256="c" * 64))
        self.assertEqual(record["aports_directory"], str(self.root / "work/aports/busybox"))
        output = self.root / "output"
        output.mkdir()
        alpine.write_inventory(output, dict(components=[dict(source_preparation=public)]), {str(self.root)})
        self.assertNotIn(str(self.root), (output / "inventory.json").read_text())
        with self.assertRaisesRegex(ValueError, "local path"):
            alpine.write_inventory(output, dict(components=[dict(source_preparation=record)]), {str(self.root)})

    def test_recipe_snapshot_reads_the_selected_tree(self):
        tree = self.root / "public"
        for index, relative in enumerate(alpine.RECIPES):
            (tree / relative).parent.mkdir(parents=True, exist_ok=True)
            (tree / relative).write_bytes(b"public %d\n" % index)
        alpine.snapshot_recipes(self.root / "output", tree)
        for index, relative in enumerate(alpine.RECIPES):
            self.assertEqual((self.root / "output/recipes/limen" / relative).read_bytes(), b"public %d\n" % index)
