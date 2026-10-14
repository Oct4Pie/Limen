#!/bin/sh
# Start inside the disposable guest. Never read /proc/*/cmdline or ps args.
set -eu
while :; do
    date -u +%FT%TZ
    ps -eo pid,comm,rss,stat --sort=-rss | head -n 35
    cat /proc/meminfo /proc/swaps /proc/pressure/memory
    printf 'ZRAM_MM_STAT '
    cat /sys/block/zram0/mm_stat
    sleep 2
done
