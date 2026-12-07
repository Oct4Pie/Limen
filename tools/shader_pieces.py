"""Piece-addressed shader packages: append-only chunks for incremental downloads.

A whole package (``shader_packages.build``) stays the curator's unit of work.
Publication also splits it into content-addressed pieces so players fetch only
what they lack:

* the three recording files, where ``recording.foz`` grows by appending because
  rebuilds merge the previous recording first;
* chunks of AIR files. An update adds one chunk holding only new entries; once
  a key has more than ``COMPACT_AFTER`` chunks they are rewritten together.

The signed manifest lists every piece by hash; the signed second index lists
manifests by key and GPU family. The first index and whole packages remain for
older apps.
"""
from pathlib import Path
import hashlib
import json
import math
import re
import struct
import subprocess
import tempfile
import urllib.error

CHUNK_MAGIC = b"LMNSCHK1"
CHUNK_BYTES = 64 * 1024**2
COMPACT_AFTER = 32
MAX_OBJECT = 1024**3
RECORDING_NAMES = ("profile.json", "complete.json", "recording.foz")
FAMILIES = {1: "apple7", 2: "apple8", 3: "apple9", 4: "apple9", 5: "apple10"}


def gpu_family(brand=None):
    """The curator Mac's GPU family, from the CPU brand (e.g. "Apple M3 Pro")."""
    if brand is None:
        brand = subprocess.run(["/usr/sbin/sysctl", "-n", "machdep.cpu.brand_string"], capture_output=True, text=True, check=True).stdout
    match = re.match(r"Apple M([0-9]+)\b", brand.strip())
    if not match or int(match[1]) not in FAMILIES:
        raise ValueError("unknown GPU family; pass --gpu-family")
    return FAMILIES[int(match[1])]


def chunk_bytes(files):
    """files: [(path, bytes)] sorted by path. Header lists each file, then data."""
    header = json.dumps(dict(files=[dict(path=p, size=len(d), sha256=hashlib.sha256(d).hexdigest()) for p, d in files]), sort_keys=True, separators=(",", ":")).encode()
    return CHUNK_MAGIC + struct.pack("<I", len(header)) + header + b"".join(d for _, d in files)


def chunk_header(data):
    if data[:8] != CHUNK_MAGIC:
        raise ValueError("unknown chunk format")
    length, = struct.unpack_from("<I", data, 8)
    header = json.loads(data[12:12 + length])
    files = header["files"]
    if 12 + length + sum(f["size"] for f in files) != len(data):
        raise ValueError("chunk length mismatch")
    return files


def split(files, limit=CHUNK_BYTES):
    """Group sorted files into chunks of at most ``limit`` data bytes."""
    groups, current, size = [], [], 0
    for path, data in files:
        if current and size + len(data) > limit:
            groups.append(current)
            current, size = [], 0
        current.append((path, data))
        size += len(data)
    if current:
        groups.append(current)
    return groups


def plan(members, previous_chunks, previous_files):
    """Decide the chunk list for a rebuild.

    members: {path: bytes} of AIR files in the new package.
    previous_chunks: [chunk dict] already published for this key and family.
    previous_files: {path: sha256} the previous chunks contain.
    Returns (chunk dicts to keep, [new chunk bytes]).
    """
    fresh = sorted((p, d) for p, d in members.items() if previous_files.get(p) != hashlib.sha256(d).hexdigest())
    added = split(fresh)
    if len(previous_chunks) + len(added) > COMPACT_AFTER:
        return [], [chunk_bytes(group) for group in split(sorted(members.items()))]
    return list(previous_chunks), [chunk_bytes(group) for group in added]


def members_of(package, verify):
    """Read every member of a verified whole package into memory by path."""
    manifest, offsets = verify(package)
    out = {}
    with Path(package).open("rb") as source:
        for member, offset in zip(manifest["files"], offsets):
            source.seek(offset)
            out[member["path"]] = source.read(member["size"])
    return manifest, out


def fetch_object(service, sha, target, size_limit=MAX_OBJECT):
    """Download one immutable piece to ``target`` and check its hash."""
    command = ["/usr/bin/curl", "--disable", "--silent", "--proto", "=http" if service.startswith("http://") else "=https", "--max-redirs", "0", "--connect-timeout", "5", "--max-time", "1800", "--max-filesize", str(size_limit), "--output", str(target), "--write-out", "%{http_code}", f"{service}/v1/shaders/objects/{sha}"]
    status = int(subprocess.run(command, capture_output=True, check=True).stdout)
    if status != 200:
        raise urllib.error.HTTPError(service, status, "piece download rejected", None, None)
    h = hashlib.sha256()
    with target.open("rb") as source:
        for block in iter(lambda: source.read(1 << 20), b""):
            h.update(block)
    if h.hexdigest() != sha:
        raise ValueError("piece hash mismatch")


