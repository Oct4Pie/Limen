from __future__ import annotations

import copy
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
from types import SimpleNamespace

from tools import graphics_provenance as gate


class GraphicsProvenanceTests(unittest.TestCase):
    def test_guest_artifact_follows_image_symlinks_and_rejects_cycles(self):
        with patch.object(gate.subprocess, 'run', side_effect=[
                SimpleNamespace(stdout='Type: symlink\nFast link dest: "libdril_dri.so"\n'),
                SimpleNamespace(stdout='Type: symlink\nFast link dest: "../libgallium.so"\n'),
                SimpleNamespace(stdout='Type: regular\n')]):
            result = gate.resolve_seed_path(Path('debugfs'), Path('seed'), '/opt/zink/dri/zink_dri.so')
            self.assertEqual(result, '/opt/zink/libgallium.so')
        with patch.object(gate.subprocess, 'run', return_value=SimpleNamespace(
                stdout='Type: symlink\nFast link dest: "loop"\n')):
            with self.assertRaisesRegex(ValueError, 'too many symbolic links'):
                gate.resolve_seed_path(Path('debugfs'), Path('seed'), '/opt/loop')

    def test_old_lock_cannot_claim_new_patch(self):
        required = gate.recipe_patches('build-venus-guest')
        with tempfile.TemporaryDirectory() as directory:
            lock = Path(directory) / 'build.lock'
            lock.write_text('\n'.join(gate.sha(p) for p in required if p.name[:4] != '0018'))
            with self.assertRaisesRegex(ValueError, '0018-venus-constructor-errors'):
                gate.check_lock('venus', lock, required)
            lock.write_text('\n'.join(gate.sha(p) for p in required))
            record = gate.check_lock('venus', lock, required)
            self.assertEqual(len(record['patches']), len(required))

    def test_artifact_bytes_must_match_lock(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            binary = root / 'libdriver.dylib'
            binary.write_bytes(b'current build')
            manifest = root / 'artifacts.sha256'
            manifest.write_text(f'{gate.sha(binary)}  {binary.name}\n')
            gate.check_artifacts(manifest, root)
            binary.write_bytes(b'stale build')
            with self.assertRaisesRegex(ValueError, 'artifact changed'):
                gate.check_artifacts(manifest, root)

    def test_renderer_embedded_dependency_manifest_has_its_own_base(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            paths = [root / 'src/libvirglrenderer.1.dylib', root / 'server/virgl_render_server']
            for path in paths:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(b'current renderer')
            lock = root / 'limen-artifacts.lock'
            lock.write_text('\n'.join(f'{gate.sha(p)}  {p}' for p in paths)
                            + '\n' + '0' * 64 + '  lib/EGL.framework/Versions/A/EGL\n')
            self.assertEqual(len(gate.check_renderer_artifacts(lock, root)), 2)
            paths[0].write_bytes(b'changed renderer')
            with self.assertRaisesRegex(ValueError, 'artifact missing or changed'):
                gate.check_renderer_artifacts(lock, root)

    def test_guest_record_rejects_missing_constructor_and_zink_map_fixes(self):
        pin = gate.re.search(r'guest_mesa_stable_revision=(\w+)',
                            (gate.ROOT / 'config/guest-mesa-stable.env').read_text())[1]
        def patches(builder, excluded):
            return [{'id': p.name, 'sha256': gate.sha(p)}
                    for p in gate.recipe_patches(builder) if p.name[:4] not in excluded]
        record = {'schema_version': 1, 'components': {
            'venus': {'source_revision': pin, 'patches': patches('build-venus-guest', ('0010',))},
            'zink': {'source_revision': pin, 'patches': patches('build-zink-guest', ('0004', '0006', '0009'))},
            'zink-desktop': {'patches': patches('build-zink-guest', ('0005', '0009', '0014'))},
        }}
        gate.check_guest_record(record)
        for component, number in (('venus', '0018'), ('zink', '0014')):
            old = copy.deepcopy(record)
            old['components'][component]['patches'] = [p for p in old['components'][component]['patches']
                                                       if not p['id'].startswith(number)]
            with self.assertRaisesRegex(ValueError, number):
                gate.check_guest_record(old)
        for change, message in [('source', 'unknown source'), ('desktop', '0006'), ('neptune', '0001')]:
            old = copy.deepcopy(record)
            if change == 'source':
                old['components']['venus']['source_revision'] = '0' * 40
            elif change == 'desktop':
                old['components']['zink-desktop']['patches'] = []
            else:
                old['components']['neptune'] = {'source_revision': gate.re.search(
                    r'write_component neptune ([a-f0-9]{40})',
                    (gate.ROOT / 'scripts/build-runtime-guest').read_text())[1], 'patches': []}
            with self.assertRaisesRegex(ValueError, message):
                gate.check_guest_record(old)
        old = copy.deepcopy(record)
        old['components']['proton'] = {'source_revision': '0' * 40}
        with self.assertRaisesRegex(ValueError, 'Proton: stale source pin'):
            gate.check_guest_record(old)
        old = copy.deepcopy(record)
        old['distribution_packages'] = {'libgl1-mesa-dri': {'Version': 'old'}}
        with self.assertRaisesRegex(ValueError, 'stale distribution graphics package'):
            gate.check_guest_record(old)


if __name__ == '__main__':
    unittest.main()
