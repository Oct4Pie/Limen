"""Piece publication: append-only chunks, compaction, coverage guard."""
import base64
import hashlib
import json
from pathlib import Path
import struct
import subprocess
import tempfile
import unittest
from unittest.mock import patch
import urllib.error

import shader_packages as shaders
import shader_pieces as pieces


SIGN, VERIFY_DOCUMENT, VERIFY = shaders.sign, shaders.verify_document, shaders.verify


def air(n):
    return f"air/mesa_shader_cache/{n:02x}/" + f"{n:062x}"


class Planning(unittest.TestCase):
    def test_families_and_chunk_round_trip(self):
        self.assertEqual(pieces.gpu_family("Apple M5 Max"), "apple10")
        self.assertEqual(pieces.gpu_family("Apple M2"), "apple8")
        with self.assertRaises(ValueError):
            pieces.gpu_family("Intel Core i9")
        data = pieces.chunk_bytes([(air(1), b"one"), (air(2), b"two!")])
        files = pieces.chunk_header(data)
        self.assertEqual([f["path"] for f in files], [air(1), air(2)])
        self.assertEqual(files[1]["sha256"], hashlib.sha256(b"two!").hexdigest())
        with self.assertRaises(ValueError):
            pieces.chunk_header(data + b"x")

    def test_updates_append_only_new_entries_then_compact(self):
        first = {air(1): b"a", air(2): b"b"}
        kept, added = pieces.plan(first, [], {})
        self.assertEqual((kept, len(added)), ([], 1))
        chunk = dict(sha256=hashlib.sha256(added[0]).hexdigest(), size=len(added[0]), files=2)
        known = {f["path"]: f["sha256"] for f in pieces.chunk_header(added[0])}
        # Same entries again: nothing new to send.
        self.assertEqual(pieces.plan(first, [chunk], known), ([chunk], []))
        # One new entry: the old chunk stays, one small chunk is added.
        kept, added = pieces.plan({**first, air(3): b"c"}, [chunk], known)
        self.assertEqual(kept, [chunk])
        self.assertEqual([f["path"] for f in pieces.chunk_header(added[0])], [air(3)])
        # Too many chunks: everything is rewritten together.
        many = [dict(chunk, sha256=f"{i:064x}") for i in range(pieces.COMPACT_AFTER)]
        kept, added = pieces.plan({**first, air(3): b"c"}, many, known)
        self.assertEqual(kept, [])
        self.assertEqual(sum(len(pieces.chunk_header(c)) for c in added), 3)

    def test_split_respects_chunk_limit(self):
        groups = pieces.split([(air(i), b"x" * 10) for i in range(5)], limit=25)
        self.assertEqual([len(g) for g in groups], [2, 2, 1])


