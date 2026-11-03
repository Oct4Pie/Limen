#!/usr/bin/env python3
"""Curator-only shader package format and publication, paired with limen-core.

Packages are uncompressed, bounded byte streams, not tar/zip files. Paths are
allowlisted; every member and the exact manifest/index bytes are authenticated.
The private signing key is read only by OpenSSL at the developer key path.
"""
import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import urllib.request

ROOT = Path(__file__).resolve().parents[1]
KEY = Path.home() / "Library/Application Support/LimenDeveloper/shader-signing.key"
PUBLIC = ROOT / "config/shader-signing.pub"
KEY_ID = "limen-shaders-1"
MAGIC = b"LMNSHDR1"
MAX_PACKAGE = 256 * 1024**2
MAX_MANIFEST = 1024**2
SERVICE = "https://limen-telemetry.jilrot.workers.dev"
BUCKET = "limen-telemetry-raw"
OPENSSL = "/opt/homebrew/bin/openssl"


def digest(path):
    h = hashlib.sha256()
    with Path(path).open("rb") as source:
        for chunk in iter(lambda: source.read(1024**2), b""):
            h.update(chunk)
    return h.hexdigest()


def canonical(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=True).encode()


def strict_json(data):
    def pairs(items):
        result = {}
        for k, v in items:
            if k in result:
                raise ValueError("duplicate JSON key")
            result[k] = v
        return result
    return json.loads(data, object_pairs_hook=pairs)


def fields(value, names):
    if not isinstance(value, dict) or set(value) != set(names.split()):
        raise ValueError("unexpected document fields")


def valid_key(key):
    fields(key, "steam_app_id build_id route codegen_identity converter_sha256 translator_revision venus_revision transport_revision device_profile_sha256")
    if type(key["steam_app_id"]) is not int or not 0 < key["steam_app_id"] <= 0xffffffff or key["steam_app_id"] == 480:
        raise ValueError("invalid title")
    if not re.fullmatch(r"[0-9]{1,24}", key["build_id"]) or key["route"] not in {"dxvk-kosmickrisp", "vkd3d-proton-kosmickrisp"}:
        raise ValueError("unsupported build/route")
    for name in ("codegen_identity", "converter_sha256", "translator_revision", "venus_revision", "transport_revision", "device_profile_sha256"):
        if not re.fullmatch(r"[a-f0-9]{40}" if name.endswith("revision") else r"[a-f0-9]{64}", key[name]):
            raise ValueError("invalid component identity")


def valid_path(name):
    return bool(re.fullmatch(r"recordings/[0-9a-f]{64}/(?:profile\.json|complete\.json|recording\.foz)|air/mesa_shader_cache/[0-9a-f]{2}/[0-9a-f]{62}", name))


def sign(payload, key=KEY):
    if key.stat().st_mode & 0o077 or key.is_symlink():
        raise ValueError("signing key must be a regular private 0600 file")
    with tempfile.TemporaryDirectory(prefix="limen-shader-sign-") as temp:
        source = Path(temp) / "payload"
        source.write_bytes(payload)
        signature = subprocess.check_output([OPENSSL, "pkeyutl", "-sign", "-rawin", "-inkey", str(key), "-in", str(source)])
    return canonical(dict(schema_version=1, key_id=KEY_ID, payload=base64.b64encode(payload).decode(), signature=base64.b64encode(signature).decode()))


