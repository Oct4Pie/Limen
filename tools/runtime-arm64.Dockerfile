# Stage `user` is what someone plays games on. Stage `dev` adds the
# diagnostics the measurement harness needs. Building dev FROM user keeps
# the game machine free of tooling without maintaining two package lists.
FROM debian@sha256:a99cfc517144bc59b1978475ec53b46ecabec7e43635402ee5b77cc54cd1b20a AS user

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
    libgudev-1.0-0=238-6 \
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
    openbox=3.6.1-12+b2 \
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
    xdg-utils=1.2.1-2 \
    x11-utils=7.7+7 \
    xserver-xorg-core=2:21.1.16-1.3+deb13u4 \
    xserver-xorg-input-libinput=1.5.0-1 \
    xterm=398-1 \
    vulkan-tools=1.4.304.0+dfsg1-1 \
    tint2=17.0.1-1.2 \
    procps=2:4.0.4-9 \
    python3=3.13.5-1 \
    && apt-get clean \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --create-home --uid 1000 --shell /bin/bash asterion

FROM user AS dev

RUN apt-get update && apt-get install -y --no-install-recommends \
    strace=6.13+ds-1 \
    xvfb=2:21.1.16-1.3+deb13u4 \
    && apt-get clean \
    && rm -rf /var/lib/apt/lists/*
