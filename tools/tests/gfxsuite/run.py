#!/usr/bin/env python3
"""Run the graphics cost suite on KosmicKrisp and MoltenVK and print one table.

  run.py --binary .../gfxsuite --spv .../spv --kk DRIVER_DIR --mvk libMoltenVK.dylib --out DIR

Each case runs --rounds times per driver, alternating drivers; the table shows
the median. The loaded driver is checked from the dyld trace and from the
Vulkan driver name, not from configuration.
"""
import argparse
import json
import os
import statistics
import subprocess
from pathlib import Path


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--binary", type=Path, required=True)
    p.add_argument("--spv", type=Path, required=True)
    p.add_argument("--kk", type=Path, required=True)
    p.add_argument("--mvk", type=Path, required=True)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--rounds", type=int, default=3)
    p.add_argument("--frames", type=int, default=200)
    p.add_argument("--cases", default="")
    p.add_argument("--kk-env", action="append", default=[], help="NAME=VALUE for the KosmicKrisp arm")
    a = p.parse_args()
    kk, mvk, out = a.kk.resolve(), a.mvk.resolve(), a.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    icd = out / "mvk_icd.json"
    icd.write_text(json.dumps({"file_format_version": "1.0.0", "ICD": {
        "library_path": str(mvk), "api_version": "1.2.0", "is_portability_driver": True}}))
    base = {k: v for k, v in os.environ.items() if not k.startswith(("DYLD_", "VK_", "MESA_", "LIMEN_", "MVK_"))}
    loader = f"{kk}/loader/lib"
    arms = {
        "kk": dict(base, DYLD_LIBRARY_PATH=f"{kk}/lib:{loader}", DYLD_PRINT_LIBRARIES="1",
                   VK_DRIVER_FILES=str(next((kk / "icd.d").glob("*.json"))),
                   LIMEN_KK_MSC_DYLIB=str(kk / "lib/libmetalirconverter.dylib"), LIMEN_KK_SHADER_COMPILER="msc",
                   MESA_SHADER_CACHE_DIR=str(out / "cache/mesa"), LIMEN_KK_METAL_CACHE_DIR=str(out / "cache/metal"),
                   **dict(x.split("=", 1) for x in a.kk_env)),
        "mvk": dict(base, DYLD_LIBRARY_PATH=loader, DYLD_PRINT_LIBRARIES="1", VK_DRIVER_FILES=str(icd)),
    }
    want = {"kk": (str(kk / "lib/libvulkan_kosmickrisp.dylib"), "KosmicKrisp"), "mvk": (str(mvk), "MoltenVK")}
    listing = subprocess.run([a.binary, a.spv, "list"], capture_output=True, text=True, check=True).stdout
    cases = [line.split("\t") for line in listing.splitlines()]
    if a.cases:
        cases = [c for c in cases if c[0] in a.cases.split(",") or c[1] in a.cases.split(",")]
    rows = []
    for name, group, what in cases:
        got = {"kk": [], "mvk": []}
        for r in range(a.rounds):
            for arm in (("kk", "mvk") if r % 2 == 0 else ("mvk", "kk")):
                proc = subprocess.run([a.binary, a.spv, name, str(a.frames)], env=arms[arm],
                                      capture_output=True, text=True, timeout=300)
                if proc.returncode:
                    got[arm].append({"error": proc.stderr.strip().splitlines()[-1][:200] if proc.stderr.strip() else str(proc.returncode)})
                    continue
                t = json.loads(proc.stdout.strip().splitlines()[-1])
                loaded = [l for l in proc.stderr.splitlines() if l.startswith("dyld[") and l.endswith(want[arm][0])]
                assert loaded and want[arm][1].lower() in t.get("driver", want[arm][1]).lower().replace(" ", ""), (arm, t, loaded)
                got[arm].append(t)
        row = {"case": name, "group": group, "what": what}
        for arm, runs in got.items():
            good = [t for t in runs if "frame_ms" in t]
            row[arm] = ({k: statistics.median(t[k] for t in good) for k in ("record_ms", "submit_ms", "wait_ms", "frame_ms", "cpu_ms")}
                        if good else {"error": (runs[0].get("error") or runs[0].get("skipped")) if runs else "no run"})
            row[arm + "_runs"] = runs
        rows.append(row)
        k, m = row["kk"], row["mvk"]
        if "frame_ms" in k and "frame_ms" in m:
            print(f"{name:24s} frame {k['frame_ms']:7.3f} {m['frame_ms']:7.3f} x{k['frame_ms'] / m['frame_ms']:5.2f}   "
                  f"cpu {k['cpu_ms']:7.3f} {m['cpu_ms']:7.3f} x{k['cpu_ms'] / max(m['cpu_ms'], 1e-3):5.2f}   "
                  f"record {k['record_ms']:6.3f} {m['record_ms']:6.3f}", flush=True)
        else:
            print(f"{name:24s} kk={k.get('error', 'ok')} mvk={m.get('error', 'ok')}", flush=True)
        (out / "results.json").write_text(json.dumps(rows, indent=1) + "\n")


if __name__ == "__main__":
    main()