def verify_document(data, public=PUBLIC):
    if len(data) > MAX_MANIFEST * 2:
        raise ValueError("document too large")
    signed = strict_json(data)
    fields(signed, "schema_version key_id payload signature")
    if signed["schema_version"] != 1 or signed["key_id"] != KEY_ID:
        raise ValueError("wrong signing identity")
    payload = base64.b64decode(signed["payload"], validate=True)
    signature = base64.b64decode(signed["signature"], validate=True)
    raw_key = base64.b64decode(public.read_text().strip(), validate=True)
    if len(payload) > MAX_MANIFEST or len(signature) != 64 or len(raw_key) != 32:
        raise ValueError("invalid signed document")
    with tempfile.TemporaryDirectory(prefix="limen-shader-verify-") as temp:
        t = Path(temp)
        (t / "public.der").write_bytes(bytes.fromhex("302a300506032b6570032100") + raw_key)
        (t / "payload").write_bytes(payload)
        (t / "signature").write_bytes(signature)
        result = subprocess.run([OPENSSL,"pkeyutl","-verify","-rawin","-pubin","-keyform","DER","-inkey",str(t/"public.der"),"-in",str(t/"payload"),"-sigfile",str(t/"signature")],capture_output=True)
        if result.returncode:
            raise ValueError("shader signature rejected")
    return strict_json(payload)


def scan(paths):
    # The production public-hygiene scanner examines binary and UTF-16 strings,
    # configured private tokens and secret patterns too. Fail, never waive.
    result = subprocess.run([sys.executable, str(ROOT/"tools/check_public_leaks.py"), *map(str,paths)], capture_output=True, text=True)
    if result.returncode:
        raise ValueError("public-hygiene scan rejected shader data")


def verify(package, expected=None, public=PUBLIC, hygiene=True):
    package = Path(package)
    if package.is_symlink() or not package.is_file() or not 12 < package.stat().st_size <= MAX_PACKAGE:
        raise ValueError("invalid package file")
    with package.open("rb") as source:
        header = source.read(12)
        if header[:8] != MAGIC:
            raise ValueError("unsupported package format")
        length, = struct.unpack("<I", header[8:])
        if length > MAX_MANIFEST * 2:
            raise ValueError("manifest too large")
        manifest = verify_document(source.read(length), public)
        fields(manifest, "schema_version document_type key pipeline_count files")
        if manifest["schema_version"] != 1 or manifest["document_type"] != "shader-package":
            raise ValueError("wrong package manifest")
        valid_key(manifest["key"])
        if expected is not None and manifest["key"] != expected:
            raise ValueError("package key mismatch")
        if not 0 < len(manifest["files"]) <= 65536:
            raise ValueError("member count")
        seen, offsets = set(), []
        for member in manifest["files"]:
            fields(member, "path size sha256")
            name, size = member["path"], member["size"]
            if not valid_path(name) or name in seen or type(size) is not int or not 0 < size <= MAX_PACKAGE or not re.fullmatch(r"[a-f0-9]{64}",member["sha256"]):
                raise ValueError("unsafe package member")
            seen.add(name); offsets.append(source.tell())
            h = hashlib.sha256(); remaining = size
            while remaining:
                chunk = source.read(min(65536, remaining))
                if not chunk:
                    raise ValueError("truncated package")
                h.update(chunk); remaining -= len(chunk)
            if h.hexdigest() != member["sha256"]:
                raise ValueError("member hash mismatch")
        if source.read(1):
            raise ValueError("trailing package bytes")
    if hygiene:
        # Scan decoded members, not a base64 envelope or an unknown extension.
        with tempfile.TemporaryDirectory(prefix="limen-shader-scan-") as temp, package.open("rb") as source:
            for n, (member, offset) in enumerate(zip(manifest["files"], offsets)):
                source.seek(offset)
                target=Path(temp)/str(n)
                with target.open("wb") as out:
                    remaining=member["size"]
                    while remaining:
                        chunk=source.read(min(65536,remaining));out.write(chunk);remaining-=len(chunk)
            scan([Path(temp)])
    return manifest, offsets


