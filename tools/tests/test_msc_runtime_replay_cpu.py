#!/usr/bin/env python3
"""Exercise real Fossilize application admission without loading Vulkan.

Uses an already-built dedicated native Linux replayer. The CPU control changes
only VulkanDevice::init_device in a disposable copy: after profile admission it
uses upstream's CPU null-device double at the loader boundary. Production
sources/binary remain unchanged.
All archives contain application metadata only, never pipelines.
 SPDX-License-Identifier: MIT
"""
import argparse
import copy
import json
import os
from pathlib import Path
import platform
import struct
import subprocess
import zlib

ROOT = Path(__file__).resolve().parents[2]
MAGIC = b"\x81FOSSILIZEDB\0\0\0\x06"
BOUNDARY = "LIMEN_FOSSILIZE_CPU_DEVICE_BOUNDARY"


def archive(path, entries):
    data = bytearray(MAGIC)
    for index, entry in enumerate(entries):
        payload = entry if isinstance(entry, bytes) else json.dumps(entry).encode()
        key = f"{0:024x}{index + 1:016x}".encode()
        data.extend(key + struct.pack("<4I", len(payload), 1, zlib.crc32(payload), len(payload)) + payload)
    path.write_bytes(data)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", type=Path, required=True)
    parser.add_argument("--build", type=Path, required=True)
    parser.add_argument("--capture", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if platform.system() != "Linux" or platform.machine() not in ("aarch64", "arm64"):
        raise SystemExit("requires the native AArch64 Linux builder; never uses a VM or GPU")
    source, build, out = args.source.resolve(), args.build.resolve(), args.output.resolve()
    if not out.is_relative_to((ROOT / "build/results").resolve()):
        raise SystemExit("output must be under build/results")
    out.mkdir(parents=True, exist_ok=False)
    profile = json.loads(args.capture.read_text())
    (out / "profile.json").write_text(json.dumps(profile))
    a = profile["application"]
    app = dict(version=6, applicationInfo=dict(
        applicationName=a["name"], engineName=a["engine"],
        applicationVersion=a["version"], engineVersion=a["engine_version"],
        apiVersion=a["api_version"]), physicalDeviceFeatures=dict(robustBufferAccess=1))
    wrong = copy.deepcopy(app)
    wrong["applicationInfo"]["applicationName"] += "-wrong-process"
    cases = [
        ("one-matching", [app], 0, 1),
        ("two-matching", [app, app], 0, 1),
        ("later-mismatch", [app, wrong], 1, 1),
        ("missing-application", [], 1, 0),
        ("malformed-application", [b"{"], 1, 0),
    ]
    # This double is generated only in the disposable test directory, never in
    # the runtime header/production patch. The full real application loop runs.
    device = (source / "cli/device.cpp").read_text()
    anchor = "\tVkApplicationInfo guest_app = guest_profile.application_info();"
    if device.count(anchor) != 1:
        raise SystemExit("reviewed device admission boundary changed")
    device = device.replace(anchor, '\tfprintf(stderr, "' + BOUNDARY + '\\n");\n\tinit_null_device();\n\treturn true;\n' + anchor, 1)
    cpu_device, cpu_object = out / "device-control.cpp", out / "device-control.o"
    cpu_device.write_text(device)
    includes = ["cli", "rapidjson/include", "cli/SPIRV-Headers/include/spirv/unified1", "cli/volk", "khronos"]
    compile_command = ["clang++", "-std=c++14", "-O0", "-DNDEBUG", "-fno-exceptions",
                       *["-I" + str(source / item) for item in includes],
                       "-c", str(cpu_device), "-o", str(cpu_object)]
    cpu_binary = out / "fossilize-replay-cpu-control"
    link_command = ["clang++", str(build / "cli/CMakeFiles/fossilize-replay.dir/fossilize_replay.cpp.o"),
                    str(cpu_object), str(build / "libfossilize.a"), str(build / "cli/libcli-utils.a"),
                    "-pthread", "-lrt", str(build / "libminiz.a"), str(build / "cli/libvolk.a"),
                    "-ldl", "-o", str(cpu_binary)]
    for name, command in [("compile", compile_command), ("link", link_command)]:
        run = subprocess.run(command, capture_output=True, text=True, timeout=120)
        (out / (name + ".log")).write_text(run.stdout + run.stderr)
        if run.returncode:
            raise SystemExit(run.stderr)
    results = []
    environment = dict(os.environ, LIMEN_FOSSILIZE_DEVICE_PROFILE=str(out / "profile.json"),
                       LD_DEBUG="libs")
    environment.pop("LD_PRELOAD", None)
    for name, entries, code, boundaries in cases:
        path = out / (name + ".foz")
        archive(path, entries)
        run = subprocess.run([str(cpu_binary), "--num-threads", "1", str(path)],
                             cwd=out, env=environment, capture_output=True, text=True, timeout=30)
        log = run.stdout + run.stderr
        (out / (name + ".log")).write_text(log)
        observed = dict(name=name, returncode=run.returncode,
                        cpu_device_boundaries=log.count(BOUNDARY),
                        vulkan_loader_seen="libvulkan" in log.lower(),
                        production_success_marker="LIMEN_FOSSILIZE_RUNTIME_PROFILE " in log)
        results.append(observed)
        if (run.returncode != code or observed["cpu_device_boundaries"] != boundaries or
                observed["vulkan_loader_seen"] or observed["production_success_marker"]):
            (out / "results.json").write_text(json.dumps(results, indent=2) + "\n")
            raise SystemExit("CPU application control failed: " + json.dumps(observed))
    # Real, unmodified production binary: invalid inputs must fail before any
    # loader is opened. The native builder container has no GPU attachment.
    production = build / "cli/fossilize-replay"
    (out / "malformed-profile.json").write_text("{")
    mismatch = copy.deepcopy(profile)
    mismatch["application"]["name"] += "-wrong-process"
    (out / "mismatched-profile.json").write_text(json.dumps(mismatch))
    admission = []
    for name, profile_name, archive_name, options in [
        ("missing-profile", None, "one-matching", []),
        ("malformed-profile", "malformed-profile.json", "one-matching", []),
        ("mismatched-profile", "mismatched-profile.json", "one-matching", []),
        ("null-device-forbidden", "profile.json", "one-matching", ["--null-device"]),
        ("missing-application", "profile.json", "missing-application", []),
        ("malformed-application", "profile.json", "malformed-application", []),
    ]:
        env = dict(environment)
        env.pop("LIMEN_FOSSILIZE_DEVICE_PROFILE", None)
        if profile_name:
            env["LIMEN_FOSSILIZE_DEVICE_PROFILE"] = str(out / profile_name)
        run = subprocess.run([str(production), "--num-threads", "1", *options,
                              str(out / (archive_name + ".foz"))],
                             cwd=out, env=env, capture_output=True, text=True, timeout=30)
        log = run.stdout + run.stderr
        (out / ("production-" + name + ".log")).write_text(log)
        row = dict(name=name, returncode=run.returncode,
                   vulkan_loader_seen="libvulkan" in log.lower(),
                   success_marker="LIMEN_FOSSILIZE_RUNTIME_PROFILE " in log,
                   cpu_device_boundaries=log.count(BOUNDARY))
        admission.append(row)
        if run.returncode != 1 or row["vulkan_loader_seen"] or row["success_marker"] or row["cpu_device_boundaries"]:
            raise SystemExit("Production admission failed: " + json.dumps(row))
    result = dict(schema=1, architecture=platform.machine(), gpu_replay=False,
                  cpu_device_double=True, production_application_loop=True, cases=results,
                  production_admission=admission)
    (out / "results.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result))


if __name__ == "__main__":
    main()
