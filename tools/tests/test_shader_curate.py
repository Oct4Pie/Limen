"""Master recordings grow only by agreed or trusted entries, by appending."""
import base64
import hashlib
from pathlib import Path
import struct
import subprocess
import tempfile
import unittest

import shader_curate as curate
import shader_packages as shaders


class Curate(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)

    def tearDown(self):
        self.temp.cleanup()

    def capture(self, name, entries, application=b"app", device="game.exe"):
        folder = self.root / name
        folder.mkdir()
        (folder / "profile.json").write_text('{"application":{"name":"%s"},"session":"%s","process":1}' % (device, name))
        (folder / "complete.json").write_text('{"closed":true}')
        body = curate.HEADER
        for tag, key, payload in [(0, hashlib.sha256(application).hexdigest()[:16], application)] + entries:
            body += ("%024x" % tag + key).encode() + struct.pack("<IIII", len(payload), 1, 0, len(payload)) + payload
        (folder / "recording.foz").write_bytes(body)
        return folder

    def keys(self, folder):
        return [k for k, tag, _ in curate.entries(folder / "recording.foz") if tag != 0]

    def test_entries_need_agreeing_senders(self):
        a = self.capture("a", [(6, "1" * 16, b"p1"), (6, "2" * 16, b"p2")])
        b = self.capture("b", [(6, "1" * 16, b"p1"), (6, "3" * 16, b"p3")])
        c = self.capture("c", [(6, "3" * 16, b"DIFFERENT")])
        chosen = curate.agreed([(a, "s1"), (b, "s2")], 2)
        self.assertEqual(sorted(chosen), [("%024x" % 6 + "1" * 16).encode()])
        # The same sender twice is still one sender.
        self.assertEqual(curate.agreed([(a, "s1"), (b, "s1")], 2), {})
        # Unknown senders count together as one.
        self.assertEqual(curate.agreed([(a, None), (b, None)], 2), {})
        # Conflicting bytes for a key keep it out entirely.
        self.assertNotIn(("%024x" % 6 + "3" * 16).encode(), curate.agreed([(b, "s1"), (c, "s2"), (b, "s3")], 2))

    def test_master_grows_by_appending_and_skips_other_devices(self):
        master = self.root / "master"
        seed = self.capture("seed", [(6, "1" * 16, b"p1")])
        one = self.capture("u1", [(6, "1" * 16, b"p1"), (6, "2" * 16, b"p2")], application=b"other-app-info")
        two = self.capture("u2", [(6, "2" * 16, b"p2"), (6, "4" * 16, b"p4")])
        other = self.capture("u3", [(6, "2" * 16, b"p2")], device="other.exe")
        report = curate.curate(master, [(one, "s1"), (two, "s2"), (other, "s3")], trusted=[seed], min_sources=2)
        self.assertEqual((report["pipelines_before"], report["pipelines_after"], report["agreed_new_entries"], report["matching_uploads"]), (1, 2, 1, 2))
        first = (master / "recording.foz").read_bytes()
        self.assertEqual(sum(1 for _, tag, _ in curate.entries(master / "recording.foz") if tag == 0), 1)
        # A trusted capture joins whole; old bytes stay a prefix.
        extra = self.capture("t2", [(6, "5" * 16, b"p5")])
        report = curate.curate(master, [], trusted=[extra])
        self.assertEqual(report["pipelines_after"], 3)
        self.assertTrue((master / "recording.foz").read_bytes().startswith(first))
        self.assertEqual(shaders.pipeline_count(master / "recording.foz"), 3)

    def test_empty_master_needs_a_seed_or_trusted_capture(self):
        upload = self.capture("u", [(6, "1" * 16, b"p1")])
        with self.assertRaises(ValueError):
            curate.curate(self.root / "master", [(upload, "s1")])

    def test_seed_from_a_package_recording(self):
        key_file = self.root / "key.pem"
        with key_file.open("wb") as out:
            subprocess.run([shaders.OPENSSL, "genpkey", "-algorithm", "ED25519"], stdout=out, check=True)
        key_file.chmod(0o600)
        raw = subprocess.check_output([shaders.OPENSSL, "pkey", "-in", str(key_file), "-pubout", "-outform", "DER"])
        public = self.root / "public"
        public.write_bytes(base64.b64encode(raw[-32:]))
        capture = self.capture("cap", [(6, "1" * 16, b"p1")])
        air = self.root / "air" / "mesa_shader_cache" / "aa"
        air.mkdir(parents=True)
        (air / ("1" * 62)).write_bytes(b"AIR")
        key = dict(steam_app_id=570, build_id="100", route="dxvk-kosmickrisp", codegen_identity="a" * 64, converter_sha256="b" * 64,
                   translator_revision="c" * 40, venus_revision="d" * 40, transport_revision="e" * 40,
                   device_profile_sha256=shaders.digest(capture / "profile.json"), runtime_sha256="1" * 64)
        package = self.root / "old.limenshaders"
        shaders.build(key, capture, self.root / "air", package, signing_key=key_file, public=public)
        seeded = curate.seed(self.root / "master", package, public)
        self.assertEqual(seeded["build_id"], "100")
        self.assertEqual((self.root / "master" / "recording.foz").read_bytes(), (capture / "recording.foz").read_bytes())


if __name__ == "__main__":
    unittest.main()
