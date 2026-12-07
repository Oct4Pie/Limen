#!/usr/bin/env python3
"""Turn imported shader uploads into signed packages, staged for publication.

For one app (its KK codegen and per-route shader runtime identity) and its
runtime package:

1. Keep quarantined uploads whose route identity matches the app's
   (``X-Limen-Shader-Runtime`` tag). Untagged uploads, from apps before the
   tag, join only with ``--untagged-since`` and only if uploaded on or after it.
2. Group them by game, build, route and device. A master recording starts only
   from a trusted base: a package (``--seed``) or a curator capture
   (``--trusted``) with the same device. Uploads never start one.
3. Grow each master with entries agreed by ``--min-sources`` senders
   (tools/shader_curate.py). ``grow`` stops here and boots nothing.
4. ``run`` replays each grown master on a disposable clone of
   ``--source-state`` (one VM at a time), builds and signs the package, and
   stages it with the exact publish commands. Nothing is published.

Masters persist under ``--work`` so later runs only append.
"""
from __future__ import annotations

import argparse
import datetime
import hashlib
import json
from pathlib import Path
import re
import shlex
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
import shader_curate  # noqa: E402
import shader_packages as packages  # noqa: E402

def uploads(quarantine: Path, routes: dict, untagged_since: str | None = None, games=None):
    """Imported uploads usable for this app: [(folder, metadata)] and skip counts."""
    usable, skipped = [], {}
    for meta_path in sorted(quarantine.glob("*/quarantine.json")):
        meta = packages.strict_json(meta_path.read_bytes())
        reason = None
        tag = meta.get("shader_runtime")
        if games and meta.get("steam_app_id") not in games:
            reason = "other game"
        elif meta.get("route") not in routes:
            reason = "unsupported route"
        elif tag is None:
            uploaded = meta.get("uploaded")
            if untagged_since is None or not isinstance(uploaded, str) or uploaded < untagged_since:
                reason = "untagged"
        elif tag != routes[meta["route"]]:
            reason = "other shader runtime"
        if reason:
            skipped[reason] = skipped.get(reason, 0) + 1
        else:
            usable.append((meta_path.parent, meta))
    return usable, skipped


def groups(items):
    """{(appid, build, route, device): [(folder, source)]}."""
    result = {}
    for folder, meta in items:
        key = (meta["steam_app_id"], meta["build_id"], meta["route"], shader_curate.device(folder / "profile.json"))
        result.setdefault(key, []).append((folder, meta.get("source")))
    return result


def name(group) -> str:
    appid, build, route, device = group
    return f"{appid}-{build}-{route}-{device[:16]}"


def device_of(profile: bytes) -> str:
    value = packages.strict_json(profile)
    return hashlib.sha256(packages.canonical(
        {k: v for k, v in value.items() if k not in ("session", "process")})).hexdigest()


def bases(seeds, trusted):
    """Trusted starting points by (appid, device): seed packages and captures
    (``prepare`` output: <appid>/recording/)."""
    found = {}
    for package in seeds:
        manifest, offsets = packages.verify(package, hygiene=False)
        index = next(n for n, m in enumerate(manifest["files"]) if m["path"].endswith("/profile.json"))
        with package.open("rb") as source:
            source.seek(offsets[index])
            device = device_of(source.read(manifest["files"][index]["size"]))
        found.setdefault((manifest["key"]["steam_app_id"], device), {}).setdefault("seed", package)
    for capture in trusted:
        if not capture.parent.name.isdigit():
            raise ValueError(f"trusted capture is not under its Steam app ID: {capture}")
        device = device_of((capture / "profile.json").read_bytes())
        found.setdefault((int(capture.parent.name), device), {}).setdefault("trusted", []).append(capture)
    return found


def published(work: Path, group: str) -> int:
    path = work / "masters" / (group + ".published.json")
    return json.loads(path.read_text())["pipelines"] if path.exists() else 0


def grow(work: Path, quarantine: Path, routes: dict, seeds=(), trusted=(), min_sources=2,
         untagged_since=None, games=None) -> dict:
    """Grow masters from agreed uploads. File work only; no VM."""
    items, skipped = uploads(quarantine, routes, untagged_since, games)
    known = bases(list(seeds), list(trusted))
    report = dict(uploads=len(items), skipped=skipped, groups=[])
    for group, members in sorted(groups(items).items()):
        appid, build, route, device = group
        master = work / "masters" / name(group)
        base = known.get((appid, device), {})
        entry = dict(group=name(group), steam_app_id=appid, build_id=build, route=route,
                     uploads=len(members), senders=len({s or "unknown" for _, s in members}))
        report["groups"].append(entry)
        if not (master / "recording.foz").exists():
            if base.get("seed"):
                shader_curate.seed(master, base["seed"])
                entry["seeded_from"] = base["seed"].name
            elif not base.get("trusted"):
                entry["state"] = f"needs a trusted capture (shader_packages.py prepare {appid})"
                continue
        entry.update(shader_curate.curate(master, members, base.get("trusted", []), min_sources),
                     master=str(master))
        entry["state"] = "replay" if entry["pipelines_after"] > published(work, name(group)) else "unchanged"
        refused = work / "masters" / (name(group) + ".unsupported.json")
        if entry["state"] == "replay" and refused.exists():
            # The profile enables a feature this curator's GPU lacks (an M5
            # profile's depthBounds on an M3); another Mac must replay it.
            entry["state"] = "profile unsupported on this curator: " + json.loads(refused.read_text())["error"]
    return report


def previous_for(key, seeds):
    for package in seeds:
        if packages.verify(package, hygiene=False)[0]["key"] == key:
            return package
    return None


