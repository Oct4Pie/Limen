"""Frozen Proton outputs must relocate without leaking or weakening hashes."""
import hashlib
from pathlib import Path
import tempfile
import unittest

from tools.proton_portable_data import normalize_lock


class PortableArtifactLockTests(unittest.TestCase):
    def test_absolute_records_relocate_and_corrupt_or_escaping_records_fail(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            output = root / "output"
            output.mkdir()
            payload = output / "files/payload.dll"
            payload.parent.mkdir()
            payload.write_bytes(b"frozen bytes")
            digest = hashlib.sha256(payload.read_bytes()).hexdigest()
            lock = output / "artifacts.lock"
            lock.write_text(digest + "  " + str(payload) + "\n")
            normalize_lock(output)
            expected = digest + "  files/payload.dll\n"
            self.assertEqual(lock.read_text(), expected)
            normalize_lock(output)
            self.assertEqual(lock.read_text(), expected)
            moved = root / "relocated"
            output.rename(moved)
            normalize_lock(moved)
            self.assertEqual((moved / "artifacts.lock").read_text(), expected)
            (moved / "files/payload.dll").write_bytes(b"changed")
            with self.assertRaises(ValueError):
                normalize_lock(moved)
            for name in ("../outside", str(root / "outside")):
                (moved / "artifacts.lock").write_text(digest + "  " + name + "\n")
                with self.assertRaises(ValueError):
                    normalize_lock(moved)


if __name__ == "__main__":
    unittest.main()