class Publication(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)
        self.key = self.root / "key.pem"
        with self.key.open("wb") as out:
            subprocess.run([shaders.OPENSSL, "genpkey", "-algorithm", "ED25519"], stdout=out, check=True)
        self.key.chmod(0o600)
        raw = subprocess.check_output([shaders.OPENSSL, "pkey", "-in", str(self.key), "-pubout", "-outform", "DER"])
        self.public = self.root / "public"
        self.public.write_bytes(base64.b64encode(raw[-32:]))
        self.store = {}

    def tearDown(self):
        self.temp.cleanup()

    def recording(self, folder, entries):
        folder.mkdir(parents=True)
        (folder / "profile.json").write_text('{"application":{"name":"game.exe"},"session":"s' + folder.name + '","process":1}')
        (folder / "complete.json").write_text('{"closed":true}')
        body = b"\x81FOSSILIZEDB\0\0\0\x06"
        for tag, name, payload in [(0, hashlib.sha256(folder.name.encode()).hexdigest()[:16], b"app-" + folder.name.encode())] + entries:
            body += ("%024x" % tag + name).encode() + struct.pack("<IIII", len(payload), 1, 0, len(payload)) + payload
        (folder / "recording.foz").write_bytes(body)
        return folder

    def air_dir(self, folder, names):
        for name in names:
            path = folder / "mesa_shader_cache" / name[:2] / name[2:]
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b"AIR" + name.encode())
        return folder

    def run_publish(self, package, family="apple10", force=False):
        def get(path, token=None):
            if path not in self.store:
                raise urllib.error.HTTPError(path, 404, "missing", None, None)
            return self.store[path]

        def put(name, path, content_type):
            data = Path(path).read_bytes()
            if name == "shader-packages/index2.json":
                self.store["/v1/shaders/index2"] = data
            else:
                self.store[name] = data

        def fetch(service, sha, target, size_limit=0):
            target.write_bytes(self.store["shader-packages/objects/" + sha])

        def exists(service, sha):
            return "shader-packages/objects/" + sha in self.store

        with patch.object(shaders, "get", get), patch.object(pieces, "fetch_object", fetch), patch.object(pieces, "object_exists", exists), \
                patch.object(shaders, "sign", lambda payload, key=None: SIGN(payload, self.key)), \
                patch.object(shaders, "verify_document", lambda data, public=None: VERIFY_DOCUMENT(data, self.public)), \
                patch.object(shaders, "verify", lambda p, expected=None, public=None, hygiene=False: VERIFY(p, expected, self.public, hygiene=False)):
            return pieces.publish(package, family=family, force=force, packages=shaders, put=put)

    def test_growth_sends_only_new_pieces_and_never_shrinks(self):
        first = self.recording(self.root / "one", [(6, "1" * 16, b"p1"), (6, "2" * 16, b"p2")])
        key = dict(steam_app_id=570, build_id="123", route="dxvk-kosmickrisp", codegen_identity="a" * 64, converter_sha256="b" * 64,
                   translator_revision="c" * 40, venus_revision="d" * 40, transport_revision="e" * 40,
                   device_profile_sha256=shaders.digest(first / "profile.json"), runtime_sha256="1" * 64)
        small = self.root / "small.limenshaders"
        big = self.root / "big.limenshaders"
        shaders.build(key, first, self.air_dir(self.root / "air1", ["aa" + "1" * 62, "bb" + "2" * 62]), small, signing_key=self.key, public=self.public)
        one = self.run_publish(small)
        self.assertEqual((one["chunks"], one["new_chunks"]), (1, 1))
        second = self.recording(self.root / "two", [(6, "3" * 16, b"p3")])
        shaders.build(key, [second], self.air_dir(self.root / "air2", ["cc" + "3" * 62]), big, previous=small, signing_key=self.key, public=self.public)
        two = self.run_publish(big)
        self.assertEqual((two["chunks"], two["new_chunks"], two["pipeline_count"]), (2, 1, 3))
        # The recording grew by appending, so a player can fetch only its tail.
        manifest = VERIFY_DOCUMENT(self.store["shader-packages/objects/" + two["manifest"]], self.public)
        old_manifest = VERIFY_DOCUMENT(self.store["shader-packages/objects/" + one["manifest"]], self.public)
        new_recording = self.store["shader-packages/objects/" + manifest["recording"][2]["sha256"]]
        old_recording = self.store["shader-packages/objects/" + old_manifest["recording"][2]["sha256"]]
        self.assertTrue(new_recording.startswith(old_recording))
        self.assertEqual(manifest["chunks"][0], old_manifest["chunks"][0])
        # The merged recording keeps exactly one application entry.
        self.assertEqual(new_recording.count(b"app-"), 1)
        with self.assertRaises(ValueError):
            self.run_publish(small)
        self.assertEqual(self.run_publish(small, force=True)["pipeline_count"], 2)
        index = VERIFY_DOCUMENT(self.store["/v1/shaders/index2"], self.public)
        self.assertEqual([p["gpu_family"] for p in index["packages"]], ["apple10"])
        self.run_publish(big, family="apple8")
        index = VERIFY_DOCUMENT(self.store["/v1/shaders/index2"], self.public)
        self.assertEqual(sorted(p["gpu_family"] for p in index["packages"]), ["apple10", "apple8"])


if __name__ == "__main__":
    unittest.main()
