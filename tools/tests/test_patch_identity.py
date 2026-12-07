from __future__ import annotations

import hashlib
import io
from pathlib import Path
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import patch_identity  # noqa: E402

PATCH = (b"From: Limen contributors\n"
         b"Subject: [PATCH] fix a thing\n\n"
         b"Why it matters.\n---\n"
         b"diff --git a/x.c b/x.c\n--- a/x.c\n+++ b/x.c\n"
         b"@@ -1 +1 @@\n-int a = 0;\n+int a = 1;\n")


class PatchIdentityTests(unittest.TestCase):
    def test_header_only_edit_keeps_identity(self) -> None:
        other = PATCH.replace(b"fix a thing", b"Fix one thing").replace(
            b"Why it matters.\n", b"A longer reason.\nUpstream: none.\n")
        self.assertEqual(patch_identity.digest("a.patch", PATCH),
                         patch_identity.digest("a.patch", other))
        self.assertEqual(patch_identity.digest("a.patch", PATCH),
                         patch_identity.digest("a.patch", b"diff" + PATCH.split(b"\ndiff", 1)[1]))

    def test_one_byte_code_change_changes_identity(self) -> None:
        for old, new in ((b"a = 1", b"a = 2"), (b"1;\n", b"1; \n"), (b"x.c\n+++", b"y.c\n+++"),
                         (b"+int a = 1;\n", b"+int a = 1;\r\n")):
            changed = PATCH.replace(old, new)
            self.assertNotEqual(changed, PATCH)
            self.assertNotEqual(patch_identity.digest("a.patch", PATCH),
                                patch_identity.digest("a.patch", changed), old)

    def test_body_starts_at_first_diff_marker(self) -> None:
        for marker in (b"diff --git a/x b/x\n", b"--- a/x\n", b"Index: x\n"):
            data = b"Subject: s\n\n" + marker + b"+x\n"
            self.assertEqual(patch_identity.body(data), marker + b"+x\n")

    def test_other_files_and_bodyless_patches_hash_whole(self) -> None:
        data = b"#define X 1\n"
        self.assertEqual(patch_identity.digest("x.h", PATCH), hashlib.sha256(PATCH).hexdigest())
        self.assertEqual(patch_identity.digest("x.patch", data), hashlib.sha256(data).hexdigest())

    def test_cli_matches_shasum_format_and_checks(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "a.patch"
            path.write_bytes(PATCH)
            out = io.StringIO()
            with redirect_stdout(out):
                self.assertEqual(patch_identity.main([str(path)]), 0)
            line = out.getvalue()
            self.assertEqual(line, f"{patch_identity.sha256(path)}  {path}\n")
            self.assertEqual(patch_identity.check([line]), 0)
            path.write_bytes(PATCH.replace(b"Why", b"How"))
            self.assertEqual(patch_identity.check([line]), 0)
            path.write_bytes(PATCH.replace(b"a = 1", b"a = 3"))
            with redirect_stderr(io.StringIO()):
                self.assertEqual(patch_identity.check([line]), 1)


if __name__ == "__main__":
    unittest.main()
