import hashlib
from pathlib import Path
import tempfile
import unittest

from tools import public_material


def listing(*paths, base):
    return "".join(f"{hashlib.sha256(p.read_bytes()).hexdigest()}  {p.relative_to(base)}\n" for p in paths)


class ProvenanceTest(unittest.TestCase):
    def test_compiler_identity_omits_install_path(self):
        version = "Apple clang version 24.0.0\nTarget: arm64-apple-darwin26\nThread model: posix"
        record = {"toolchain": {"compiler": version + "\nInstalledDir: /opt/xcode/usr/bin"}}
        self.assertEqual(public_material.provenance(record), {"toolchain": {"compiler": version}})


class GuestLocksTest(unittest.TestCase):
    def test_checksum_lists_follow_rewritten_locks(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            layer = root / "opt/limen/frame-limiter"
            zink = root / "opt/limen/zink"
            layer.mkdir(parents=True)
            zink.mkdir(parents=True)
            (layer / "build.lock").write_text("sdk=x\n")
            (layer / "layer.so").write_bytes(b"elf")
            (layer / "artifacts.sha256").write_text(listing(layer / "layer.so", layer / "build.lock", base=layer))
            (zink / "build.lock").write_text("revision=1\n")
            (zink / "artifacts.sha256").write_text(listing(zink / "build.lock", base=root))
            public_material.guest_locks(root)
            self.assertIn("source_build_record_sha256=", (layer / "build.lock").read_text())
            self.assertEqual((layer / "artifacts.sha256").read_text(),
                             listing(layer / "layer.so", layer / "build.lock", base=layer))
            self.assertEqual((zink / "artifacts.sha256").read_text(), listing(zink / "build.lock", base=root))


if __name__ == "__main__":
    unittest.main()
