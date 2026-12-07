#!/usr/bin/env python3
"""Rewrite whole-file patch hashes in build records as patch identities.

Build locks and component records written before tools/patch_identity.py
record each patch as the SHA-256 of the whole file. A record is migrated
only when every whole-file hash in it that names a patch is the hash of that
patch at the base commit, and the patch's diff body at the base commit equals
the body in the working tree. Then the build used today's code and only the
header changed, so the whole-file hash is replaced by the identity. A record
with any other patch change is left alone and must be rebuilt.

  migrate_patch_locks.py [--base REV] [--write] RECORD...
  migrate_patch_locks.py [--base REV] [--write] --kernel-stamp BUILDER STAMP

RECORD is any text file (key=value lock, JSON, TOML). Hashes that name no
patch at the base (artifacts, sources) are kept. --kernel-stamp recomputes a
kernel builder's input_hash the way the base's builder did, and replaces it
when it matches STAMP and no input changed except patch headers.

Without --write nothing is changed. The report is JSON on stdout; the exit
status is 1 when a record cannot be migrated.
"""
from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys

try:
    from tools import patch_identity
except ImportError:
    import patch_identity

ROOT = Path(__file__).resolve().parents[1]
BASE = '6c6ade214b9'
HEX = re.compile(r'(?<![0-9a-f])[0-9a-f]{64}(?![0-9a-f])')


def git(root: Path, *args: str) -> bytes:
    return subprocess.check_output(['git', '-C', str(root), *args])


class Patches:
    """Whole-file hashes of the base's patches, and what each maps to now."""

    def __init__(self, root: Path = ROOT, base: str = BASE) -> None:
        self.root, self.base = root, base
        names = git(root, 'ls-tree', '-r', '-z', '--name-only', base).decode().split('\0')
        self.by_whole: dict[str, list[str]] = {}
        self._base_bytes: dict[str, bytes] = {}
        for name in names:
            if not patch_identity.is_patch(name):
                continue
            data = self.base_bytes(name)
            self.by_whole.setdefault(hashlib.sha256(data).hexdigest(), []).append(name)

    def base_bytes(self, name: str) -> bytes:
        if name not in self._base_bytes:
            self._base_bytes[name] = git(self.root, 'show', f'{self.base}:{name}')
        return self._base_bytes[name]

    def resolve(self, whole: str) -> tuple[str | None, list[str]]:
        """The identity for a base whole-file hash, or None with the reasons."""
        identities, problems = set(), []
        for name in self.by_whole.get(whole, []):
            current = self.root / name
            if not current.is_file():
                problems.append(f'{name}: removed')
                continue
            old = patch_identity.body(self.base_bytes(name))
            new = patch_identity.body(current.read_bytes())
            if old != new:
                problems.append(f'{name}: diff body changed')
                continue
            identities.add(hashlib.sha256(new).hexdigest())
        if problems or len(identities) != 1:
            return None, problems or ['ambiguous identity']
        return identities.pop(), []


def migrate_text(text: str, patches: Patches) -> tuple[str, list[dict], list[str]]:
    changes, problems = [], []

    def replace(match: re.Match) -> str:
        whole = match[0]
        if whole not in patches.by_whole:
            return whole
        identity, reasons = patches.resolve(whole)
        if identity is None:
            problems.extend(reasons)
            return whole
        if identity != whole:
            changes.append({'patches': patches.by_whole[whole], 'from': whole, 'to': identity})
        return identity

    return HEX.sub(replace, text), changes, problems


def migrate_record(path: Path, patches: Patches, write: bool) -> dict:
    text = path.read_text()
    new, changes, problems = migrate_text(text, patches)
    result = {'record': str(path), 'changes': changes, 'problems': sorted(set(problems))}
    if problems:
        result['status'] = 'rebuild'
    elif new == text:
        result['status'] = 'unchanged'
    else:
        result['status'] = 'migrated' if write else 'would-migrate'
        if write:
            temporary = path.with_name(path.name + '.migrating')
            temporary.write_text(new)
            temporary.chmod(path.stat().st_mode & 0o7777)
            temporary.replace(path)
    return result


