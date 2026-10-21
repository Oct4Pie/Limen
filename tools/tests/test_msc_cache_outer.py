#!/usr/bin/env python3
"""Exercise the patched Mesa disk-cache API using retained build utility archives.

The disk-cache OS object is rebuilt with an allocation guard so a regression in
checking the declared UINT32_MAX length is reported without a huge allocation.
"""
import argparse
import json
import os
from pathlib import Path
import shlex
import subprocess
import tempfile


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--source", type=Path, required=True)
    p.add_argument("--patched", type=Path, required=True)
    p.add_argument("--archives", type=Path, required=True)
    p.add_argument("--output", type=Path, required=True)
    args = p.parse_args()
    source, patched, archives, output = (x.resolve() for x in (args.source, args.patched, args.archives, args.output))
    output.mkdir(parents=True, exist_ok=True)
    root = Path(__file__).resolve().parents[2]
    commands = json.loads((archives / "compile_commands.json").read_text())
    command = next(x for x in commands if x["file"].endswith("/disk_cache_os.c"))
    flags = [x for x in shlex.split(command["command"]) if x.startswith("-D") and x != "-DNDEBUG"]
    flags += ["-std=c11", "-O1", "-g", "-fsanitize=address,undefined", "-fno-omit-frame-pointer",
              "-I" + str(patched / "src"), "-I" + str(source / "src"), "-I" + str(source / "include")]
    obj = output / "disk_cache_os_guarded.o"
    exe = output / "msc-cache-outer"
    subprocess.run(["clang", *flags, "-Dmalloc=msc_test_malloc", "-c", str(patched / "src/util/disk_cache_os.c"), "-o", str(obj)], check=True)
    libs = [str(archives / x) for x in ["libmesa_util.a", "libmesa_util_simd.a", "libblake3.a", "libmesa_util_c11.a"]]
    subprocess.run(["clang", *flags, str(root / "tools/tests/msc_cache_outer.c"), str(obj), *libs, "-lz", "-lpthread", "-o", str(exe)], check=True)
    with tempfile.TemporaryDirectory(prefix="records-", dir=output) as cache_dir:
        env = dict(os.environ, ASAN_OPTIONS="detect_leaks=0:allocator_may_return_null=1")
        result = subprocess.run([str(exe), cache_dir], env=env, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        (output / "result.txt").write_text(result.stdout)
        print(result.stdout, end="")
        result.check_returncode()


if __name__ == "__main__":
    main()