def object_exists(service, sha):
    command = ["/usr/bin/curl", "--disable", "--silent", "--proto", "=http" if service.startswith("http://") else "=https", "--max-redirs", "0", "--connect-timeout", "5", "--max-time", "30", "--range", "0-0", "--output", "/dev/null", "--write-out", "%{http_code}", f"{service}/v1/shaders/objects/{sha}"]
    return int(subprocess.run(command, capture_output=True, check=True).stdout) in (200, 206)


def publish(package, *, family, force, packages, put):
    """Publish ``package`` as pieces. ``packages`` is the shader_packages module;
    ``put(name, path, content_type)`` uploads one R2 object."""
    manifest, members = members_of(package, packages.verify)
    key = manifest["key"]
    profile = key["device_profile_sha256"]
    try:
        index = packages.verify_document(packages.get("/v1/shaders/index2"))
    except urllib.error.HTTPError as error:
        if error.code != 404:
            raise
        index = dict(schema_version=1, document_type="shader-index-v2", packages=[])
    packages.fields(index, "schema_version document_type packages")
    old = next((p for p in index["packages"] if p["key"] == key and p["gpu_family"] == family), None)
    previous_chunks, previous_files = [], {}
    with tempfile.TemporaryDirectory(prefix="limen-shader-pieces-") as temporary:
        temporary = Path(temporary)
        if old:
            if old["pipeline_count"] > manifest["pipeline_count"] and not force:
                raise ValueError("the published package covers more pipelines; rebuild with --previous")
            signed = temporary / "previous-manifest"
            fetch_object(packages.SERVICE, old["manifest"], signed, packages.MAX_MANIFEST * 2)
            previous = packages.verify_document(signed.read_bytes())
            if previous["key"] != key or previous["document_type"] != "shader-package-v2":
                raise ValueError("published manifest has another key")
            for chunk in previous["chunks"]:
                path = temporary / chunk["sha256"]
                fetch_object(packages.SERVICE, chunk["sha256"], path, chunk["size"])
                for f in chunk_header(path.read_bytes()):
                    previous_files[f["path"]] = f["sha256"]
                previous_chunks.append(chunk)
        air = {p: d for p, d in members.items() if p.startswith("air/")}
        kept, added = plan(air, previous_chunks, previous_files)
        uploads = []
        recording = []
        for name in RECORDING_NAMES:
            data = members[f"recordings/{profile}/{name}"]
            sha = hashlib.sha256(data).hexdigest()
            path = temporary / sha
            path.write_bytes(data)
            uploads.append((sha, path, "application/octet-stream"))
            recording.append(dict(path=f"recordings/{profile}/{name}", size=len(data), sha256=sha))
        chunks = list(kept)
        for data in added:
            sha = hashlib.sha256(data).hexdigest()
            path = temporary / sha
            path.write_bytes(data)
            uploads.append((sha, path, "application/octet-stream"))
            chunks.append(dict(sha256=sha, size=len(data), files=len(chunk_header(data))))
        document = dict(schema_version=1, document_type="shader-package-v2", key=key, pipeline_count=manifest["pipeline_count"], recording=recording, chunks=chunks)
        signed = packages.sign(packages.canonical(document))
        manifest_sha = hashlib.sha256(signed).hexdigest()
        path = temporary / "manifest"
        path.write_bytes(signed)
        uploads.append((manifest_sha, path, "application/json"))
        # Immutable pieces first, then the signed index that points at them.
        sent = 0
        for sha, path, content_type in uploads:
            if not object_exists(packages.SERVICE, sha):
                put(f"shader-packages/objects/{sha}", path, content_type)
                sent += path.stat().st_size
        total = sum(r["size"] for r in recording) + sum(c["size"] for c in chunks)
        entry = dict(key=key, manifest=manifest_sha, size=total, pipeline_count=manifest["pipeline_count"], gpu_family=family)
        index["packages"] = [p for p in index["packages"] if not (p["key"] == key and p["gpu_family"] == family)] + [entry]
        if len(index["packages"]) > 2000:
            raise ValueError("index full")
        path = temporary / "index2.json"
        path.write_bytes(packages.sign(packages.canonical(index)))
        put("shader-packages/index2.json", path, "application/json")
    return dict(entry, chunks=len(chunks), new_chunks=len(added), uploaded_bytes=sent, compacted=bool(previous_chunks) and not kept)
