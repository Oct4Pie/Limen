#!/usr/bin/env python3
"""Build and run the MSC fragment admission output check (patch 0216).

Each case renders once with MSL and once with strict MSC on one KK driver
folder (lib/, loader/lib/, icd.d/, bin/). It passes when strict MSC creates
the pipeline and its pixels match MSL byte for byte.
"""
import argparse
import json
from pathlib import Path
import subprocess

CASES = ("retype", "sample")
GLSLANG = "/opt/homebrew/bin/glslangValidator"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--driver", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[2]
    driver, out = args.driver.resolve(), args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    tests = root / "tools/tests"
    shaders = {"vert": tests / "msc_fragment_admission.vert",
               **{c: tests / f"msc_fragment_admission_{c}.frag" for c in CASES}}
    for name, path in shaders.items():
        subprocess.run([GLSLANG, "-V", "--target-env", "vulkan1.3", str(path), "-o",
                        str(out / f"{name}.spv")], check=True, capture_output=True)
    binary = out / "msc-fragment-admission"
    loader = driver / "loader/lib"
    subprocess.run(["/usr/bin/clang", "-O2", "-Wall", "-Wextra", "-Werror", "-I/opt/homebrew/include",
                    str(tests / "msc_fragment_admission.c"), f"-L{loader}", "-lvulkan.1",
                    f"-Wl,-rpath,{loader}", "-o", str(binary)], check=True)
    base = {"HOME": str(Path.home()), "PATH": "/usr/bin:/bin",
            "DYLD_LIBRARY_PATH": f"{driver}/lib:{loader}", "DYLD_PRINT_LIBRARIES": "1",
            "VK_DRIVER_FILES": str(driver / "icd.d/kosmickrisp_mesa_icd.aarch64.json"),
            "LIMEN_KK_MSC_DYLIB": str(driver / "lib/libmetalirconverter.dylib"),
            "LIMEN_KK_MSC_LEAN": "0", "MESA_KK_EXPERIMENTAL": "custom_border,sparse_non_resident_strict",
            "MESA_SHADER_CACHE_DISABLE": "true", "LIMEN_KK_METAL_CACHE_DIR": "0"}
    results = {}
    for case in CASES:
        runs = {}
        for mode, strict in (("msl", "0"), ("msc", "1")):
            proc = subprocess.run([str(binary), case, str(out / "vert.spv"), str(out / f"{case}.spv")],
                                  env=dict(base, LIMEN_KK_SHADER_COMPILER=mode, LIMEN_KK_MSC_COMPARE=strict),
                                  capture_output=True, text=True, timeout=120)
            (out / f"{case}-{mode}.txt").write_text(proc.stdout)
            (out / f"{case}-{mode}.err").write_text(proc.stderr)
            loaded = [l for l in proc.stderr.splitlines() if l.startswith("dyld") and "libvulkan_kosmickrisp" in l]
            runs[mode] = dict(exit=proc.returncode, pixels=proc.stdout,
                              driver_loaded=bool(loaded) and all(str(driver) in l for l in loaded),
                              paths=[l.split()[1] for l in proc.stderr.splitlines()
                                     if l.startswith("LIMEN_KK_SHADER_COMPILER ")])
        msc = runs["msc"]
        results[case] = dict(
            msl_exit=runs["msl"]["exit"], msc_exit=msc["exit"], msc_paths=msc["paths"],
            drivers_verified=runs["msl"]["driver_loaded"] and msc["driver_loaded"],
            identical=runs["msl"]["pixels"] == msc["pixels"] and bool(msc["pixels"]),
            passed=(runs["msl"]["exit"] == 0 and msc["exit"] == 0 and msc["paths"] == ["path=msc"] and
                    runs["msl"]["pixels"] == msc["pixels"] and runs["msl"]["driver_loaded"] and msc["driver_loaded"]))
    (out / "results.json").write_text(json.dumps(results, indent=2) + "\n")
    print(json.dumps(results, indent=2))
    return 0 if all(r["passed"] for r in results.values()) else 1


if __name__ == "__main__":
    raise SystemExit(main())