def build(key, recordings, air, output, pipeline_count):
    valid_key(key)
    files = []
    profile = key["device_profile_sha256"]
    for name in ("profile.json", "complete.json", "recording.foz"):
        source = recordings/name
        if source.is_symlink() or not source.is_file():
            raise ValueError("closed recording set required")
        files.append((f"recordings/{profile}/{name}",source))
    if digest(recordings/"profile.json") != profile:
        raise ValueError("device profile hash mismatch")
    for source in sorted(air.glob("mesa_shader_cache/*/*")):
        if source.is_file() and not source.is_symlink():
            name="air/"+source.relative_to(air).as_posix()
            if valid_path(name):files.append((name,source))
    if len(files) == 3:
        raise ValueError("package needs prepared AIR, not only recordings")
    scan([p for _,p in files])
    members=[dict(path=n,size=p.stat().st_size,sha256=digest(p)) for n,p in files]
    manifest=dict(schema_version=1,document_type="shader-package",key=key,pipeline_count=pipeline_count,files=members)
    signed=sign(canonical(manifest))
    if len(signed)>MAX_MANIFEST*2 or 12+len(signed)+sum(m["size"] for m in members)>MAX_PACKAGE:
        raise ValueError("package exceeds bounds")
    output.parent.mkdir(parents=True,exist_ok=True)
    if output.exists():raise ValueError("output exists")
    with output.open("xb") as out:
        out.write(MAGIC+struct.pack("<I",len(signed))+signed)
        for _,path in files:
            with path.open("rb") as src:shutil.copyfileobj(src,out,65536)
    verify(output,key)
    return manifest


def get(path):
    with urllib.request.urlopen(SERVICE+path,timeout=30) as r:
        data=r.read(MAX_MANIFEST*2+1)
    if len(data)>MAX_MANIFEST*2:raise ValueError("service document too large")
    return data


def wrangler(*args):
    subprocess.run([str(ROOT/"services/telemetry/node_modules/.bin/wrangler"),*args],cwd=ROOT/"services/telemetry",check=True)


def publish(package):
    manifest,_=verify(package)
    entry=dict(key=manifest["key"],size=package.stat().st_size,sha256=digest(package),pipeline_count=manifest["pipeline_count"])
    try:index=verify_document(get("/v1/shaders/index"))
    except urllib.error.HTTPError as error:
        if error.code != 404:raise
        index=dict(schema_version=1,document_type="shader-index",packages=[])
    fields(index,"schema_version document_type packages")
    index["packages"]=[p for p in index["packages"] if p["key"]!=entry["key"]]+[entry]
    if len(index["packages"])>2000:raise ValueError("index full")
    # Publish immutable content first, then the signed index. Never serve uploads.
    wrangler("r2","object","put",f"{BUCKET}/shader-packages/packages/{entry['sha256']}","--file",str(package.resolve()),"--remote")
    with tempfile.TemporaryDirectory(prefix="limen-shader-index-") as temp:
        path=Path(temp)/"index.json";path.write_bytes(sign(canonical(index)))
        wrangler("r2","object","put",f"{BUCKET}/shader-packages/index.json","--file",str(path),"--content-type","application/json","--remote")
    print(json.dumps(entry))


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    commands=parser.add_subparsers(dest="command",required=True)
    b=commands.add_parser("build");b.add_argument("appid",type=int);b.add_argument("--key",type=Path,required=True);b.add_argument("--recordings",type=Path,required=True);b.add_argument("--air",type=Path,required=True);b.add_argument("--output",type=Path,required=True);b.add_argument("--pipelines",type=int,required=True)
    for command in ("verify","publish"):
        p=commands.add_parser(command);p.add_argument("package",type=Path)
    commands.add_parser("requests");commands.add_parser("status")
    args=parser.parse_args()
    if args.command=="build":
        key=strict_json(args.key.read_bytes())
        if key["steam_app_id"]!=args.appid:raise ValueError("title differs from key")
        build(key,args.recordings,args.air,args.output,args.pipelines)
        print(json.dumps(dict(package=str(args.output),bytes=args.output.stat().st_size,sha256=digest(args.output))))
    elif args.command=="verify":print(json.dumps(verify(args.package)[0]))
    elif args.command=="publish":publish(args.package)
    else:
        path="/v1/requests" if args.command=="requests" else "/v1/shaders/index"
        print(get(path).decode())


if __name__=="__main__":
    try:main()
    except (ValueError,OSError,subprocess.CalledProcessError) as error:
        print(f"Shader operation failed: {type(error).__name__}: {error}",file=sys.stderr);raise SystemExit(1)
