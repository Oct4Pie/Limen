#!/usr/bin/env python3
"""Patch identity: the SHA-256 of what a patch changes, not of its description.

A patch's identity is the SHA-256 of its body: every byte from the first line
that starts with "diff ", "--- " or "Index: " to the end of the file. The
header before it (subject, description, links, trailers) can change without
changing any pin, lock or identity that records the patch.

The body is hashed verbatim. Line endings and trailing whitespace inside hunks
are code, so nothing is normalized. A patch with no such line, and any other
file, is hashed whole.

With file arguments this prints `<sha256>  <path>` lines, like `shasum -a 256`.
`--check FILE` (or `-` for stdin) verifies such lines, like `shasum -a 256 -c`.
"""
from __future__ import annotations

import hashlib
from pathlib import Path
import re
import sys

FORMAT = "patch-body-1"
SUFFIXES = (".patch", ".diff")
BODY = re.compile(rb"^(?:diff |--- |Index: )", re.MULTILINE)


def is_patch(path) -> bool:
    return str(path).endswith(SUFFIXES)


def body(data: bytes) -> bytes:
    match = BODY.search(data)
    return data[match.start():] if match else data


def digest(name, data: bytes) -> str:
    """Identity of `data` read from a file called `name`."""
    return hashlib.sha256(body(data) if is_patch(name) else data).hexdigest()


def sha256(path) -> str:
    path = Path(path)
    return digest(path.name, path.read_bytes())


def check(lines) -> int:
    status = 0
    for line in lines:
        expected, _, name = line.rstrip("\n").partition("  ")
        if not name:
            continue
        try:
            actual = sha256(name.lstrip("*"))
        except OSError as error:
            actual = f"unreadable ({error})"
        if actual != expected:
            print(f"{name}: FAILED", file=sys.stderr)
            status = 1
    return status


def main(argv: list[str]) -> int:
    if not argv or argv[0] in ("-h", "--help"):
        print(__doc__.strip())
        return 0 if argv else 2
    if argv[0] == "--check":
        if len(argv) != 2:
            return 2
        if argv[1] == "-":
            return check(sys.stdin)
        with open(argv[1], encoding="utf-8") as stream:
            return check(stream)
    status = 0
    for name in argv:
        try:
            print(f"{sha256(name)}  {name}")
        except OSError as error:
            print(f"patch_identity: {error}", file=sys.stderr)
            status = 1
    return status


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
