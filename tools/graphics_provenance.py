#!/usr/bin/env python3
"""Fail closed on stale graphics patches before packaging host or guest bytes.

Existing component locks are build records, not proof that today's patch stack
was used. Compare their digests with the selected recipe, then verify the actual
artifacts. Paths in old locks may name another checkout; patch identity is its
repository-relative name and SHA-256, never its mtime or absolute directory.
"""
from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path
import posixpath
import re
import subprocess
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[1]
HEX = re.compile(r"(?<![a-f0-9])[a-f0-9]{64}(?![a-f0-9])")


def sha(path: Path) -> str:
    h = hashlib.sha256()
    with path.open('rb') as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b''):
            h.update(block)
    return h.hexdigest()


def tracked_patches() -> list[Path]:
    return [ROOT / name for name in subprocess.check_output(
        ['git', '-C', str(ROOT), 'ls-files', 'patches/*.patch'], text=True).splitlines()]


def recipe_patches(builder: str, exclude: tuple[str, ...] = ()) -> list[Path]:
    text = (ROOT / 'scripts' / builder).read_text()
    names = re.findall(r'patches/[A-Za-z0-9_./-]+\.patch', text)
    return list(dict.fromkeys(ROOT / name for name in names if Path(name).name not in exclude))


def check_lock(name: str, lock: Path, required: list[Path]) -> dict:
    text = lock.read_text()
    hashes = set(HEX.findall(text))
    missing = [str(p.relative_to(ROOT)) for p in required if sha(p) not in hashes]
    if missing:
        raise ValueError(f'{name}: stale build {lock}; rebuild with current patches: {", ".join(missing)}')
    patches = {str(p.relative_to(ROOT)): sha(p) for p in tracked_patches() if sha(p) in hashes}
    return {'lock_sha256': sha(lock), 'lock_text': text, 'patches': patches,
            'patch_set_sha256': hashlib.sha256(json.dumps(patches, sort_keys=True).encode()).hexdigest()}


def check_artifacts(manifest: Path, base: Path) -> dict:
    records = {}
    for line in manifest.read_text().splitlines():
        digest, name = line.split(maxsplit=1)
        path = Path(name.lstrip('*'))
        if not path.is_absolute():
            path = base / path
        if sha(path) != digest:
            raise ValueError(f'graphics artifact changed: {path}')
        records[str(path)] = digest
    if not records:
        raise ValueError(f'empty graphics artifact manifest: {manifest}')
    return records


def check_renderer_artifacts(lock: Path, directory: Path) -> dict:
    # The renderer lock embeds ANGLE's relative dependency manifest too.
    # Those bytes are verified by ANGLE's own component gate below.
    records = {}
    lines = lock.read_text().splitlines()
    for relative in ('src/libvirglrenderer.1.dylib', 'server/virgl_render_server'):
        path = directory / relative
        matches = [line.split(maxsplit=1)[0] for line in lines
                   if re.fullmatch(r'[a-f0-9]{64}  ' + re.escape(str(path)), line)]
        if len(matches) != 1 or sha(path) != matches[0]:
            raise ValueError(f'renderer artifact missing or changed: {path}')
        records[str(path)] = matches[0]
    return records


