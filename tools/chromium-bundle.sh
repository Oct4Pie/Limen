#!/bin/sh
# Make Debian's Chromium self-contained under /opt/limen/chromium.
#
# Runtime refresh copies Limen-owned paths such as /opt/limen, never Debian's
# /usr. Disks created before Chromium became the default browser therefore
# never received it. Bundle the browser with the libraries it needs, except
# glibc and the graphics/display stack, which must match the system. RUNPATHs
# use $ORIGIN, so nothing relies on LD_LIBRARY_PATH leaking into programs the
# browser starts (for example a downloaded .exe opened in Wine).
set -eu

src=/usr/lib/chromium
dst=/opt/limen/chromium
deps=$dst/deps

test -x "$src/chromium"
rm -rf "$dst"
mkdir -p "$deps"
cp -a "$src/." "$dst/"

# System-provided libraries: glibc, the C++ runtime and the graphics/display
# stack (Mesa, GLVND, DRM, Vulkan, X11/XCB, Wayland, VA-API).
system='/(ld-linux[^/]*|lib(c|m|dl|pthread|rt|resolv|util|anl|gcc_s|stdc\+\+|atomic|GL[^/]*|EGL[^/]*|gbm|drm[^/]*|vulkan|wayland-[^/]*|X[^/]*|xcb[^/]*|xkbcommon[^/]*|xshmfence|va[^/]*)\.so[^/]*)$'

find "$dst" -maxdepth 1 -type f \( -name chromium -o -name '*.so' -o -name chrome_crashpad_handler \) \
    -exec ldd {} \; 2>/dev/null |
    awk '/=> \// { print $3 }' | sort -u | grep -Ev "$system" |
    while read -r library; do
        cp -L "$library" "$deps/"
    done

# NSS loads its PKCS#11 modules from an "nss" directory next to libnss3.
if test -f "$deps/libnss3.so"; then
    mkdir -p "$deps/nss"
    cp -L /usr/lib/aarch64-linux-gnu/nss/*.so "$deps/nss/"
fi

for file in "$dst"/chromium "$dst"/chrome_crashpad_handler "$dst"/*.so; do
    test -f "$file" || continue
    patchelf --set-rpath '$ORIGIN/deps' "$file"
done
for file in "$deps"/*.so*; do
    patchelf --set-rpath '$ORIGIN' "$file"
done
for file in "$deps"/nss/*.so; do
    patchelf --set-rpath '$ORIGIN/..' "$file"
done

# Every bundled object must resolve without the Debian package's private dir.
missing=$(find "$dst" -type f \( -name chromium -o -name '*.so*' \) -exec ldd {} \; 2>/dev/null | grep 'not found' || true)
test -z "$missing" || { printf '%s\n' "$missing" >&2; exit 1; }

icon=/usr/share/icons/hicolor/128x128/apps/chromium.png
test -f "$icon" && cp "$icon" "$dst/limen-browser.png"

dpkg-query -W -f='${Package} ${Version}\n' chromium chromium-common > "$dst/limen-bundle.lock"
