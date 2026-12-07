from __future__ import annotations

import hashlib
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import migrate_patch_locks as migrate  # noqa: E402
import patch_identity  # noqa: E402

PATCH = (b"From: someone\nSubject: [PATCH] fix\n\nOld header.\n---\n"
         b"diff --git a/x.c b/x.c\n--- a/x.c\n+++ b/x.c\n@@ -1 +1 @@\n-a\n+b\n")
KERNEL_BUILDER = """#!/bin/sh
project_dir=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
version=1.0
archive="$project_dir/build/upstream/linux-$version.tar.xz"
input_hash=$(
    {{ {tool} \\
        "$archive" \\
        "$project_dir/tools/k/build.sh" \\
        "$project_dir/tools/k/one.patch"; \\
      printf '%s\\n' 'page-size=4k'; }} \\
        | shasum -a 256 | awk '{{print $1}}'
)
"""


def sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


class MigratePatchLocksTests(unittest.TestCase):
    def setUp(self) -> None:
        self.directory = tempfile.TemporaryDirectory()
        self.root = Path(self.directory.name).resolve()
        self.git('init', '-q')
        self.git('config', 'user.email', 'test@example.invalid')
        self.git('config', 'user.name', 'test')
        (self.root / 'patches').mkdir()
        (self.root / 'patches/0001-fix.patch').write_bytes(PATCH)
        (self.root / 'patches/0002-other.patch').write_bytes(PATCH.replace(b'+b', b'+c'))
        self.git('add', '.')
        self.git('commit', '-q', '-m', 'base')
        self.base = self.git('rev-parse', 'HEAD').strip()

    def tearDown(self) -> None:
        self.directory.cleanup()

    def git(self, *args: str) -> str:
        return subprocess.check_output(['git', '-C', str(self.root), *args], text=True)

    def patches(self) -> migrate.Patches:
        return migrate.Patches(self.root, self.base)

    def lock(self, text: str) -> Path:
        path = self.root / 'build.lock'
        path.write_text(text)
        return path

    def test_header_only_change_is_migrated(self) -> None:
        artifact = sha(b'artifact')
        lock = self.lock(f'fix_patch_sha256={sha(PATCH)}\n{artifact}  lib/x.dylib\n')
        (self.root / 'patches/0001-fix.patch').write_bytes(PATCH.replace(b'Old header.', b'New.'))
        result = migrate.migrate_record(lock, self.patches(), write=False)
        self.assertEqual(result['status'], 'would-migrate')
        self.assertIn(sha(PATCH), lock.read_text())
        result = migrate.migrate_record(lock, self.patches(), write=True)
        self.assertEqual(result['status'], 'migrated')
        identity = patch_identity.sha256(self.root / 'patches/0001-fix.patch')
        self.assertEqual(lock.read_text(), f'fix_patch_sha256={identity}\n{artifact}  lib/x.dylib\n')
        again = migrate.migrate_record(lock, self.patches(), write=True)
        self.assertEqual(again['status'], 'unchanged')

    def test_body_change_needs_a_rebuild(self) -> None:
        text = f'a={sha(PATCH)}\nb={sha(PATCH.replace(b"+b", b"+c"))}\n'
        lock = self.lock(text)
        (self.root / 'patches/0002-other.patch').write_bytes(PATCH.replace(b'+b', b'+d'))
        result = migrate.migrate_record(lock, self.patches(), write=True)
        self.assertEqual(result['status'], 'rebuild')
        self.assertEqual(result['problems'], ['patches/0002-other.patch: diff body changed'])
        self.assertEqual(lock.read_text(), text)

    def test_removed_patch_needs_a_rebuild(self) -> None:
        lock = self.lock(f'a={sha(PATCH)}\n')
        (self.root / 'patches/0001-fix.patch').unlink()
        self.assertEqual(migrate.migrate_record(lock, self.patches(), write=True)['status'], 'rebuild')

    def test_hash_of_an_older_patch_version_is_left_for_the_lock_check(self) -> None:
        older = sha(PATCH.replace(b'+b', b'+z'))
        lock = self.lock(f'a={older}\n')
        result = migrate.migrate_record(lock, self.patches(), write=True)
        self.assertEqual(result['status'], 'unchanged')

    def test_json_record(self) -> None:
        lock = self.lock('{\n  "patch_sha256": "%s"\n}\n' % sha(PATCH))
        (self.root / 'patches/0001-fix.patch').write_bytes(b'Subject: new\n\n' + PATCH[PATCH.index(b'diff'):])
        migrate.migrate_record(lock, self.patches(), write=True)
        self.assertIn(patch_identity.sha256(self.root / 'patches/0001-fix.patch'), lock.read_text())

    def kernel(self, tool: str) -> str:
        return KERNEL_BUILDER.format(tool=tool)

    def test_kernel_stamp(self) -> None:
        (self.root / 'scripts').mkdir()
        (self.root / 'tools/k').mkdir(parents=True)
        (self.root / 'build/upstream').mkdir(parents=True)
        (self.root / 'build/upstream/linux-1.0.tar.xz').write_bytes(b'archive')
        (self.root / 'tools/k/build.sh').write_text('echo build\n')
        (self.root / 'tools/k/one.patch').write_bytes(PATCH)
        builder = self.root / 'scripts/build-linux-4k'
        builder.write_text(self.kernel('shasum -a 256'))
        self.git('add', 'scripts', 'tools')
        self.git('commit', '-q', '-m', 'kernel')
        self.base = self.git('rev-parse', 'HEAD').strip()
        files = [self.root / 'build/upstream/linux-1.0.tar.xz', self.root / 'tools/k/build.sh',
                 self.root / 'tools/k/one.patch']
        listing = ''.join(f'{sha(p.read_bytes())}  {p}\n' for p in files) + 'page-size=4k\n'
        stamp = self.root / 'build-input.sha256'
        stamp.write_text(sha(listing.encode()) + '\n')
        builder.write_text(self.kernel('python3 "$project_dir/tools/patch_identity.py"'))
        (self.root / 'tools/k/one.patch').write_bytes(PATCH.replace(b'Old header.', b'New.'))
        result = migrate.migrate_kernel_stamp(builder, stamp, self.patches(), write=True)
        self.assertEqual(result['status'], 'migrated', result)
        listing = ''.join(f'{patch_identity.sha256(p)}  {p}\n' for p in files) + 'page-size=4k\n'
        self.assertEqual(stamp.read_text(), sha(listing.encode()) + '\n')

        (self.root / 'tools/k/build.sh').write_text('echo changed\n')
        result = migrate.migrate_kernel_stamp(builder, stamp, self.patches(), write=True)
        self.assertEqual(result['status'], 'rebuild')


if __name__ == '__main__':
    unittest.main()
