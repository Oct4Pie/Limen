"""Release runner cache: keys, verified restore and recipe coverage."""
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from tools import release_runner_cache as cache

REPO = Path(__file__).resolve().parents[2]
RELEASE = dict(cache.PROFILE, LIMEN_RELEASE_RUNNER="1", LIMEN_RELEASE_BUILD="1")


class RunnerCacheTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        base = Path(self.temporary.name)
        self.root = base / "checkout"
        self.store = base / "cache"
        (self.root / "scripts").mkdir(parents=True)
        (self.root / "scripts/build-thing").write_text("#!/bin/sh\n")
        (self.root / "tools").mkdir()
        shutil.copy(cache.__file__, self.root / "tools/release_runner_cache.py")
        upstream = self.root / "build/upstream/source"
        upstream.mkdir(parents=True)
        (upstream / "archive.tar").write_bytes(b"archive")
        os.symlink("archive.tar", upstream / "link")
        output = self.root / "build/runtime/thing"
        output.mkdir(parents=True)
        (output / "lib.so").write_bytes(b"library")
        os.chmod(output / "lib.so", 0o755)
        self.patches = [
            patch.object(cache, "ROOT", self.root),
            patch.dict(cache.DOWNLOADS, {"upstream": ["build/upstream"]}, clear=True),
            patch.dict(cache.OUTPUTS, {"thing": (["build/runtime/thing"], ["scripts/build-thing"])}, clear=True),
            patch.dict(os.environ, dict(RELEASE, LIMEN_RUNNER_CACHE=str(self.store)), clear=False),
        ]
        for item in self.patches:
            item.start()

    def tearDown(self):
        for item in reversed(self.patches):
            item.stop()
        self.temporary.cleanup()

    def snapshot(self):
        return cache.manifest(self.root / "build", 2)

    def test_does_nothing_without_a_cache_and_refuses_other_builds(self):
        with patch.dict(os.environ, {"LIMEN_RUNNER_CACHE": ""}):
            self.assertIsNone(cache.cache_dir())
        with patch.dict(os.environ, {"LIMEN_RELEASE_BUILD": "0"}), self.assertRaises(SystemExit):
            cache.cache_dir()
        with patch.dict(os.environ, {"LIMEN_RUNTIME_PROTON_PROFILE": "stable"}), self.assertRaises(SystemExit):
            cache.cache_dir()
        with patch.dict(os.environ, {"LIMEN_RUNNER_CACHE": str(self.root / "build/x")}), \
                self.assertRaises(SystemExit):
            cache.cache_dir()

    def test_key_follows_recipe_and_build_settings_only(self):
        first = cache.recipe_key("thing")
        with patch.dict(os.environ, {"LIMEN_BUILD_JOBS": "99", "LIMEN_DXVK_COMPAT_JOBS": "1",
                                     "LIMEN_RUNTIME_OUTPUT_ROOT": "/x", "LIMEN_RUNTIME_COMPONENT_LANES": "1"}):
            self.assertEqual(first, cache.recipe_key("thing"))
        with patch.dict(os.environ, {"LIMEN_PROTON_FEX_CODE_BUFFER_MIB": "64"}):
            self.assertNotEqual(first, cache.recipe_key("thing"))
        (self.root / "scripts/build-thing").write_text("#!/bin/sh\necho changed\n")
        self.assertNotEqual(first, cache.recipe_key("thing"))

    def test_round_trip_restores_identical_trees(self):
        before = self.snapshot()
        cache.save(self.store, 2)
        shutil.rmtree(self.root / "build")
        cache.restore(self.store, 2)
        self.assertEqual(before, self.snapshot())

    def test_changed_recipe_restores_downloads_but_not_outputs(self):
        cache.save(self.store, 2)
        shutil.rmtree(self.root / "build")
        (self.root / "scripts/build-thing").write_text("#!/bin/sh\necho changed\n")
        cache.restore(self.store, 2)
        self.assertTrue((self.root / "build/upstream/source/archive.tar").is_file())
        self.assertFalse((self.root / "build/runtime/thing").exists())

    def test_damaged_cache_is_not_restored(self):
        cache.save(self.store, 2)
        shutil.rmtree(self.root / "build")
        damaged = self.store / "units/thing/tree/build/runtime/thing/lib.so"
        damaged.write_bytes(b"librarY")
        cache.restore(self.store, 2)
        self.assertFalse((self.root / "build/runtime/thing").exists())
        self.assertTrue((self.root / "build/upstream/source/link").is_symlink())

    def test_another_checkout_does_not_restore(self):
        cache.save(self.store, 2)
        moved = self.root.with_name("elsewhere")
        self.root.rename(moved)
        shutil.rmtree(moved / "build")
        with patch.object(cache, "ROOT", moved):
            cache.restore(self.store, 2)
        self.assertFalse((moved / "build").exists())

    def test_modified_checkouts_are_not_saved(self):
        source = self.root / "build/upstream/repo"
        source.mkdir()
        git = ["git", "-C", str(source), "-c", "user.name=t", "-c", "user.email=t@t"]
        subprocess.run(["git", "init", "-q", str(source)], check=True)
        (source / "file").write_text("one\n")
        subprocess.run(git + ["add", "file"], check=True)
        subprocess.run(git + ["commit", "-qm", "x"], check=True)
        (source / "file").write_text("two\n")
        cache.save(self.store, 2)
        self.assertFalse((self.store / "units/upstream/tree/build/upstream/repo").exists())
        self.assertTrue((self.store / "units/upstream/tree/build/upstream/source").exists())

    def test_restored_sources_accept_new_worktrees(self):
        source = self.root / "build/upstream/repo"
        git = ["git", "-C", str(source), "-c", "user.name=t", "-c", "user.email=t@t"]
        subprocess.run(["git", "init", "-q", str(source)], check=True)
        (source / "file").write_text("one\n")
        subprocess.run(git + ["add", "file"], check=True)
        subprocess.run(git + ["commit", "-qm", "x"], check=True)
        worktree = self.root / "build/build/thing/source"
        subprocess.run(git + ["worktree", "add", "-q", "--detach", str(worktree)], check=True)
        cache.save(self.store, 2)
        shutil.rmtree(self.root / "build")
        cache.restore(self.store, 2)
        worktree.parent.mkdir(parents=True)
        subprocess.run(git + ["worktree", "add", "-q", "--detach", str(worktree)], check=True)


class RecipeCoverageTests(unittest.TestCase):
    def test_keys_cover_every_repository_file_the_builders_name(self):
        reference = re.compile(r'\$project_dir/([A-Za-z0-9_./-]+)')
        for name, (_, recipe) in cache.OUTPUTS.items():
            for script in (entry for entry in recipe if entry.startswith("scripts/build-")):
                for path in reference.findall((REPO / script).read_text()):
                    path = path.rstrip("/")
                    if path.startswith("build/"):
                        continue
                    covered = any(path == entry or path.startswith(entry + "/") for entry in recipe)
                    self.assertTrue(covered, f"{name}: {script} reads {path}")

    def test_recipe_inputs_exist(self):
        for name in cache.OUTPUTS:
            cache.recipe_key(name)


if __name__ == "__main__":
    unittest.main()
