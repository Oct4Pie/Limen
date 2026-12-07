#!/usr/bin/env python3
"""Build and run the KK tessellation emulation pixel check (patch 0220).

Each case renders once on the MSL path and once through the converter's mesh
emulation (LIMEN_KK_MSC_TESS=1, strict MSC) with one KK driver folder (lib/,
loader/lib/, icd.d/). A case passes when the converter path compiled the
pipeline, drew, and its pixels match MSL exactly. The 4x per-sample cases
allow 2/255 per channel after the resolve: per-sample interpolation matches
(a shader that writes one sample at a time differs by at most 1 level on a
few pixels), but values evaluated off the pixel centre differ in the last
bits between the two paths. Images are written as PPM next to the results.
"""
import argparse
import json
from pathlib import Path
import subprocess

CASES = (("tri", "static"), ("tri", "dynamic"), ("quad", "static"), ("quad", "dynamic"),
         ("tri", "sample"), ("quad", "sample"), ("tri", "indirect"), ("quad", "indirect"),
         ("tri", "count"), ("quad", "count"), ("join", "static"))
# "join" writes a patch output, crosses barrier() and reads it back in the
# control shader (the D3D join-phase shape). Cases listed in FALLBACK must be
# rejected to MSL with the given reason and still match.
FALLBACK = {}
GLSLANG = "/opt/homebrew/bin/glslangValidator"
W = H = 64


def pixels(text):
    return [int(v, 16) for v in text.split()]


def write_ppm(path, values):
    data = bytearray()
    for v in values:
        data += bytes((v & 0xff, (v >> 8) & 0xff, (v >> 16) & 0xff))
    path.write_bytes(b"P6 %d %d 255\n" % (W, H) + bytes(data))


def compare(a, b):
    differing, worst = 0, 0
    for x, y in zip(a, b):
        if x != y:
            differing += 1
            worst = max(worst, max(abs(((x >> s) & 0xff) - ((y >> s) & 0xff)) for s in (0, 8, 16, 24)))
    return differing, worst


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--driver", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--max-differing", type=int, default=0,
                        help="pixels allowed to differ (tessellator rounding at edges)")
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[2]
    driver, out = args.driver.resolve(), args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    tests = root / "tools/tests"
    sources = {"vert": "msc_tess_draw.vert", "frag": "msc_tess_draw.frag",
               "sample-frag": "msc_tess_draw_sample.frag"}
    for kind in ("tri", "quad", "join"):
        sources[f"{kind}-tesc"] = f"msc_tess_draw_{kind}.tesc"
        if kind != "join":
            sources[f"{kind}-tese"] = f"msc_tess_draw_{kind}.tese"
    for name, source in sources.items():
        subprocess.run([GLSLANG, "-V", "--target-env", "vulkan1.3", str(tests / source), "-o",
                        str(out / f"{name}.spv")], check=True, capture_output=True)
    binary = out / "msc-tess-draw"
    loader = driver / "loader/lib"
    subprocess.run(["/usr/bin/clang", "-O2", "-Wall", "-Wextra", "-Werror", "-I/opt/homebrew/include",
                    str(tests / "msc_tess_draw.c"), f"-L{loader}", "-lvulkan.1",
                    f"-Wl,-rpath,{loader}", "-o", str(binary)], check=True)
    base = {"HOME": str(Path.home()), "PATH": "/usr/bin:/bin",
            "DYLD_LIBRARY_PATH": f"{driver}/lib:{loader}", "DYLD_PRINT_LIBRARIES": "1",
            "VK_DRIVER_FILES": str(driver / "icd.d/kosmickrisp_mesa_icd.aarch64.json"),
            "LIMEN_KK_SHADER_COMPILER": "msc",
            "LIMEN_KK_MSC_DYLIB": str(driver / "lib/libmetalirconverter.dylib"),
            "MESA_KK_EXPERIMENTAL": "custom_border,sparse_non_resident_strict",
            "MESA_SHADER_CACHE_DISABLE": "true", "LIMEN_KK_METAL_CACHE_DIR": "0"}
    results = {}
    for kind, mode in CASES:
        case = f"{kind}-{mode}"
        frag = "sample-frag" if mode == "sample" else "frag"
        tese = "quad" if kind == "join" else kind
        shaders = [out / "vert.spv", out / f"{kind}-tesc.spv", out / f"{tese}-tese.spv", out / f"{frag}.spv"]
        runs = {}
        strict = "0" if kind in FALLBACK else "1"
        for path, env in (("msl", {}), ("tess", {"LIMEN_KK_MSC_TESS": "1", "LIMEN_KK_MSC_COMPARE": strict})):
            proc = subprocess.run([str(binary), tese, mode, *map(str, shaders)], env=dict(base, **env),
                                  capture_output=True, text=True, timeout=120)
            (out / f"{case}-{path}.txt").write_text(proc.stdout)
            (out / f"{case}-{path}.err").write_text(proc.stderr)
            loaded = [l for l in proc.stderr.splitlines() if l.startswith("dyld") and "libvulkan_kosmickrisp" in l]
            values = pixels(proc.stdout)
            if len(values) == W * H:
                write_ppm(out / f"{case}-{path}.ppm", values)
            runs[path] = dict(exit=proc.returncode, pixels=values,
                              driver_loaded=bool(loaded) and all(str(driver) in l for l in loaded),
                              compiler=[l.split()[1] for l in proc.stderr.splitlines()
                                        if l.startswith("LIMEN_KK_SHADER_COMPILER ")],
                              reasons=[l for l in proc.stderr.splitlines()
                                       if l.startswith("LIMEN_KK_SHADER_COMPILER ")],
                              skipped=[l for l in proc.stderr.splitlines() if "LIMEN_KK_MSC_TESS draw=skipped" in l])
        msl, tess = runs["msl"], runs["tess"]
        complete = len(msl["pixels"]) == W * H and len(tess["pixels"]) == W * H
        differing, worst = compare(msl["pixels"], tess["pixels"]) if complete else (W * H, 255)
        results[case] = dict(
            msl_exit=msl["exit"], tess_exit=tess["exit"], msl_compiler=msl["compiler"],
            tess_compiler=tess["compiler"], tess_skipped=tess["skipped"],
            drivers_verified=msl["driver_loaded"] and tess["driver_loaded"],
            differing_pixels=differing, max_channel_difference=worst,
            passed=(complete and msl["exit"] == 0 and tess["exit"] == 0 and
                    "path=msl" in msl["compiler"] and
                    (tess["compiler"] == ["path=msc"] if kind not in FALLBACK else
                     tess["compiler"] == ["path=msl"]) and
                    (kind not in FALLBACK or any(FALLBACK[kind] in r for r in tess["reasons"])) and
                    not tess["skipped"] and
                    (differing <= args.max_differing or (mode == "sample" and worst <= 2)) and
                    msl["driver_loaded"] and tess["driver_loaded"]))
    (out / "results.json").write_text(json.dumps(results, indent=2) + "\n")
    print(json.dumps(results, indent=2))
    return 0 if all(r["passed"] for r in results.values()) else 1


if __name__ == "__main__":
    raise SystemExit(main())