def host(virgl: Path, kk: Path, mvk: Path, cgl: Path | None = None) -> dict:
    runtime = ROOT / 'build/runtime'
    specs = [
        ('virglrenderer', virgl, 'limen-artifacts.lock', 'build-venus-host', ()),
        ('kosmickrisp', kk, 'build.lock', 'build-kosmickrisp-host',
         ('0037-upstream-linear-attachments.patch', '0038-linear-input-typed-read.patch')),
        ('moltenvk', mvk, 'build.lock', 'build-moltenvk-host', ()),
        ('angle', runtime / 'angle', 'build.lock', 'build-angle-host', ()),
        ('epoxy', runtime / 'epoxy-angle', 'build.lock', 'build-epoxy-angle-host', ()),
        ('dxmt', runtime / 'dxmt', 'build.lock', 'build-dxmt-host', ()),
        ('vulkan-loader', kk / 'loader', 'build.lock', 'build-vulkan-loader-host', ()),
    ]
    if cgl:
        specs.append(('virgl-cgl', cgl, 'build.lock', 'build-virgl-cgl-host', ()))
    result = {}
    for name, directory, lockname, builder, excluded in specs:
        required = recipe_patches(builder, excluded)
        if name == 'virgl-cgl':
            required += [p for p in tracked_patches() if p.parent.name == 'virglrenderer']
        # Optional diagnostic patches have no default path in the recipe.
        record = check_lock(name, directory / lockname, required)
        source_key = 'mesa_revision' if name == 'kosmickrisp' else (
            'loader_revision' if name == 'vulkan-loader' else 'revision')
        pin = re.search(rf'^{source_key}=([a-f0-9]{{40}})$',
                        (ROOT / 'scripts' / builder).read_text(), re.MULTILINE)
        if pin is None or pin[1] not in record['lock_text']:
            raise ValueError(f'{name}: build lock does not match current source pin')
        record['source_revision'] = pin[1]
        if name == 'virglrenderer':
            artifacts = check_renderer_artifacts(directory / lockname, directory)
        elif name == 'dxmt':
            artifact = directory / 'lib/libdxmt-native.dylib'
            digest = json.loads((directory / lockname).read_text())['artifact_sha256']
            if sha(artifact) != digest:
                raise ValueError(f'graphics artifact changed: {artifact}')
            artifacts = {str(artifact): digest}
        else:
            artifacts = check_artifacts(directory / 'artifacts.sha256', directory)
        record.update(artifacts=artifacts, builder=builder)
        result[name] = record
    return {'schema_version': 1, 'components': result}


GUEST_GRAPHICS = ('venus', 'zink', 'zink-desktop', 'neptune', 'proton',
                  'vkd3d-proton', 'wine-vkd3d', 'dxvk-compat', 'legacy-compat')


def check_guest_record(record: dict) -> None:
    components = record['components']
    if record.get('schema_version') != 1 or not {'venus', 'zink'} <= components.keys():
        raise ValueError('guest graphics provenance must identify Venus and Zink')
    venus = recipe_patches('build-venus-guest')
    stable_pin = re.search(
        r'guest_mesa_stable_revision=(\w+)', (ROOT / 'config/guest-mesa-stable.env').read_text())[1]
    baseline_pin = re.search(r'mesa_revision=([a-f0-9]{40})',
                             (ROOT / 'scripts/build-venus-guest').read_text())[1]
    pin = components['venus']['source_revision']
    if pin not in (stable_pin, baseline_pin):
        raise ValueError('guest Venus: unknown source revision; rebuild with the current pin')
    stable = pin == stable_pin
    omit = '0010-upstream-venus-tls-unload.patch' if stable else '0011-upstream-venus-sync-fd-signal-payload.patch'
    venus = [p for p in venus if p.name != omit and (
        'zink-desktop' in components or p.name[:4] not in ('0007', '0008'))]
    for name, component in components.items():
        hashes = {p['sha256'] for p in component.get('patches', [])}
        required = venus if name == 'venus' else []
        # The runtime assembler defines the frozen Proton/Neptune patch set,
        # including both Neptune ABIs. Do not consult a developer's in-progress
        # build-neptune-guest overrides when validating a frozen user runtime.
        if name not in ('venus', 'zink'):
            recipe = (ROOT / 'scripts/build-runtime-guest').read_text().replace('\\\n', ' ')
            for args in re.findall(r'write_component_patches ' + re.escape(name) + r'\s+([^\n]+)', recipe):
                required += [ROOT / p for p in re.findall(r'patches/[\w./-]+\.patch', args)]
        if name == 'zink':
            if component.get('source_revision') != pin:
                raise ValueError('guest Zink: source revision differs from the selected Mesa pin')
            required = recipe_patches('build-zink-guest')
            required = [p for p in required if p.name[:4] not in ('0004', '0006') and (
                not stable or p.name[:4] != '0009')]
        missing = [str(p.relative_to(ROOT)) for p in required if sha(p) not in hashes]
        if missing:
            raise ValueError(f'guest {name}: stale seed; missing current patches: {missing}')
        for patch in component.get('patches', []):
            candidates = [p for p in tracked_patches() if p.name == patch['id']]
            if len(candidates) != 1 or sha(candidates[0]) != patch['sha256']:
                raise ValueError(f'guest {name}: unknown or changed patch: {patch}')


