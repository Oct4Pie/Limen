"""Checks shared by the isolated native MSC qualification runners."""
from pathlib import Path
import hashlib
import re


def verify_loaded_libraries(stderr, driver, converter, mode):
    """Require actual dyld paths, rejecting extra copies of pinned libraries.

    A requested ICD path or driver name is not evidence of the loaded image:
    DYLD_LIBRARY_PATH can substitute a different library with the same name.
    """
    driver, converter = Path(driver).resolve(), Path(converter).resolve()
    paths = sorted({Path(p).resolve() for p in re.findall(
        r'^dyld\[\d+\]:\s+(?:<[^>]+>\s+)?(/[^\n]+)$', stderr, re.M)})
    expected = {
        'driver': driver / 'lib/libvulkan_kosmickrisp.dylib',
        'spirv_tools': driver / 'lib/libSPIRV-Tools.dylib',
        'loader': driver / 'loader/lib/libvulkan.dylib',
        'converter': converter,
    }
    patterns = {
        'driver': re.compile(r'^libvulkan_kosmickrisp\.dylib$'),
        'spirv_tools': re.compile(r'^libSPIRV-Tools(?:\.[0-9]+)*\.dylib$'),
        'loader': re.compile(r'^libvulkan(?:\.[0-9]+)*\.dylib$'),
        'converter': re.compile(r'^libmetalirconverter\.dylib$'),
    }
    errors, loaded = [], {}
    for name, pattern in patterns.items():
        found = [p for p in paths if pattern.match(p.name)]
        loaded[name] = [str(p) for p in found]
        required = name != 'converter' or mode == 'msc'
        target = expected[name].resolve()
        def accepted(actual):
            if actual == target:
                return True
            # The pinned loader installs both its unversioned filename and its
            # versioned install name. Accept that alias only in the same staged
            # directory and only when the bytes match the pinned target.
            return (name == 'loader' and actual.parent == target.parent and
                    actual.is_file() and target.is_file() and
                    hashlib.sha256(actual.read_bytes()).digest() ==
                    hashlib.sha256(target.read_bytes()).digest())
        if required and not any(accepted(p) for p in found):
            errors.append(f'{name}: expected dyld image missing: {target}')
        for actual in found:
            if not accepted(actual):
                errors.append(f'{name}: unexpected dyld image: {actual}')
    return {'verified': not errors, 'loaded': loaded, 'errors': errors}
