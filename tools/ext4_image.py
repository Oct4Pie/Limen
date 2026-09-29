"""Fail-closed safety operations for mutable ext4 disk images."""

from __future__ import annotations

import os
from pathlib import Path
import shutil
import subprocess
import sys
import time

from disk_lease import DiskLease, absolute_disk_path
from ext4_tools import DEFAULT_E2FSCK, Ext4ToolsError, e2fsck_path


class Ext4ImageError(RuntimeError):
    """An ext4 image could not be proved safe for the requested operation."""


def _resolve_e2fsck(e2fsck: Path | None) -> Path:
    if e2fsck is not None:
        return Path(e2fsck)
    try:
        return e2fsck_path()
    except Ext4ToolsError as error:
        raise Ext4ImageError(str(error)) from error


def read_only_check(
    image: Path,
    *,
    e2fsck: Path | None = None,
    timeout: float | None = 30,
) -> subprocess.CompletedProcess[str]:
    checker = _resolve_e2fsck(e2fsck)
    return subprocess.run(
        [str(checker), "-fn", str(image)],
        capture_output=True,
        text=True,
        check=False,
        timeout=timeout,
    )


def write_check_log(check: subprocess.CompletedProcess[str], log: Path) -> None:
    log.parent.mkdir(parents=True, exist_ok=True)
    log.write_text((check.stdout or "") + (check.stderr or ""))


def require_verified_clean(
    image: Path,
    log: Path,
    *,
    description: str = "disk",
    e2fsck: Path | None = None,
    timeout: float | None = 30,
) -> None:
    check = read_only_check(image, e2fsck=e2fsck, timeout=timeout)
    write_check_log(check, log)
    if check.returncode != 0:
        raise Ext4ImageError(
            f"Refusing to modify or boot an unverified {description}; "
            f"read-only filesystem check reported issues. See {log}"
        )


def preserve_recovery_copy(
    image: Path,
    recovery_dir: Path,
    label: str,
    *,
    lease: DiskLease,
) -> Path:
    lease.assert_owns(image)
    recovery_dir.mkdir(parents=True, exist_ok=True)
    stamp = time.strftime("%Y%m%d-%H%M%S")
    backup = recovery_dir / f"{label}-{stamp}-{os.getpid()}.ext4"
    subprocess.run(["cp", "-c", str(image), str(backup)], check=True)
    return backup


def repair_preserved_image(
    image: Path,
    recovery_copy: Path,
    *,
    lease: DiskLease,
    e2fsck: Path | None = None,
    timeout: float | None = 30,
) -> subprocess.CompletedProcess[str]:
    """Run write-capable fsck only after proving a recovery copy exists."""

    lease.assert_owns(image)
    if not recovery_copy.is_file():
        raise Ext4ImageError(
            f"refusing write-capable filesystem repair without preserved copy: {recovery_copy}"
        )
    checker = _resolve_e2fsck(e2fsck)
    return subprocess.run(
        [str(checker), "-fy", str(image)],
        capture_output=True,
        text=True,
        check=False,
        timeout=timeout,
    )


def repair_status_allows_verification(status: int) -> bool:
    """Whether e2fsck reports no uncorrected/operational failure bits."""

    return status in (0, 1, 2)


def repair_after_known_offline_mutation(
    image: Path,
    recovery_dir: Path,
    label: str,
    *,
    lease: DiskLease,
    e2fsck: Path | None = None,
    timeout: float | None = 30,
) -> Path | None:
    """Repair only damage caused by a launcher-controlled offline mutation.

    A recovery copy is always preserved before the first write-capable fsck.
    This function is intentionally not suitable for an uncertain VM exit.
    """

    lease.assert_owns(image)
    check = read_only_check(image, e2fsck=e2fsck, timeout=timeout)
    if check.returncode == 0:
        return None
    backup = preserve_recovery_copy(image, recovery_dir, label, lease=lease)
    print(
        "Filesystem needs repair after Limen's known offline mutation; "
        f"preserved pre-repair clone: {backup}",
        file=sys.stderr,
        flush=True,
    )
    repaired = repair_preserved_image(
        image,
        backup,
        lease=lease,
        e2fsck=e2fsck,
        timeout=timeout,
    )
    if not repair_status_allows_verification(repaired.returncode):
        raise Ext4ImageError(
            f"write-capable filesystem repair failed with status {repaired.returncode}; "
            f"preserved copy: {backup}"
        )
    post_log = recovery_dir / f"{label}-post-repair-fsck.log"
    require_verified_clean(
        image,
        post_log,
        description="disk after controlled offline repair",
        e2fsck=e2fsck,
        timeout=timeout,
    )
    return backup


def discard_fresh_state(lease: DiskLease, state_dir: Path) -> None:
    """Discard a state directory only while its disk lease is held."""

    root = absolute_disk_path(state_dir)
    if lease.disk.parent != root:
        raise Ext4ImageError(
            f"fresh-state root {root} does not contain leased disk {lease.disk}"
        )
    if root.exists():
        shutil.rmtree(root)


def finish_vm_session(
    lease: DiskLease,
    image: Path,
    vm_status: int,
    log: Path,
    *,
    e2fsck: Path | None = None,
    timeout: float | None = 30,
) -> int:
    """Verify a stopped VM disk and clear quarantine only after a clean exit."""

    lease.assert_owns(image)
    check = read_only_check(image, e2fsck=e2fsck, timeout=timeout)
    write_check_log(check, log)
    if vm_status == 0 and check.returncode == 0:
        lease.mark_clean()
        return 0
    if check.returncode != 0:
        print(
            f"Filesystem check reported issues; disk remains quarantined. See {log}. "
            f"Run `scripts/recover-disk inspect {lease.disk}`.",
            file=sys.stderr,
        )
    elif vm_status != 0:
        print(
            "VM did not complete cleanly; disk remains quarantined for explicit recovery. "
            f"Run `scripts/recover-disk inspect {lease.disk}`.",
            file=sys.stderr,
        )
    return vm_status or check.returncode