def guest_tree(stage: Path) -> dict:
    manifest = tomllib.loads((stage / 'usr/local/share/limen/runtime-manifest.toml').read_text())
    result = {}
    for name in GUEST_GRAPHICS:
        component = manifest.get('components', {}).get(name)
        if component is None:
            continue
        for artifact in component.get('artifacts', []):
            if sha(stage / artifact['path'].lstrip('/')) != artifact['sha256']:
                raise ValueError(f'guest {name}: artifact changed: {artifact["path"]}')
        result[name] = component
    record = {'schema_version': 1, 'components': result}
    check_guest_record(record)
    for component in result.values():
        patches = {p['id']: p['sha256'] for p in component.get('patches', [])}
        component['patch_set_sha256'] = hashlib.sha256(json.dumps(patches, sort_keys=True).encode()).hexdigest()
    return record


def resolve_seed_path(debugfs: Path, seed: Path, guest: str) -> str:
    """Follow guest links inside ext4, without resolving them on the host."""
    path = posixpath.normpath('/' + guest.lstrip('/'))
    for _ in range(16):
        stat = subprocess.run([str(debugfs), '-R', f'stat {path}', str(seed)],
                              check=True, capture_output=True, text=True).stdout
        if not re.search(r'Type:\s+symlink\b', stat):
            return path
        fast = re.search(r'^Fast link dest: "(.*)"$', stat, re.MULTILINE)
        target = fast[1] if fast else subprocess.run(
            [str(debugfs), '-R', f'cat {path}', str(seed)], check=True,
            capture_output=True, text=True).stdout
        path = posixpath.normpath(posixpath.join(posixpath.dirname(path), target))
    raise ValueError(f'too many symbolic links in guest graphics artifact: {guest}')


def guest_seed(seed: Path) -> dict:
    # Read-only, offline, and small: extract only the signed manifest and its
    # graphics artifacts, not another full disk. The package gate separately
    # verifies the signature and complete desktop/runtime closure.
    debugfs = ROOT / 'build/runtime/ext4-tools/dev-bin/debugfs'
    with tempfile.TemporaryDirectory(prefix='limen-graphics-') as directory:
        stage = Path(directory)
        manifest = stage / 'usr/local/share/limen/runtime-manifest.toml'
        manifest.parent.mkdir(parents=True)
        def dump(guest: str, local: Path) -> None:
            local.parent.mkdir(parents=True, exist_ok=True)
            resolved = resolve_seed_path(debugfs, seed, guest)
            subprocess.run([str(debugfs), '-R', f'dump {resolved} {local}', str(seed)],
                           check=True, capture_output=True)
            if not local.is_file():
                raise ValueError(f'graphics seed missing {guest}')
        dump('/usr/local/share/limen/runtime-manifest.toml', manifest)
        data = tomllib.loads(manifest.read_text())
        for name in GUEST_GRAPHICS:
            for artifact in data.get('components', {}).get(name, {}).get('artifacts', []):
                dump(artifact['path'], stage / artifact['path'].lstrip('/'))
        return guest_tree(stage)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest='command', required=True)
    h = sub.add_parser('host')
    h.add_argument('--virgl', type=Path, required=True)
    h.add_argument('--kosmickrisp', type=Path, required=True)
    h.add_argument('--moltenvk', type=Path, required=True)
    h.add_argument('--cgl', type=Path)
    g = sub.add_parser('guest')
    g.add_argument('--seed', type=Path, required=True)
    pkg = sub.add_parser('package')
    pkg.add_argument('--package', type=Path, required=True)
    for p in (h, g, pkg):
        p.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    try:
        if args.command == 'host':
            record = host(args.virgl, args.kosmickrisp, args.moltenvk, args.cgl)
        elif args.command == 'guest':
            record = guest_seed(args.seed)
        else:
            manifest = json.loads(subprocess.check_output(
                ['tar', '-xOf', str(args.package), 'manifest.json']))
            record = manifest['graphics_provenance']
            check_guest_record(record)
        args.output.write_text(json.dumps(record, indent=2, sort_keys=True) + '\n')
    except (OSError, ValueError, KeyError) as exc:
        parser.exit(1, f'Graphics provenance rejected: {exc}\n')


if __name__ == '__main__':
    main()
