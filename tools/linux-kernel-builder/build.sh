#!/bin/sh
set -eu

version=${1:?Linux version is required}
archive="/workspace/build/upstream/linux-$version.tar.xz"
source_dir="/build/linux-$version"
build_dir="/build/linux-$version-build-16k"
output_dir="/workspace/build/boot/linux-$version-16k"

test -f "$archive"
if test ! -f "$source_dir/Makefile"; then
    tar -xJf "$archive" -C /build
fi
mkdir -p "$build_dir"

export ARCH=arm64
export KBUILD_BUILD_USER=asterion
export KBUILD_BUILD_HOST=linux-arm64-builder
export KBUILD_BUILD_TIMESTAMP='Thu Jan  1 00:00:00 UTC 1970'
export KCONFIG_NOTIMESTAMP=1
export SOURCE_DATE_EPOCH=0

make -C "$source_dir" O="$build_dir" mrproper
make -C "$source_dir" O="$build_dir" defconfig

config="$source_dir/scripts/config --file $build_dir/.config"
$config --disable ARM64_4K_PAGES
$config --enable ARM64_16K_PAGES
$config --disable ARM64_64K_PAGES
$config --enable BLK_DEV_INITRD
$config --enable RD_GZIP
$config --enable DEVTMPFS
$config --enable DEVTMPFS_MOUNT
$config --enable VIRTIO
$config --enable VIRTIO_MMIO
$config --enable VIRTIO_BLK
$config --enable EXT4_FS
$config --enable DRM
$config --enable DRM_VIRTIO_GPU
$config --enable DRM_FBDEV_EMULATION
$config --enable SERIAL_AMBA_PL011
$config --enable SERIAL_AMBA_PL011_CONSOLE
$config --disable DEBUG_INFO_BTF

make -C "$source_dir" O="$build_dir" olddefconfig
make -C "$source_dir" O="$build_dir" -j"$(nproc)" Image

mkdir -p "$output_dir"
cp "$build_dir/arch/arm64/boot/Image" "$output_dir/Image"
cp "$build_dir/.config" "$output_dir/config"
chown "${ASTERION_HOST_UID:?}:${ASTERION_HOST_GID:?}" \
    "$output_dir/Image" "$output_dir/config"
