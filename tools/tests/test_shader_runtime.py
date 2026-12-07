"""Shader runtime identity follows shader-shaping components only."""
import copy
import hashlib
from pathlib import Path
import tempfile
import unittest

import shader_runtime as sr


def patch(root, name, *paths):
    text = "".join(f"--- a/{p}\n+++ b/{p}\n@@ -1 +1 @@\n-a\n+b\n" for p in paths)
    path = Path(root) / name
    path.write_text(text)
    return path, dict(id=name, sha256=hashlib.sha256(text.encode()).hexdigest())


class Identity(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        files = [patch(self.temp.name, *args) for args in (
            ("0001-dxvk.patch", "src/dxvk/dxvk_device.cpp"),
            ("0002-vkd3d.patch", "libs/vkd3d/device.c"),
            ("0003-wine-socket.patch", "dlls/ws2_32/socket.c", "server/sock.c"),
            ("0004-winevulkan.patch", "dlls/winevulkan/vulkan.c"),
            ("0005-launcher.patch", "proton"),
        )]
        self.files = {(p["id"], p["sha256"]): path for path, p in files}
        self.patches = [p for _, p in files]
        self.record = {"components": {
            "proton": {"source_revision": "a" * 40, "patches": list(self.patches),
                       "submodules_lock_text": " " + "b" * 40 + " dxvk (v3)\n " + "c" * 40 + " vkd3d-proton (v3)\n "
                       + "d" * 40 + " wine (x)\n " + "e" * 40 + " dxvk/subprojects/dxbc-spirv (x)\n "
                       + "f" * 40 + " FEX (x)\n"},
            "venus": {"source_revision": "1" * 40, "patches": [dict(id="0013-venus.patch", sha256="2" * 64)]},
            "zink": {"source_revision": "1" * 40, "patches": []},
        }}

    def tearDown(self):
        self.temp.cleanup()

    def routes(self, record):
        return sr.identity(record, files=self.files)["routes"]

    def changed(self, mutate):
        record = copy.deepcopy(self.record)
        mutate(record)
        before, after = self.routes(self.record), self.routes(record)
        return {r for r in sr.ROUTES if before[r] != after[r]}

    def test_routes_are_distinct_and_valid(self):
        result = sr.identity(self.record, files=self.files)
        self.assertTrue(sr.valid(result))
        self.assertEqual(len(set(result["routes"].values())), 3)

    def test_unrelated_components_and_patches_keep_the_identity(self):
        c = self.record["components"]
        self.assertEqual(self.changed(lambda r: r["components"]["zink"].update(source_revision="9" * 40)), set())
        self.assertEqual(self.changed(lambda r: r["components"].update(neptune={"source_revision": "9" * 40})), set())
        # A Wine patch outside winevulkan and a FEX gitlink bump.
        self.assertEqual(self.changed(lambda r: r["components"]["proton"]["patches"].remove(c["proton"]["patches"][2])), set())
        self.assertEqual(self.changed(lambda r: r["components"]["proton"].update(
            submodules_lock_text=c["proton"]["submodules_lock_text"].replace("f" * 40, "0" * 40))), set())

    def test_translator_changes_reach_only_their_route(self):
        p = self.record["components"]["proton"]
        self.assertEqual(self.changed(lambda r: r["components"]["proton"]["patches"].remove(p["patches"][0])),
                         {"dxvk-kosmickrisp"})
        self.assertEqual(self.changed(lambda r: r["components"]["proton"]["patches"].remove(p["patches"][1])),
                         {"vkd3d-proton-kosmickrisp"})
        self.assertEqual(self.changed(lambda r: r["components"]["proton"].update(
            submodules_lock_text=p["submodules_lock_text"].replace("e" * 40, "0" * 40))), {"dxvk-kosmickrisp"})

    def test_shared_inputs_reach_every_route(self):
        p = self.record["components"]["proton"]
        every = set(sr.ROUTES)
        for index in (3, 4):  # winevulkan, the Proton launcher
            self.assertEqual(self.changed(lambda r, i=index: r["components"]["proton"]["patches"].remove(p["patches"][i])), every)
        self.assertEqual(self.changed(lambda r: r["components"]["venus"]["patches"].append(dict(id="0099-venus.patch", sha256="3" * 64))), every)
        self.assertEqual(self.changed(lambda r: r["components"]["proton"].update(source_revision="9" * 40)), every)
        # A patch this checkout can't classify counts everywhere.
        self.assertEqual(self.changed(lambda r: r["components"]["proton"]["patches"].append(dict(id="0099-unknown.patch", sha256="4" * 64))), every)

    def test_public_gitlink_form_and_recorded_identity_agree(self):
        public = copy.deepcopy(self.record)
        text = public["components"]["proton"].pop("submodules_lock_text")
        public["components"]["proton"]["submodule_revisions"] = sr.submodules({"submodules_lock_text": text})
        self.assertEqual(self.routes(public), self.routes(self.record))
        recorded = dict(self.record, shader_runtime=sr.identity(self.record, files=self.files))
        self.assertEqual(sr.of(recorded), recorded["shader_runtime"])
        with self.assertRaises(ValueError):
            sr.of(dict(self.record, shader_runtime={"schema_version": 1, "routes": {}}))


if __name__ == "__main__":
    unittest.main()
