#!/bin/sh
# Guest half of scripts/run-shared-folder-smoke. Runs as PID 1 on a
# disposable disk, exercises the two virtio-fs shares, then powers off.
# Every result is a serial marker; the host checks the Mac-side files.
mount -t proc proc /proc
mount -t sysfs sysfs /sys
mount -t devtmpfs devtmpfs /dev 2>/dev/null
mount -t tmpfs tmpfs /tmp
# The root stays read-only; mount points live on a tmpfs.
mount -t tmpfs tmpfs /mnt

# The guest clock starts at the epoch here, so time against uptime.
now_ms() { awk '{ printf "%d\n", $1 * 1000 }' /proc/uptime; }

check() {
    if "$@"; then echo "ASTERION_SHARE_CHECK_OK:$*"; else echo "ASTERION_SHARE_CHECK_FAILED:$*"; fi
}

echo "ASTERION_SHARE_KERNEL:$(uname -r)"
grep -q virtiofs /proc/filesystems && echo ASTERION_SHARE_VIRTIOFS_REGISTERED
for tag_file in /sys/fs/virtiofs/*/tag; do
    tag=$(cat "$tag_file")
    echo "ASTERION_SHARE_TAG:$tag"
    mkdir -p "/mnt/mac/$tag"
    check mount -t virtiofs "$tag" "/mnt/mac/$tag"
done

rw=/mnt/mac/Shared/rw
ro=/mnt/mac/Shared/ro
echo "ASTERION_SHARE_LIST:$(ls /mnt/mac/Shared | tr '\n' ' ')"
echo "ASTERION_SHARE_INPUT_SHA256:$(sha256sum "$rw/input.bin" | cut -d' ' -f1)"
echo "ASTERION_SHARE_RO_TEXT:$(cat "$ro/readme.txt")"
ls -la "$rw" "$ro"

check mkdir "$rw/out"
check mkdir -p "$rw/out/a/b/c"
echo "written by the guest" > "$rw/out/created.txt"
check test "$(cat "$rw/out/created.txt")" = "written by the guest"
check mv "$rw/out/a" "$rw/out/renamed"
check test -d "$rw/out/renamed/b/c"
echo nested > "$rw/out/renamed/b/c/deep.txt"
check ln -s created.txt "$rw/out/link"
check test "$(cat "$rw/out/link")" = "written by the guest"
check ln "$rw/out/created.txt" "$rw/out/hardlink"
echo "to delete" > "$rw/out/deleted.txt"
check rm "$rw/out/deleted.txt"
check test ! -e "$rw/out/deleted.txt"
printf 'abcdef' > "$rw/out/truncate.txt"
check truncate -s 3 "$rw/out/truncate.txt"
check test "$(cat "$rw/out/truncate.txt")" = abc
check chmod 0600 "$rw/out/created.txt"
check touch -d '2001-02-03 04:05:06' "$rw/out/created.txt"
printf 'appended' >> "$rw/out/created.txt"

# Read-only share: every change must be refused.
if touch "$ro/new" 2>/dev/null; then echo ASTERION_SHARE_CHECK_FAILED:ro-create; else echo ASTERION_SHARE_CHECK_OK:ro-create-refused; fi
if rm "$ro/readme.txt" 2>/dev/null; then echo ASTERION_SHARE_CHECK_FAILED:ro-delete; else echo ASTERION_SHARE_CHECK_OK:ro-delete-refused; fi

df -k "$rw" | tail -1 | sed 's/^/ASTERION_SHARE_DF:/'
echo 3 > /proc/sys/vm/drop_caches
start=$(now_ms)
dd if="$rw/input.bin" of=/dev/null bs=1M 2>/dev/null
end=$(now_ms)
echo "ASTERION_SHARE_READ_MS:$((end - start))"
start=$(now_ms)
dd if=/dev/zero of="$rw/out/written.bin" bs=1M count=64 2>/dev/null
sync
end=$(now_ms)
echo "ASTERION_SHARE_WRITE_MS:$((end - start))"
start=$(now_ms)
find "$rw/tree" -type f | wc -l | sed 's/^/ASTERION_SHARE_TREE_FILES:/'
end=$(now_ms)
echo "ASTERION_SHARE_WALK_MS:$((end - start))"

# Live change: the host rewrites the share list (ro removed, late added).
echo ASTERION_SHARE_WAITING_FOR_LIVE_CHANGE
i=0
while test "$i" -lt 60; do
    if test -f /mnt/mac/Shared/late/hello.txt && ! test -e "$ro"; then
        echo "ASTERION_SHARE_LIVE_OK:$(cat /mnt/mac/Shared/late/hello.txt)"
        break
    fi
    sleep 0.5
    i=$((i + 1))
done
echo "ASTERION_SHARE_LIST_AFTER:$(ls /mnt/mac/Shared | tr '\n' ' ')"

umount /mnt/mac/Shared && echo ASTERION_SHARE_UNMOUNTED
echo ASTERION_SHARE_SMOKE_DONE
sync
poweroff -f
