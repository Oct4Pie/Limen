# Stage `user` is what someone plays games on. Stage `dev` adds the
# diagnostics the measurement harness needs. Building dev FROM user keeps
# the game machine free of tooling without maintaining two package lists.
FROM debian@sha256:a99cfc517144bc59b1978475ec53b46ecabec7e43635402ee5b77cc54cd1b20a AS desktop-base

ENV DEBIAN_FRONTEND=noninteractive

COPY debian-trixie.sources /etc/apt/sources.list.d/debian.sources
COPY debian-backports.sources /etc/apt/sources.list.d/backports.sources

RUN apt-get update && apt-get install -y --no-install-recommends \
    alsa-utils=1.2.14-1 \
    busybox-static=1:1.37.0-6+b9 \
    ca-certificates=20250419 \
    curl=8.14.1-2+deb13u5 \
    dbus=1.16.2-2 \
    dbus-x11=1.16.2-2 \
    file=1:5.46-5 \
    firefox-esr=140.16.0esr-1~deb13u1 \
    iproute2=6.15.0-1 \
    iputils-ping=3:20240905-3 \
    kmod=34.2-2 \
    libasound2t64=1.2.14-1+deb13u1 \
    libdrm2=2.4.124-2 \
    libegl1=1.7.0-1+b2 \
    libegl-mesa0=26.1.2-1~bpo13+1 \
    libfreetype6=2.13.3+dfsg-1+deb13u1 \
    libgbm1=26.1.2-1~bpo13+1 \
    libgl1=1.7.0-1+b2 \
    libgl1-mesa-dri=26.1.2-1~bpo13+1 \
    libglx-mesa0=26.1.2-1~bpo13+1 \
    mesa-libgallium=26.1.2-1~bpo13+1 \
    libglib2.0-0t64=2.84.4-3~deb13u5 \
    libglib2.0-bin=2.84.4-3~deb13u5 \
    libgdk-pixbuf2.0-bin=2.42.12+dfsg-4+deb13u1 \
    librsvg2-common=2.60.0+dfsg-1 \
    libgudev-1.0-0=238-6 \
    libgtk2.0-0t64=2.24.33-7 \
    libibus-1.0-5=1.5.32-2 \
    libnss3=2:3.110-1+deb13u4 \
    libpipewire-0.3-0t64=1.4.2-1 \
    libva2=2.22.0-3 \
    locales=2.41-12+deb13u4 \
    libgnutls30t64=3.8.9-3+deb13u4 \
    libpulse0=17.0+dfsg1-2+b1 \
    libssl3t64=3.5.7-1~deb13u2 \
    libstdc++6=14.2.0-19 \
    libwayland-client0=1.23.1-3 \
    libx11-6=2:1.8.12-1 \
    libxcb1=1.17.0-2+b1 \
    libxcb-dri3-0=1.17.0-2+b1 \
    libxcb-present0=1.17.0-2+b1 \
    libxrandr2=2:1.5.4-1+b3 \
    libxrender1=1:0.9.12-1 \
    libusb-1.0-0=2:1.0.28-1 \
    libvulkan1=1.4.309.0-1 \
    mesa-vulkan-drivers=26.1.2-1~bpo13+1 \
    labwc=0.8.3-1 \
    xwayland=2:24.1.6-1 \
    seatd=0.9.1-1 \
    waybar=0.12.0-1 \
    wlr-randr=0.4.1-1 \
    swaybg=1.2.1-1+b1 \
    foot=1.21.0-2 \
    wl-clipboard=2.2.1-2 \
    openbox=3.6.1-12+b2 \
    papirus-icon-theme=20250501-1 \
    pcmanfm=1.4.0-1 \
    picom=12.5-1 \
    plank=0.11.89-6+b1 \
    desktop-file-utils=0.28-1 \
    shared-mime-info=2.4-5+b2 \
    libxcursor1=1:1.2.3-1 \
    libxi6=2:1.8.2-1 \
    libxcomposite1=1:0.4.6-1 \
    libxinerama1=2:1.1.4-3+b4 \
    wget=1.25.0-2 \
    wmctrl=1.07+git20240228.1105759-1 \
    xclip=0.13-4+b2 \
    xdg-utils=1.2.1-2 \
    x11-utils=7.7+7 \
    x11-xserver-utils=7.7+11 \
    xserver-xorg-core=2:21.1.16-1.3+deb13u4 \
    xserver-xorg-input-libinput=1.5.0-1 \
    xterm=398-1 \
    vulkan-tools=1.4.304.0+dfsg1-1 \
    tint2=17.0.1-1.2 \
    procps=2:4.0.4-9 \
    python3=3.13.5-1 \
    python3-gi=3.50.0-4+b1 \
    python3-cairo=1.27.0-2 \
    python3-gi-cairo=3.50.0-4+b1 \
    gir1.2-gtk-3.0=3.24.49-3 \
    && sed -i 's/^# en_US.UTF-8 UTF-8/en_US.UTF-8 UTF-8/' /etc/locale.gen \
    && locale-gen \
    && apt-get clean \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --create-home --uid 1000 --shell /bin/bash limen \
    && usermod --append --groups audio,video,render limen

