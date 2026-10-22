#!/usr/bin/env python3
"""Render native/MSL minLOD controls with live descriptors and a CPU oracle."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from msc_host_common import verify_loaded_libraries, verify_compiler_selection

PHASES = ["zero", "fractional", "floor-boundary", "base-mip", "live-update",
          "descriptor-copy", "update-back", "null", "restore"]
FEATURES = "MSC_MIN_LOD_FEATURES minLod=1 robustImageAccess2=1 nullDescriptor=1 all_other_features=0"

def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("driver", "converter", "output"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--baseline", action="store_true",
                        help="Require the old native path to fail while MSL passes; preserve actual results.")
    parser.add_argument("--disable-minlod", action="store_true",
                        help="Disable the device feature and set every view clamp to zero.")
    parser.add_argument("--push", action="store_true", help="Exercise minLOD push descriptor snapshots.")
    parser.add_argument("--sampler-clamp", action="store_true", help="Test image clamps above and below sampler LOD 0.25.")
    args = parser.parse_args()
    phases_expected = PHASES.copy()
    if args.push:
        phases_expected[5] = "push-copy-value"
    driver, converter, output = [getattr(args, n).resolve() for n in ("driver", "converter", "output")]
    output.mkdir(parents=True, exist_ok=False)
    build = output / "fixture"
    build.mkdir()
    root = Path(__file__).resolve().parents[2]
    sources = [root / "tools/tests" / name for name in
               ("msc_min_lod.c", "msc_min_lod.frag", "msc_sample_output.vert", "kosmickrisp_geometry_shader.c")]
    compiler = Path("/usr/bin/clang")
    glslang = Path("/opt/homebrew/bin/glslangValidator")
    validator = Path("/opt/homebrew/bin/spirv-val")
    executable = build / "msc-min-lod"
    source_copy=output / "sources"
    source_copy.mkdir()
    for source in [*sources, Path(__file__).resolve()]:
        shutil.copy2(source, source_copy / source.name)
    commands = []
    def build_run(command):
        p = subprocess.run([str(x) for x in command], text=True, capture_output=True)
        commands.append({"command": [str(x) for x in command], "exit": p.returncode,
                         "stdout": p.stdout, "stderr": p.stderr})
        (output / "build.json").write_text(json.dumps(commands, indent=2) + "\n")
        if p.returncode:
            raise RuntimeError(p.stdout + p.stderr)
    build_run([compiler, "-arch", "arm64", "-O2", "-Wall", "-Wextra",
               "-I" + str(root / "build/upstream/vulkan-headers/include"), sources[0],
               "-L" + str(driver / "loader/lib"), "-lvulkan.1",
               "-Wl,-rpath," + str(driver / "loader/lib"), "-o", executable])
    spirv = []
    for source in (sources[2], sources[1]):
        target = build / (source.name + ".spv")
        build_run([glslang, "-V", "--target-env", "vulkan1.2", source, "-o", target])
        build_run([validator, "--target-env", "vulkan1.2", target])
        spirv.append(target)
    base = {k: v for k, v in os.environ.items()
            if not k.startswith(("DYLD_", "VK_", "MESA_", "LIMEN_KK_", "DXIL_"))}
    base.update(DYLD_LIBRARY_PATH=f"{driver}/lib:{driver}/loader/lib", DYLD_PRINT_LIBRARIES="1",
                VK_DRIVER_FILES=str(driver / "icd.d/kosmickrisp_mesa_icd.aarch64.json"),
                LIMEN_KK_MSC_DYLIB=str(converter), LIMEN_KK_MSC_COMPARE="1",
                LIMEN_KK_CACHE_LOG="1", LIMEN_KK_METAL_CACHE_DIR="0", MESA_SHADER_CACHE_DISABLE="true")
    files = [*sources, Path(__file__).resolve(), executable, *spirv, converter,
             driver / "build.lock", driver / "lib/libvulkan_kosmickrisp.dylib",
             driver / "lib/libSPIRV-Tools.dylib", driver / "loader/lib/libvulkan.1.dylib"]
    inputs = {"baseline": args.baseline, "feature_minlod_enabled": not args.disable_minlod,
              "strict_msc": True, "single_pipeline_reused": True, "push_descriptors": args.push,
              "sampler_lod_min": .25 if args.sampler_clamp else 0,
              "sampler_lod_max": .25 if args.sampler_clamp else 3,
              "sha256": {str(f): digest(f) for f in files},
              "environment": {k: v for k, v in base.items()
                              if k.startswith(("DYLD_", "VK_", "MESA_", "LIMEN_"))}}
    (output / "inputs.json").write_text(json.dumps(inputs, indent=2) + "\n")
    results = []
    for mode in ("msl", "msc"):
        env = dict(base, LIMEN_KK_SHADER_COMPILER=mode)
        command = [str(executable), *map(str, spirv)]
        if args.disable_minlod:
            command.append("--disable-minlod")
        if args.push:
            command.append("--push")
        if args.sampler_clamp:
            command.append("--sampler-clamp")
        try:
            p = subprocess.run(command, env=env, text=True, capture_output=True, timeout=90)
            stdout, stderr, code = p.stdout, p.stderr, p.returncode
        except subprocess.TimeoutExpired as error:
            def text(value):
                return value.decode(errors="replace") if isinstance(value, bytes) else value or ""
            stdout, stderr, code = text(error.stdout), text(error.stderr), "timeout"
        (output / (mode + ".stdout")).write_text(stdout)
        (output / (mode + ".stderr")).write_text(stderr)
        try:
            records = [json.loads(line) for line in stdout.splitlines() if line.strip()]
        except ValueError:
            records = []
        phases = [r for r in records if "phase" in r]
        summary = [r for r in records if r.get("summary")]
        loaded = verify_loaded_libraries(stderr, driver, converter, mode)
        selection = verify_compiler_selection(stderr)
        checks = {"complete": code in (0, 1) and len(records) == 10 and len(summary) == 1,
                  "exact_phases": [r["phase"] for r in phases] == phases_expected,
                  "exact_values": len(phases) == 9 and all(len(r.get("values", [])) == 96 for r in phases),
                  "loaded_libraries": loaded["verified"],
                  "compiler": selection["verified"] if mode == "msc" else not loaded["loaded"]["converter"],
                  "features": stderr.count(FEATURES.replace("minLod=1", "minLod=0")
                                           if args.disable_minlod else FEATURES) == 1,
                  "binding": stderr.count("MSC_MIN_LOD_BINDING mode=" + ("push" if args.push else "set")) == 1,
                  "guards": len(phases) == 9 and all(r["guard_mismatches"] == 0 for r in phases),
                  "totals": len(summary) == 1 and summary[0]["checked_components"] == 864
                            and summary[0]["guard_words"] == 144 and summary[0]["pipelines"] == 1,
                  "output": code == 0 and len(summary) == 1 and summary[0]["mismatches"] == 0}
        row = {"mode": mode, "exit": code, "command": command, "checks": checks,
               "phases": phases, "summary": summary, "loader": loaded, "compiler_selection": selection,
               "success": all(checks.values())}
        results.append(row)
        (output / "results.json").write_text(json.dumps(results, indent=2) + "\n")
        print(json.dumps({"mode": mode, "exit": code, "success": row["success"],
                          "failed_checks": [k for k, v in checks.items() if not v],
                          "summary": summary}), flush=True)
    comparable = all(len(r["phases"]) == 9 for r in results)
    difference = max((abs(a-b) for x, y in zip(results[0]["phases"], results[1]["phases"])
                      for a, b in zip(x["values"], y["values"])), default=0) if comparable else None
    success = all(r["success"] for r in results) and difference is not None and difference <= .001
    baseline_sensitive = args.baseline and results[0]["success"] and not results[1]["success"] and all(
        value for key, value in results[1]["checks"].items() if key != "output") and results[1]["exit"] == 1
    report = {"native_output_passed": results[1]["success"], "msl_output_passed": results[0]["success"],
              "msl_native_max_difference": difference, "comparison_passed": success,
              "baseline_sensitivity_passed": baseline_sensitive, "gpu_output_checked": comparable,
              "success": baseline_sensitive if args.baseline else success}
    (output / "summary.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report), flush=True)
    return 0 if report["success"] else 1

if __name__ == "__main__":
    raise SystemExit(main())
