"""The curator uses only uploads for its app's shader runtime and grows only trusted masters."""
import hashlib
import json
from pathlib import Path
import struct
import tempfile
import unittest

import shader_curate as curate
import shader_curator as curator

ROUTES = {"dxvk-kosmickrisp": "7" * 64, "vkd3d-proton-kosmickrisp": "8" * 64, "venus-kosmickrisp": "9" * 64}


class Curator(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)
        self.quarantine = self.root / "quarantine"

    def tearDown(self):
        self.temp.cleanup()

    def capture(self, folder, entries, device="game.exe"):
        folder.mkdir(parents=True)
        (folder / "profile.json").write_text('{"application":{"name":"%s"},"session":"%s","process":1}' % (device, folder.name))
        (folder / "complete.json").write_text('{"closed":true}')
        body = curate.HEADER
        for tag, key, payload in [(0, hashlib.sha256(b"app").hexdigest()[:16], b"app")] + entries:
            body += ("%024x" % tag + key).encode() + struct.pack("<IIII", len(payload), 1, 0, len(payload)) + payload
        (folder / "recording.foz").write_bytes(body)
        return folder

    def upload(self, name, entries, source, runtime=ROUTES["dxvk-kosmickrisp"], uploaded="2026-12-04", **meta):
        folder = self.capture(self.quarantine / name, entries)
        (folder / "quarantine.json").write_text(json.dumps(dict(
            dict(schema_version=1, steam_app_id=570, build_id="123", route="dxvk-kosmickrisp", profile_sha256="0" * 64),
            source=source, shader_runtime=runtime, uploaded=uploaded, untrusted=True, **meta)))
        return folder

    def test_only_this_apps_runtime_and_dated_untagged_uploads_are_used(self):
        self.upload("a", [], "s1")
        self.upload("b", [], "s2", runtime="1" * 64)
        self.upload("c", [], "s3", runtime=None, uploaded="2026-11-30")
        self.upload("d", [], "s4", runtime=None, uploaded="2026-12-02")
        self.upload("e", [], "s5", route="vkd3d-proton-kosmickrisp")
        used, skipped = curator.uploads(self.quarantine, ROUTES)
        self.assertEqual([f.name for f, _ in used], ["a"])
        self.assertEqual(skipped, {"other shader runtime": 2, "untagged": 2})
        used, _ = curator.uploads(self.quarantine, ROUTES, untagged_since="2026-12-01")
        self.assertEqual([f.name for f, _ in used], ["a", "d"])
        used, skipped = curator.uploads(self.quarantine, ROUTES, games={730})
        self.assertEqual((used, skipped), ([], {"other game": 5}))

    def test_uploads_grow_only_a_trusted_master(self):
        p1, p2 = (6, "1" * 16, b"p1"), (6, "2" * 16, b"p2")
        self.upload("a", [p1, p2], "s1")
        self.upload("b", [p2], "s2")
        work = self.root / "work"
        report = curator.grow(work, self.quarantine, ROUTES)
        self.assertIn("needs a trusted capture", report["groups"][0]["state"])
        self.assertFalse((work / "masters").exists())
        trusted = self.capture(self.root / "prepare" / "570" / "recording", [p1])
        report = curator.grow(work, self.quarantine, ROUTES, trusted=[trusted])
        group = report["groups"][0]
        self.assertEqual((group["pipelines_before"], group["pipelines_after"], group["state"]), (1, 2, "replay"))
        # Published coverage makes an unchanged master a no-op.
        (work / "masters" / (group["group"] + ".published.json")).write_text('{"pipelines":2}')
        self.assertEqual(curator.grow(work, self.quarantine, ROUTES, trusted=[trusted])["groups"][0]["state"], "unchanged")
        # Another device's capture is not a base for this group.
        other = self.capture(self.root / "other" / "570" / "recording", [p1], device="other.exe")
        self.assertIn("needs", curator.grow(self.root / "work2", self.quarantine, ROUTES, trusted=[other])["groups"][0]["state"])

    def test_keys_name_the_route_identity_or_the_legacy_package(self):
        import shader_packages as packages
        import shader_prepare
        package = self.root / "runtime.tar.zst"
        package.write_bytes(b"runtime")
        config = self.root / "Limen.app/Contents/Resources/config"
        config.mkdir(parents=True)
        (config / "runtime-requirement.json").write_text(json.dumps({"package_sha256": packages.digest(package)}))
        (config / "guest-graphics-provenance.json").write_text(json.dumps(
            {"components": {}, "shader_runtime": {"schema_version": 1, "routes": ROUTES}}))
        pins = dict(codegen_identity="a" * 64, converter_sha256="b" * 64, venus_revision="d" * 40,
                    transport_revision="e" * 40, translator_revisions={r: "c" * 40 for r in ROUTES})
        components = self.root / "components.json"
        components.write_text(json.dumps(pins))
        runtime, loaded = shader_prepare.inputs(self.root / "Limen.app", package, components)
        profile = self.capture(self.root / "cap", []) / "profile.json"
        key = shader_prepare.identity(loaded, 570, "123", "DXVK", profile)
        packages.valid_key(key)
        self.assertEqual(key["runtime_sha256"], ROUTES["dxvk-kosmickrisp"])
        self.assertEqual(shader_prepare.identity(loaded, 570, "123", "DXVK", profile, legacy=True)["runtime_sha256"], runtime)
        # Pins naming another runtime package are refused.
        components.write_text(json.dumps(dict(pins, runtime_sha256="1" * 64)))
        with self.assertRaises(ValueError):
            shader_prepare.inputs(self.root / "Limen.app", package, components)

    def test_run_needs_the_key_and_can_key_on_the_upload_build(self):
        import argparse
        from unittest import mock
        import shader_packages as packages
        import shader_prepare
        p1, p2 = (6, "1" * 16, b"p1"), (6, "2" * 16, b"p2")
        self.upload("a", [p1, p2], "s1")
        self.upload("b", [p2], "s2")
        trusted = self.capture(self.root / "prepare" / "570" / "recording", [p1])
        args = argparse.Namespace(command="run", app=self.root / "Limen.app", runtime_package=self.root / "r",
                                  components=self.root / "c.json", quarantine=self.quarantine, work=self.root / "work",
                                  source_state=self.root / "source", seed=[], trusted=[trusted], games=None,
                                  min_sources=2, untagged_since=None, codegen=None, legacy=False,
                                  upload_build=True, allow_build_seed=False)
        with mock.patch.object(packages, "KEY", self.root / "missing.key"):
            with self.assertRaisesRegex(ValueError, "signing key"):
                curator.run(args)
        key = self.root / "key"
        key.write_text("k")
        seen = {}

        def replay(appid, master, source, app, package, components, out, build=None):
            seen["build"] = build
            out.mkdir(parents=True)
            (out / "replay.log").write_text("LIMEN_FOSSILIZE_PROFILE_ERROR unsupported-core-feature\n")
            raise ValueError("stop")
        pins = dict(codegen_identity="a" * 64, shader_runtime=ROUTES)
        with mock.patch.object(packages, "KEY", key), \
                mock.patch.object(shader_prepare, "inputs", return_value=("f" * 64, pins)), \
                mock.patch.object(shader_prepare, "replay", replay):
            report = curator.run(args)
        self.assertEqual(seen["build"], "123")
        self.assertEqual(report["groups"][0]["state"], "replay failed: stop")
        # A profile this GPU can't create isn't booted again.
        again = curator.grow(args.work, self.quarantine, ROUTES, trusted=[trusted])
        self.assertEqual(again["groups"][0]["state"], "profile unsupported on this curator: unsupported-core-feature")


if __name__ == "__main__":
    unittest.main()