# Steam's native post-update UI needs GTK2, PipeWire, VA-API, IBus and NSS. The
# bootstrap ELF alone does not exercise these dependencies. Keep the complete
# AArch64 client/UI closure in the release image, not only in dev. The Steam UI
# also loads OpenAL and NetworkManager's client library at runtime. lsof is
# required for Steam's local IPC peer validation, not just diagnostics.
RUN apt-get update && apt-get install -y --no-install-recommends \
    libopenal1=1:1.24.2-1 \
    libnm0=1.52.1-1 \
    libsdl2-2.0-0=2.32.4+dfsg-1 \
    lsof=4.99.4+dfsg-2 \
    pciutils=1:3.13.0-2 \
    && apt-get clean \
    && rm -rf /var/lib/apt/lists/*

# Rebuild only Plank's ABI-compatible library. Debian 0.11.89-6 shadows the
# cached monitor rectangle in its resize handler. Plank also skips moving its
# window when the monitor changed but the dock's internal region did not.
# Build tools and source stay in this non-shipping stage; the release image
# receives one library plus provenance.
FROM desktop-base AS plank-build
RUN sed 's/^Types: deb$/Types: deb-src/' /etc/apt/sources.list.d/debian.sources \
        > /etc/apt/sources.list.d/plank-source.sources \
    && apt-get update \
    && apt-get install -y --no-install-recommends dpkg-dev build-essential \
    && apt-get build-dep -y --no-install-recommends plank=0.11.89-6
# xvfb-run requires xauth, which --no-install-recommends does not pull in.
RUN apt-get install -y --no-install-recommends xauth
COPY plank-limen-geometry.patch plank-window-position-refresh.patch plank-gio-theme-attributes.patch /build/
RUN cd /build && apt-get source plank=0.11.89-6 \
    && cd plank-0.11.89 \
    && patch --fuzz=0 -p1 < ../plank-limen-geometry.patch \
    && patch --fuzz=0 -p1 < ../plank-window-position-refresh.patch \
    && patch --fuzz=0 -p1 < ../plank-gio-theme-attributes.patch \
    && autoreconf -fi \
    && ./configure --prefix=/usr --libdir=/usr/lib/aarch64-linux-gnu \
        --disable-docs --enable-headless-tests \
    && make -j2 \
    && make check \
    && make DESTDIR=/out install \
    && strip --strip-unneeded /out/usr/lib/aarch64-linux-gnu/libplank.so.1.0.0 \
    && mkdir -p /out/usr/share/doc/libplank1/limen-build \
    && cp ../plank-limen-geometry.patch ../plank-window-position-refresh.patch ../plank-gio-theme-attributes.patch COPYING \
        /out/usr/share/doc/libplank1/limen-build/ \
    && dpkg-query -W > /out/usr/share/doc/libplank1/limen-build/builder-packages.lock \
    && cd /build \
    && sha256sum plank_0.11.89* plank-limen-geometry.patch plank-window-position-refresh.patch plank-gio-theme-attributes.patch \
        > /out/usr/share/doc/libplank1/limen-build/source.sha256

FROM desktop-base AS user
COPY --from=plank-build /out/usr/lib/aarch64-linux-gnu/libplank.so.1.0.0 /usr/lib/aarch64-linux-gnu/libplank.so.1.0.0
COPY --from=plank-build /out/usr/share/doc/libplank1/limen-build /usr/share/doc/libplank1/limen-build

FROM user AS dev

RUN apt-get update && apt-get install -y --no-install-recommends \
    strace=6.13+ds-1 \
    xvfb=2:21.1.16-1.3+deb13u4 \
    && apt-get clean \
    && rm -rf /var/lib/apt/lists/*
