"""Cross-build the optional, read-only FEX graphics provider on ARM64 Linux.

The Debian snapshot authenticates every package; packages.lock and deb hashes
freeze the complete closure. No foreign executable is invoked by this builder.
"""
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import struct
import tarfile


def run(*args, **kwargs):
    return subprocess.run(args, check=True, **kwargs)


def output(*args):
    if args[0] == 'readelf':
        args = ('x86_64-linux-gnu-readelf', *args[1:])
    return subprocess.check_output(args, text=True)


def build():
    assert output('dpkg', '--print-architecture').strip() == 'arm64'
    out = Path('/out')
    root = out / 'root'
    if root.exists():
        shutil.rmtree(root)
    root.mkdir()
    backend = out / 'wayland-egl'
    backend.mkdir(exist_ok=True)
    header = backend / 'wayland-egl-backend.h'
    run('curl', '-fLsS', 'https://gitlab.freedesktop.org/wayland/wayland/-/raw/1.23.1/egl/wayland-egl-backend.h',
        '-o', str(header))
    assert hashlib.sha256(header.read_bytes()).hexdigest() == '67c2d417bed6020ce80ddc1c0e76eaf8f1f0e13b2103e9549188034324104824'
    (backend / 'wayland-egl-backend.pc').write_text(
        f'Name: wayland-egl-backend\nDescription: Wayland EGL backend interface\nVersion: 3\nCflags: -I{backend}\n')
    for arch, cpu, compiler, triple in (
        ('amd64', 'x86_64', 'x86_64-linux-gnu', 'x86_64-linux-gnu'),
        ('i386', 'x86', 'i686-linux-gnu', 'i386-linux-gnu'),
    ):
        cross = out / f'{arch}.ini'
        cross.write_text(f'''[binaries]
c = '{compiler}-gcc'
cpp = '{compiler}-g++'
ar = '{compiler}-ar'
nm = '{compiler}-nm'
strip = '{compiler}-strip'
pkg-config = 'pkg-config'
llvm-config = 'false'
[properties]
needs_exe_wrapper = true
pkg_config_libdir = ['/usr/lib/{triple}/pkgconfig', '/usr/share/pkgconfig', '{backend}']
[host_machine]
system = 'linux'
cpu_family = '{cpu}'
cpu = '{cpu}'
endian = 'little'
''')
        build_dir = out / f'build-{arch}'
        options = ['--buildtype=release', '--prefix=/usr', f'--libdir=lib/{triple}',
                   '-Dvulkan-drivers=virtio', '-Dgallium-drivers=zink',
                   '-Dplatforms=x11,wayland', '-Dglx=dri', '-Degl=enabled',
                   '-Dgbm=enabled', '-Dglvnd=enabled', '-Dllvm=disabled',
                   '-Dshared-glapi=enabled', '-Dopengl=true', '-Dgles1=disabled',
                   '-Dgles2=enabled', '-Dvideo-codecs=', '-Dbuild-tests=false',
                   '-Db_lto=false', '-Dtools=']
        flags = '-ffile-prefix-map=/src=/usr/src/limen -ffile-prefix-map=/out=/usr/src/limen-build'
        options += [f'-Dc_args={flags}', f'-Dcpp_args={flags}']
        run('meson', 'setup', *(['--reconfigure'] if (build_dir / 'build.ninja').exists() else []),
            str(build_dir), '/src', '--cross-file', str(cross), *options)
        run('meson', 'compile', '-C', str(build_dir), '-j', os.environ.get('LIMEN_BUILD_JOBS', '2'))
        run('meson', 'install', '-C', str(build_dir), '--no-rebuild', '--strip',
            env=dict(os.environ, DESTDIR=str(root)))

    for deb in sorted(Path('/foreign-debs').glob('*.deb')):
        run('dpkg-deb', '-x', str(deb), str(root))
    # Resolve exactly the ELF dependency closure. Copying the whole sysroot
    # would accidentally bring Debian Mesa/LLVM/software drivers with it.
    def copy_library(triple, name):
        target = root / 'usr/lib' / triple / name
        if target.exists() or target.is_symlink():
            return
        source = Path('/usr/lib', triple, name)
        assert source.exists(), source
        target.parent.mkdir(parents=True, exist_ok=True)
        if source.is_symlink():
            link = os.readlink(source)
            assert '/' not in link, (source, link)
            target.symlink_to(link)
            copy_library(triple, link)
        else:
            shutil.copy2(source, target)
    for triple, interpreter in (('x86_64-linux-gnu', 'ld-linux-x86-64.so.2'),
                               ('i386-linux-gnu', 'ld-linux.so.2')):
        # Older Steam runtime helpers still DT_NEEDED these pre-2.34 glibc
        # sonames, even though our freshly linked tools don't reference them.
        for name in (interpreter, 'libvulkan.so.1', 'libGL.so.1', 'libEGL.so.1', 'libGLESv2.so.2',
                     'libdl.so.2', 'libpthread.so.0', 'librt.so.1', 'libutil.so.1',
                     'libresolv.so.2', 'libnss_dns.so.2', 'libnss_files.so.2'):
            copy_library(triple, name)
    # Valve's emulator.json requires ARM64 libc/libstdc++ inside the x86 Steam
    # container so its native FEX engine can run there. These are guest-side
    # engine dependencies, not another game runtime or macOS executables.
    for name in ('ld-linux-aarch64.so.1', 'libc.so.6', 'libstdc++.so.6', 'libgcc_s.so.1',
                 'libm.so.6', 'libdl.so.2', 'libpthread.so.0', 'librt.so.1',
                 'libutil.so.1', 'libresolv.so.2', 'libnss_dns.so.2', 'libnss_files.so.2'):
        copy_library('aarch64-linux-gnu', name)
    for utility in ('/usr/sbin/ldconfig', '/usr/bin/locale', '/usr/bin/localedef', '/usr/bin/ldd'):
        target = root / utility.removeprefix('/')
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(utility, target)
    checked = set()
    while True:
        pending = [p for p in root.rglob('*') if p.is_file() and not p.is_symlink() and p not in checked]
        if not pending:
            break
        for path in pending:
            checked.add(path)
            with path.open('rb') as stream:
                if stream.read(4) != b'\x7fELF':
                    continue
            header = output('readelf', '-h', str(path))
            triple = ('aarch64-linux-gnu' if 'AArch64' in header else
                      'x86_64-linux-gnu' if 'X86-64' in header else 'i386-linux-gnu')
            for needed in re.findall(r'\(NEEDED\).*?\[(.*?)\]', output('readelf', '-d', str(path))):
                copy_library(triple, needed)
    # Debian merged-/usr layout, also used by pressure-vessel/FEX resolution.
    for name in ('lib', 'bin', 'sbin', 'lib64'):
        path = root / name
        if not path.exists():
            path.symlink_to(f'usr/{name}')
    (root / 'usr/lib64').mkdir(exist_ok=True)
    (root / 'usr/lib64/ld-linux-x86-64.so.2').symlink_to('../lib/x86_64-linux-gnu/ld-linux-x86-64.so.2')
    (root / 'usr/lib/ld-linux.so.2').symlink_to('i386-linux-gnu/ld-linux.so.2')
    (root / 'usr/lib/ld-linux-aarch64.so.1').symlink_to('aarch64-linux-gnu/ld-linux-aarch64.so.1')
    (root / 'usr/bin/sh').unlink(missing_ok=True)
    (root / 'usr/bin/sh').symlink_to('dash')
    (root / 'etc').mkdir(exist_ok=True)
    (root / 'var/cache/ldconfig').mkdir(parents=True, exist_ok=True)
    # glibc 2.41's ARM64 ldconfig parses both ELF classes but tags every ELF64
    # entry with its build architecture. Generate with that native tool, then
    # translate only its architecture flags to x86-64 (glibc ldconfig.h). The
    # little-endian cache structures are identical; never execute x86 tools.
    run('/sbin/ldconfig', '-X', '--format=new', '-r', str(root),
        '-C', '/var/cache/ldconfig/ld.so.cache',
        '/usr/lib/x86_64-linux-gnu', '/usr/lib/i386-linux-gnu', '/usr/lib/aarch64-linux-gnu')
    cache_path = root / 'var/cache/ldconfig/ld.so.cache'
    cache = bytearray(cache_path.read_bytes())
    assert cache[:20] == b'glibc-ld.so.cache1.1'
    count = struct.unpack_from('<I', cache, 20)[0]
    assert 0 < count < 4096 and 48 + count * 24 <= len(cache)
    for index in range(count):
        offset = 48 + index * 24
        flags = struct.unpack_from('<I', cache, offset)[0]
        assert flags in (3, 0xa03), hex(flags)
        value = struct.unpack_from('<I', cache, offset + 8)[0]
        name = bytes(cache[value:cache.index(0, value)]).decode()
        if flags == 0xa03 and '/x86_64-linux-gnu/' in name:
            struct.pack_into('<I', cache, offset, 0x303)
    cache_path.write_bytes(cache)
    (root / 'var/cache/ldconfig/aux-cache').unlink(missing_ok=True)
    (root / 'etc/ld.so.cache').symlink_to('../var/cache/ldconfig/ld.so.cache')
    (root / 'etc/ld.so.conf').write_text('/usr/lib/x86_64-linux-gnu\n/usr/lib/i386-linux-gnu\n')
    (out / 'ldconfig.lock').write_text(output('/sbin/ldconfig', '-p', '-C', str(cache_path)))
    # Never install a software renderer or any hardware driver into the provider.
    for path in root.rglob('*'):
        if path.name.endswith(('.a', '.h', '.pc')) and path.is_file():
            path.unlink()
    for name in ('include', 'share/man', 'share/info', 'share/bash-completion'):
        shutil.rmtree(root / 'usr' / name, ignore_errors=True)
    licenses = root / 'usr/share/doc/linux-games'
    licenses.mkdir(parents=True)
    shutil.copy2('/src/docs/license.rst', licenses / 'Mesa-license.rst')
    for package in output('dpkg-query', '-W', '-f=${binary:Package}\n').splitlines():
        if package.endswith((':amd64', ':i386')):
            name = package.split(':')[0]
            copyright_file = Path('/usr/share/doc', name, 'copyright')
            if copyright_file.is_file():
                shutil.copy2(copyright_file, licenses / f'{name}.copyright')
    manifest = {'graphics_provider_v0': {
        'root': './', 'locales': False, 'va_api': False, 'vdpau': False,
        'architectures': {triple: {
            'dri': f'/usr/lib/{triple}/dri',
            'fallback_library_paths': [f'/usr/lib/{triple}'],
        } for triple in ('x86_64-linux-gnu', 'i386-linux-gnu')}}}
    manifest['graphics_provider_v0']['architectures']['aarch64-linux-gnu'] = {
        'fallback_library_paths': ['/usr/lib/aarch64-linux-gnu']}
    (root / 'graphics_provider.json').write_text(json.dumps(manifest, indent=2) + '\n')
    # ICDs must resolve *inside* FEX/pressure-vessel, without a host ABI path.
    icds = root / 'usr/share/vulkan/icd.d'
    data = json.loads(next(icds.glob('*.json')).read_text())
    data['ICD']['library_path'] = 'libvulkan_virtio.so'
    for path in icds.glob('*.json'):
        path.unlink()
    (icds / 'virtio_icd.json').write_text(json.dumps(data, sort_keys=True) + '\n')
    packages = output('dpkg-query', '-W', '-f=${Package}:${Architecture}\t${Version}\n')
    (out / 'packages.lock').write_text('\n'.join(sorted(packages.splitlines())) + '\n')
    # Verify both game ABIs and the narrow ARM64 engine dependency closure.
    elf = []
    for path in root.rglob('*'):
        if path.is_symlink() or not path.is_file():
            continue
        with path.open('rb') as stream:
            if stream.read(4) != b'\x7fELF':
                continue
        header = output('readelf', '-h', str(path))
        assert re.search(r'Machine:\s+(Advanced Micro Devices X86-64|Intel 80386|AArch64)', header), path
        if 'AArch64' in header:
            assert (str(path.relative_to(root)).startswith('usr/lib/aarch64-linux-gnu/')
                    or str(path.relative_to(root)) in ('usr/sbin/ldconfig', 'usr/bin/locale', 'usr/bin/localedef')), path
        dynamic = output('readelf', '-d', str(path))
        triple = ('aarch64-linux-gnu' if 'AArch64' in header else
                  'x86_64-linux-gnu' if 'X86-64' in header else 'i386-linux-gnu')
        for needed in re.findall(r'\(NEEDED\).*?\[(.*?)\]', dynamic):
            assert (root / 'usr/lib' / triple / needed).exists(), (path, needed)
        elf.append(str(path.relative_to(root)))
    (out / 'elf-files.json').write_text(json.dumps(elf, indent=2) + '\n')
    records = [line.split('\t') for line in packages.splitlines()]
    pinned = [f'{name}={version}' for name, version in records if name.endswith((':amd64', ':i386'))
              or name in ('libc6:arm64', 'libstdc++6:arm64', 'libgcc-s1:arm64')]
    checksums = {}
    for stanza in output('apt-cache', 'show', *pinned).split('\n\n'):
        fields = dict(line.split(': ', 1) for line in stanza.splitlines() if ': ' in line and not line.startswith(' '))
        if 'SHA256' in fields:
            key = fields['Package'] + ':' + fields['Architecture'] + '=' + fields['Version']
            checksums[key] = {name: fields[name] for name in ('SHA256', 'Filename', 'Size')}
    assert set(pinned) <= set(checksums), set(pinned) - set(checksums)
    (out / 'packages.sha256.json').write_text(json.dumps(checksums, indent=2, sort_keys=True) + '\n')
    # A tar package can be extracted by macOS's ARM64 bsdtar, then exposed on
    # the existing read-only Settings share. No guest mount/host x86 tool.
    image = out / 'linux-games.tar.zst'
    with tarfile.open(out / 'linux-games.tar', 'w', format=tarfile.PAX_FORMAT) as tar:
        for path in sorted(root.rglob('*')):
            info = tar.gettarinfo(str(path), arcname=str(path.relative_to(root)))
            info.uid = info.gid = info.mtime = 0
            info.uname = info.gname = ''
            if info.isfile():
                with path.open('rb') as stream:
                    tar.addfile(info, stream)
            else:
                tar.addfile(info)
    run('zstd', '-q', '-f', '-T1', '-10', str(out / 'linux-games.tar'), '-o', str(image))
    (out / 'linux-games.tar').unlink()
    digest = hashlib.file_digest(image.open('rb'), 'sha256').hexdigest()
    (out / 'artifact.json').write_text(json.dumps({
        'schema_version': 1, 'sha256': digest, 'download_bytes': image.stat().st_size,
        'installed_bytes': sum(p.stat().st_size for p in root.rglob('*') if p.is_file() and not p.is_symlink()),
        'mesa_revision': '31e9a6b2e95e30d84bf3177d1f497d063e59b6b2',
        'abis': ['x86_64', 'i386'], 'builder_arch': 'aarch64',
        'native_engine_dependencies': 'aarch64',
    }, indent=2) + '\n')


if __name__ == '__main__':
    build()