def run(args) -> dict:
    import shader_prepare
    if args.command == "run" and not packages.KEY.is_file():
        # Building signs each package; don't boot a replay that can't be packaged.
        raise ValueError(f"run needs the signing key at {packages.KEY}; grow needs none")
    app, runtime_package = args.app.resolve(), args.runtime_package.resolve()
    runtime, pins = shader_prepare.inputs(app, runtime_package, args.components.resolve())
    if args.codegen and pins["codegen_identity"] != args.codegen:
        raise ValueError("components.json names another codegen identity")
    report = grow(args.work, args.quarantine, pins["shader_runtime"], args.seed, args.trusted,
                  args.min_sources, args.untagged_since, set(args.games or []) or None)
    report.update(codegen_identity=pins["codegen_identity"], shader_runtime=pins["shader_runtime"],
                  runtime_package=runtime)
    if args.command == "grow":
        return report
    stamp = datetime.datetime.now().strftime("%Y%m%d-%H%M%S")
    staged = args.work / "staged" / stamp
    commands = []
    for entry in report["groups"]:
        if entry["state"] != "replay":
            continue
        master = Path(entry["master"])
        out = args.work / "replay" / f"{entry['group']}-{stamp}"
        try:
            key = shader_prepare.replay(entry["steam_app_id"], master, args.source_state, app, runtime_package,
                                        args.components, out,
                                        build=entry["build_id"] if args.upload_build else None)
        except (ValueError, OSError, subprocess.SubprocessError) as error:
            # A clone kept for review stops the batch, as in prepare.
            if "retained" in str(error):
                raise
            entry["state"] = f"replay failed: {error}"
            log = out / "replay.log"
            refused = re.search(r"LIMEN_FOSSILIZE_PROFILE_ERROR (unsupported-[a-z-]+)",
                                log.read_text(errors="replace") if log.exists() else "")
            if refused:
                (args.work / "masters" / (entry["group"] + ".unsupported.json")).write_text(
                    json.dumps(dict(error=refused[1])) + "\n")
            continue
        if key["build_id"] != entry["build_id"] and not args.allow_build_seed:
            entry["state"] = f"source has build {key['build_id']}, uploads are for {entry['build_id']}"
            continue
        keys = [key] + ([dict(key, runtime_sha256=runtime)] if args.legacy else [])
        entry["packages"] = []
        for n, k in enumerate(keys):
            output = staged / f"{entry['group']}{'-legacy' if n else ''}.limenshaders"
            packages.build(k, master, out / "air", output, previous=previous_for(k, args.seed))
            entry["packages"].append(dict(path=str(output), sha256=packages.digest(output), key=k))
            commands.append("python3 tools/shader_packages.py publish " + shlex.quote(str(output)))
        # Publishing records coverage, so the next run skips an unchanged master.
        marker = args.work / "masters" / (entry["group"] + ".published.json")
        commands.append("printf '%s\\n' " + shlex.quote(json.dumps(dict(pipelines=entry["pipelines_after"])))
                        + " > " + shlex.quote(str(marker)))
        entry["state"] = "staged"
    if commands:
        staged.mkdir(parents=True, exist_ok=True)
        (staged / "publish.sh").write_text("#!/bin/sh\n# Review, then run from the repository root.\nset -e\n"
                                           + "\n".join(commands) + "\n")
        (staged / "report.json").write_text(json.dumps(report, indent=2, default=str) + "\n")
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("command", choices=("grow", "run"))
    parser.add_argument("--app", type=Path, required=True, help="Limen app whose identity the packages target")
    parser.add_argument("--runtime-package", type=Path, required=True, help="that app's runtime package")
    parser.add_argument("--components", type=Path, required=True, help="codegen/converter/revision pins")
    parser.add_argument("--quarantine", type=Path, required=True, help="import-uploads output")
    parser.add_argument("--work", type=Path, required=True, help="persistent curator directory under build/results")
    parser.add_argument("--source-state", type=Path, help="signed-in app state with the games installed (run)")
    parser.add_argument("--seed", type=Path, nargs="*", default=[], help="packages that may start or extend masters")
    parser.add_argument("--trusted", type=Path, nargs="*", default=[], help="curator capture folders")
    parser.add_argument("--games", type=int, nargs="*")
    parser.add_argument("--min-sources", type=int, default=2)
    parser.add_argument("--untagged-since", help="also use untagged uploads from this date (YYYY-MM-DD)")
    parser.add_argument("--codegen", help="refuse unless the pins name this codegen identity")
    parser.add_argument("--legacy", action="store_true", help="also key on the runtime package, for older apps")
    parser.add_argument("--upload-build", action="store_true",
                        help="key on the uploads' build when the source doesn't have the game installed")
    parser.add_argument("--allow-build-seed", action="store_true",
                        help="package an older build's uploads for the source's installed build")
    args = parser.parse_args()
    try:
        args.work = args.work.resolve()
        if ROOT / "build/results" not in args.work.parents:
            raise ValueError("--work must be under build/results")
        if args.min_sources < 1:
            raise ValueError("min-sources must be at least 1")
        if args.untagged_since and not re.fullmatch(r"\d{4}-\d{2}-\d{2}", args.untagged_since):
            raise ValueError("--untagged-since takes YYYY-MM-DD")
        if args.command == "run" and not args.source_state:
            raise ValueError("run needs --source-state")
        print(json.dumps(run(args), indent=2, default=str))
    except (ValueError, OSError, KeyError) as error:
        parser.exit(1, f"Shader curator failed: {type(error).__name__}: {error}\n")


if __name__ == "__main__":
    main()
