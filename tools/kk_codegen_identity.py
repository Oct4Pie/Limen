#!/usr/bin/env python3
"""Declared KK code generation identity, independent of Mach-O link UUIDs.

Patch deltas exclude unchanged context and mail metadata: editing context to
follow a logging patch (0149 after 0147) cannot change generated code. Both
the original file SHA and delta SHA are recorded. Unclassified inputs always
affect codegen. Classification lives beside the builder's pins.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[1]
FORMAT = 1


def sha(data):
    return hashlib.sha256(data).hexdigest()


def patch_delta(data):
    lines = data.decode().splitlines()
    return "\n".join(line for line in lines if line.startswith(("+", "-"))).encode()


def identity(revision, converter, inputs, classifications):
    records = []
    for name, data in sorted(inputs.items()):
        classification = classifications.get(name, "codegen")
        if classification not in {"codegen", "diagnostic"}:
            raise ValueError(f"invalid codegen classification: {name}")
        records.append(dict(path=name, classification=classification, sha256=sha(data),
                            codegen_sha256=sha(patch_delta(data) if name.endswith(".patch") else data)))
    declared = dict(key_format=FORMAT, mesa_revision=revision, converter_sha256=converter,
                    inputs=[(r["path"], r["codegen_sha256"]) for r in records if r["classification"] == "codegen"])
    digest = sha(json.dumps(declared, sort_keys=True, separators=(",", ":")).encode())
    return dict(codegen_identity=digest, **declared, records=records)


def builder_identity(root=ROOT):
    builder = (root / "scripts/build-kosmickrisp-host").read_text()
    paths = set(re.findall(r'\$project_dir/(patches/kosmickrisp/[^"\s]+\.patch|tools/[^"\s]+\.(?:h|c|m))', builder))
    classes = dict(re.findall(r'^# codegen-class: (\S+) (codegen|diagnostic)$', builder, re.M))
    revision = re.search(r'^mesa_revision=(\w+)$', builder, re.M)[1]
    pin = json.loads((root / "config/metal-shader-converter.json").read_text())
    converter = pin["files"]["lib/libmetalirconverter.dylib"]["sha256"]
    return identity(revision, converter, {p: (root/p).read_bytes() for p in paths}, classes)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    value = builder_identity()
    if args.output:
        args.output.write_text(json.dumps(value, sort_keys=True, indent=2) + "\n")
    print(value["codegen_identity"])
