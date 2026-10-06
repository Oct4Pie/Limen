"""Exercise the builder's real archive block with a renamed developer seed."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]


@unittest.skipUnless(shutil.which('zstd'), 'seed archives require zstd')
class RuntimeSeedArchiveTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.seed = self.root / 'runtime-dev.ext4'
        self.payload = b'developer seed bytes\0' * 100
        self.seed.write_bytes(self.payload)
        self.stage = self.root / 'stage'
        (self.stage / 'guest-seed').mkdir(parents=True)
        source = (ROOT / 'scripts/build-runtime-package').read_text()
        self.archive_block = source.split('seed_archive=', 1)[1].split(
            'python3 - "$stage"', 1)[0]
        self.archive_block = 'set -eu\nseed_archive=' + self.archive_block

    def package_seed(self):
        subprocess.run(
            ['sh', '-c', self.archive_block],
            env=dict(os.environ, seed=str(self.seed), stage=str(self.stage),
                     temporary=str(self.root), project_dir=str(ROOT)),
            check=True,
            capture_output=True,
        )
        return self.stage / 'guest-seed/runtime-root.ext4.tar.zst'

    def test_developer_seed_has_the_installer_member_name_and_same_bytes(self):
        archive = self.package_seed()
        members = subprocess.check_output(['tar', '-tf', str(archive)], text=True)
        self.assertEqual(members.splitlines(), ['runtime-root.ext4'])
        extracted = subprocess.check_output(
            ['tar', '-xOf', str(archive), 'runtime-root.ext4'])
        self.assertEqual(extracted, self.payload)
        self.assertEqual(self.seed.read_bytes(), self.payload)

    def test_a_noncanonical_seed_cache_is_not_reused(self):
        self.seed.with_suffix('.ext4.tar.zst').write_bytes(b'old noncanonical archive')
        archive = self.package_seed()
        extracted = subprocess.check_output(
            ['tar', '-xOf', str(archive), 'runtime-root.ext4'])
        self.assertEqual(extracted, self.payload)
