"""Release staging reconstructs the exact package and refuses unsafe metadata."""
import io
import json
from pathlib import Path
import tarfile
import tempfile
import unittest

from tools import runtime_requirement as rr
from tools.stage_github_runtime import stage


class GitHubRuntimeTests(unittest.TestCase):
    def test_parts_reconstruct_package_and_pin_hashes(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            package = root / 'runtime.tar'
            with tarfile.open(package, 'w') as archive:
                data = json.dumps({'format_version': 1, 'runtime_version': '5'}).encode()
                info = tarfile.TarInfo('manifest.json')
                info.size = len(data)
                archive.addfile(info, io.BytesIO(data))
            output = root / 'assets'
            record = stage(package, output, 'example/limen', 'runtime-5-test', '5', part_size=4096)
            self.assertEqual(rr.from_record(output / 'runtime-requirement.json', '5', True), record)
            self.assertEqual(b''.join((output / part['url'].split('/')[-1]).read_bytes()
                                     for part in record['package_parts']), package.read_bytes())
            self.assertTrue(all(p['size'] <= 4096 for p in record['package_parts']))
            with self.assertRaises(ValueError):
                stage(package, output, 'example/limen', 'runtime-5-test', '5')
            record['package_parts'][0]['size'] += 1
            with self.assertRaisesRegex(ValueError, 'do not match'):
                rr.validate_record(record, '5', True)

    def test_rejects_missing_repository_and_oversize_parts_before_writing(self):
        for repository, size in [('owner', 1024), ('owner/name', 2 * 1024**3)]:
            with self.assertRaises(ValueError):
                stage(Path('/missing'), Path('/missing-output'), repository, 'runtime-test', '5', part_size=size)


if __name__ == '__main__':
    unittest.main()
