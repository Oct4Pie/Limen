import unittest
from kk_codegen_identity import identity, builder_identity


class CodegenIdentity(unittest.TestCase):
    def test_source_disk_reuse_keeps_game_codegen_identity(self):
        import subprocess
        from pathlib import Path
        from kk_codegen_identity import codegen_bytes, METAL_SOURCE_DISK_REPLACEMENTS
        root = Path(__file__).resolve().parents[2]
        name = 'tools/limen_metal4_cache.h'
        before = subprocess.check_output(['git', 'show', 'dc5cf24879a:' + name], cwd=root)
        now = (root / name).read_bytes()
        self.assertEqual(codegen_bytes(name, before), codegen_bytes(name, now))
        for new, _ in METAL_SOURCE_DISK_REPLACEMENTS:
            self.assertEqual(now.count(new), 1)
        self.assertNotEqual(codegen_bytes(name, before), codegen_bytes(name, now.replace(
            b'limen_metal4_source_disk_report(self);', b'limen_metal4_source_disk_report(other);')))
        result = builder_identity()
        old_records = [r for r in result['records'] if r['path'] not in {
            'patches/kosmickrisp/0182-object-tessellation.patch', 'tools/limen_metal4_object.h'}]
        old = identity(result['mesa_revision'], result['converter_sha256'],
                       {r['path']: (root/r['path']).read_bytes() for r in old_records},
                       {r['path']: r['classification'] for r in old_records})
        self.assertEqual(old['codegen_identity'],
                         'dfb525a51ea0b3148810185fd499e867d28d42b41d2ac2bf856ff758bebaf7fe')

    def test_object_stage_variants_change_codegen_identity(self):
        from pathlib import Path
        root = Path(__file__).resolve().parents[2]
        result = builder_identity()
        inputs = {r['path']: (root/r['path']).read_bytes() for r in result['records']}
        classes = {r['path']: r['classification'] for r in result['records']}
        for name in ('patches/kosmickrisp/0182-object-tessellation.patch',
                     'tools/limen_metal4_object.h'):
            self.assertEqual(classes[name], 'codegen')
            changed = {**inputs, name: inputs[name]+b'changed object stage'}
            self.assertNotEqual(result['codegen_identity'], identity(
                result['mesa_revision'], result['converter_sha256'], changed, classes)['codegen_identity'])

    def test_diagnostics_stay_stable_but_codegen_context_and_metadata_are_bound(self):
        original = {"code.patch": b"Subject: x\n--- a/code.c\n+++ b/code.c\n@@ -1 +1 @@\n context log a\n-old();\n+new();\n", "log.patch": b"+log(1);"}
        changed = {**original, "log.patch": b"+log(2);"}
        a = identity("mesa", "converter", original, {"log.patch": "diagnostic"})
        b = identity("mesa", "converter", changed, {"log.patch": "diagnostic"})
        self.assertEqual(a["codegen_identity"], b["codegen_identity"])
        self.assertNotEqual(a["records"], b["records"])
        for old,new in ((b'Subject: x',b'Subject: y'),(b'context log a',b'context log b'),(b'@@ -1 +1 @@',b'@@ -10 +10 @@')):
            context={**original,'code.patch':original['code.patch'].replace(old,new)}
            self.assertNotEqual(a['codegen_identity'],identity('mesa','converter',context,{'log.patch':'diagnostic'})['codegen_identity'])
        changed["code.patch"] += b"+different();\n"
        self.assertNotEqual(a["codegen_identity"], identity("mesa", "converter", changed, {"log.patch": "diagnostic"})["codegen_identity"])

    def test_new_patch_converter_revision_format_are_bound(self):
        a = identity("mesa", "converter", {}, {})["codegen_identity"]
        for revision, converter, inputs in [("mesa2", "converter", {}), ("mesa", "converter2", {}), ("mesa", "converter", {"new.patch": b"+code"})]:
            self.assertNotEqual(a, identity(revision, converter, inputs, {})["codegen_identity"])

    def test_real_builder_classifies_every_input_and_context_only_0149_change(self):
        import re
        from pathlib import Path
        root = Path(__file__).resolve().parents[2]
        source = (root / "scripts/build-kosmickrisp-host").read_text()
        classes = dict(re.findall(r'^# codegen-class: (\S+) (\S+)$', source, re.M))
        result = builder_identity()
        self.assertGreater(len(result["records"]), 100)
        self.assertTrue(all(r["path"] in classes for r in result["records"]))
        from kk_codegen_identity import codegen_bytes
        import subprocess
        before = subprocess.check_output(["git", "show", "f4fbd87346f^:patches/kosmickrisp/0149-msc-pipeline-futures.patch"], cwd=root)
        now = (root / "patches/kosmickrisp/0149-msc-pipeline-futures.patch").read_bytes()
        name='patches/kosmickrisp/0149-msc-pipeline-futures.patch'
        self.assertEqual(codegen_bytes(name,before), codegen_bytes(name,now))
        self.assertEqual(codegen_bytes(name,now),codegen_bytes(name,now.replace(b'char line[320]',b'char line[321]')))
        self.assertNotEqual(codegen_bytes(name,now),codegen_bytes(name,now.replace(b'vk_graphics_state.h',b'other_state.h')))

    def test_metal_async_serializer_guard_keeps_cache_identity(self):
        import subprocess
        from pathlib import Path
        from kk_codegen_identity import codegen_bytes, METAL_ASYNC_SERIALIZER_GUARD
        root = Path(__file__).resolve().parents[2]
        name = 'tools/limen_metal4_cache.h'
        before = subprocess.check_output(["git", "show", "cf2b6783457:" + name], cwd=root)
        now = (root / name).read_bytes()
        self.assertEqual(now.count(METAL_ASYNC_SERIALIZER_GUARD), 1)
        self.assertEqual(codegen_bytes(name, before), codegen_bytes(name, now))
        edited = now.replace(b'tasks->asynchronous = NO;', b'tasks->asynchronous = YES;')
        self.assertNotEqual(codegen_bytes(name, before), codegen_bytes(name, edited))
        self.assertNotEqual(codegen_bytes(name, before), codegen_bytes(name, now.replace(b'limen_metal4_source_key', b'limen_metal4_other_key')))


    def test_metal_capture_hooks_keep_cache_identity(self):
        import re
        import subprocess
        from pathlib import Path
        from kk_codegen_identity import codegen_bytes, METAL_CAPTURE_HOOKS, builder_identity
        root = Path(__file__).resolve().parents[2]
        name = 'tools/limen_metal4_cache.h'
        before = subprocess.check_output(["git", "show", "cf2b6783457:" + name], cwd=root)
        now = (root / name).read_bytes()
        for hook, count in METAL_CAPTURE_HOOKS:
            self.assertEqual(now.count(hook), count, hook)
        self.assertEqual(codegen_bytes(name, before), codegen_bytes(name, now))
        # A hook moved, duplicated or dropped keeps every hook in the identity.
        self.assertNotEqual(codegen_bytes(name, before), codegen_bytes(name, now.replace(
            b'   limen_metal4_capture_binary(cache, desc);\n', b'', 1)))
        self.assertNotEqual(codegen_bytes(name, before), codegen_bytes(name, now + METAL_CAPTURE_HOOKS[1][0]))
        records = {r['path']: r for r in builder_identity()['records']}
        self.assertEqual(records['tools/limen_metal4_capture.h']['classification'], 'diagnostic')
        builder = (root / 'scripts/build-kosmickrisp-host').read_text()
        pinned = re.search(r'^metal_capture_header_sha256=(\w+)$', builder, re.M)[1]
        self.assertEqual(pinned, records['tools/limen_metal4_capture.h']['sha256'])
        self.assertIn('bridge/limen_metal4_capture.h"', builder)


if __name__ == "__main__":
    unittest.main()