def kernel_inputs(script: str, project_dir: Path) -> tuple[list[Path], list[str]]:
    """The files and literal lines a kernel builder hashes into input_hash."""
    block = re.search(r'input_hash=\$\((.*?)\n\)', script, re.DOTALL)
    if block is None:
        raise ValueError('builder has no input_hash block')
    archive = re.search(r'^archive="\$project_dir/([^"]+)"', script, re.MULTILINE)
    version = re.search(r'^version=(\S+)', script, re.MULTILINE)[1]
    listed = block[1].replace('"$project_dir/tools/patch_identity.py"', '')
    files = []
    for token in re.findall(r'"(\$archive|\$project_dir/[^"]+)"', listed):
        relative = archive[1] if token == '$archive' else token[len('$project_dir/'):]
        files.append(project_dir / relative.replace('$version', version))
    extras = re.findall(r"printf '%s\\n' '([^']*)'", block[1])
    return files, extras


def kernel_hash(files: list[Path], extras: list[str], digest) -> str:
    listing = ''.join(f'{digest(path)}  {path}\n' for path in files)
    listing += ''.join(f'{line}\n' for line in extras)
    return hashlib.sha256(listing.encode()).hexdigest()


def migrate_kernel_stamp(builder: Path, stamp: Path, patches: Patches, write: bool,
                         project_dir: Path | None = None) -> dict:
    project_dir = project_dir or patches.root
    relative = str(builder.resolve().relative_to(patches.root))
    old_script = git(patches.root, 'show', f'{patches.base}:{relative}').decode()
    files, extras = kernel_inputs(builder.read_text(), project_dir)
    base_files, base_extras = kernel_inputs(old_script, project_dir)
    result = {'record': str(stamp), 'changes': [], 'problems': []}
    if (files, extras) != (base_files, base_extras):
        result['problems'].append('kernel builder inputs differ from the base')
    for path in files:
        name = str(path.relative_to(project_dir))
        if not name.startswith('tools/'):
            continue
        old = git(patches.root, 'show', f'{patches.base}:{name}')
        new = path.read_bytes()
        same = (patch_identity.body(old) == patch_identity.body(new)
                if patch_identity.is_patch(name) else old == new)
        if not same:
            result['problems'].append(f'{name}: changed')

    def base_digest(path: Path) -> str:
        name = str(path.relative_to(project_dir))
        data = (git(patches.root, 'show', f'{patches.base}:{name}')
                if name.startswith('tools/') else path.read_bytes())
        return hashlib.sha256(data).hexdigest()

    recorded = stamp.read_text().strip()
    if kernel_hash(base_files, base_extras, base_digest) != recorded:
        result['problems'].append('stamp is not the base builder input_hash')
    new = kernel_hash(files, extras, patch_identity.sha256)
    if result['problems']:
        result['status'] = 'rebuild'
    elif new == recorded:
        result['status'] = 'unchanged'
    else:
        result['changes'].append({'from': recorded, 'to': new})
        result['status'] = 'migrated' if write else 'would-migrate'
        if write:
            stamp.write_text(new + '\n')
    return result


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--base', default=BASE)
    parser.add_argument('--write', action='store_true')
    parser.add_argument('--kernel-stamp', nargs=2, metavar=('BUILDER', 'STAMP'), type=Path)
    parser.add_argument('records', nargs='*', type=Path)
    args = parser.parse_args(argv)
    patches = Patches(ROOT, args.base)
    results = [migrate_record(path, patches, args.write) for path in args.records]
    if args.kernel_stamp:
        results.append(migrate_kernel_stamp(*args.kernel_stamp, patches, args.write))
    json.dump({'base': git(ROOT, 'rev-parse', args.base).decode().strip(),
               'format': patch_identity.FORMAT, 'records': results}, sys.stdout, indent=2)
    print()
    return 1 if any(r['status'] == 'rebuild' for r in results) else 0


if __name__ == '__main__':
    sys.exit(main())
