#!/usr/bin/env python3
"""Declared KK code generation identity, independent of Mach-O link UUIDs.

Codegen patches are hashed whole, including context and hunk destinations.
Only 0149's two reviewed diagnostic-context lines are normalized, to follow
0147's logging changes without changing pipeline identity. Both raw and
normalized SHA values are recorded. Unknown inputs always affect codegen.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[1]
FORMAT = 2


def sha(data):
    return hashlib.sha256(data).hexdigest()


# Only this exact block is removed; any edit to it changes the identity.
METAL_ASYNC_SERIALIZER_GUARD = b'''         /* macOS 27.0.1: an async task on a compiler with a pipeline data set
          * serializer crashes Metal's request encoder (MTLHashKey::getHashTools
          * in MTLCompilerFunctionRequest::serializedRequest). The synchronous
          * calls are unaffected. This wrapper waits for every task, so the
          * synchronous call loses no concurrency. */
         BOOL serialized = [(id)compiler respondsToSelector:@selector(pipelineDataSetSerializer)] &&
            compiler.pipelineDataSetSerializer != nil;
         if (tasks->asynchronous && serialized) {
            tasks->asynchronous = NO;
            fprintf(stderr, "LIMEN_METAL_TASKS:async-refused=1 reason=pipeline-data-set-serializer\\n");
         }
'''


# The hooks write files and swap a source library for the byte-identical library
# Metal serializes for it; pipelines compile from the same AIR. Each exact hook
# (with its expected count) is removed only when every hook matches; any other edit
# to them changes the identity.
METAL_CAPTURE_HOOKS = (
    (b'#include "limen_metal4_capture.h"\n\n', 1),
    (b'   limen_metal4_capture_open(self);\n', 1),
    (b'      if (serialized && bytes) limen_metal4_capture_script(self);\n', 1),
    (b'   library = limen_metal4_capture_source(cache, library);\n', 1),
    (b'   limen_metal4_capture_pipeline(cache, desc);\n', 2),
    (b'   limen_metal4_capture_binary(cache, desc);\n', 1),
)


def codegen_bytes(name, data):
    if name == 'tools/limen_metal4_cache.h' and data.count(METAL_ASYNC_SERIALIZER_GUARD) == 1:
        data = data.replace(METAL_ASYNC_SERIALIZER_GUARD, b'')
    if name == 'tools/limen_metal4_cache.h' and all(data.count(h) == n for h, n in METAL_CAPTURE_HOOKS):
        for hook, _ in METAL_CAPTURE_HOOKS:
            data = data.replace(hook, b'')
    if name == 'patches/kosmickrisp/0149-msc-pipeline-futures.patch':
        # These are CONTEXT in kk_shader_compile_event(), not added/deleted
        # pipeline code. No general context, metadata or hunk-number waiver.
        data = re.sub(rb'^       strstr\(reason, "unsupported"\)(?: \|\| strstr\(reason, "stages only"\))? \? "unsupported" : "other";$', b'       <diagnostic fallback reason classification>', data, flags=re.M)
        data = re.sub(rb'^    char line\[[0-9]+\];$', b'    char line[<diagnostic event buffer>];', data, flags=re.M)
    return data


def identity(revision, converter, inputs, classifications):
    records = []
    for name, data in sorted(inputs.items()):
        classification = classifications.get(name, "codegen")
        if classification not in {"codegen", "diagnostic"}:
            raise ValueError(f"invalid codegen classification: {name}")
        records.append(dict(path=name, classification=classification, sha256=sha(data),
                            codegen_sha256=sha(codegen_bytes(name, data))))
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
