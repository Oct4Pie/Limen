FROM debian@sha256:a99cfc517144bc59b1978475ec53b46ecabec7e43635402ee5b77cc54cd1b20a

ENV DEBIAN_FRONTEND=noninteractive

COPY debian-trixie.sources /etc/apt/sources.list.d/debian.sources

RUN apt-get update && apt-get install -y --no-install-recommends \
    alsa-utils=1.2.14-1 \
    busybox-static=1:1.37.0-6+b9 \
    ca-certificates=20250419 \
    file=1:5.46-5 \
    iproute2=6.15.0-1 \
    kmod=34.2-2 \
    libasound2t64=1.2.14-1+deb13u1 \
    libdrm2=2.4.124-2 \
    libegl1=1.7.0-1+b2 \
    libgl1=1.7.0-1+b2 \
    libssl3t64=3.5.7-1~deb13u2 \
    libstdc++6=14.2.0-19 \
    libwayland-client0=1.23.1-3 \
    libx11-6=2:1.8.12-1 \
    libxcb1=1.17.0-2+b1 \
    libxcb-dri3-0=1.17.0-2+b1 \
    libxcb-present0=1.17.0-2+b1 \
    libxrandr2=2:1.5.4-1+b3 \
    libxrender1=1:0.9.12-1 \
    procps=2:4.0.4-9 \
    && apt-get clean \
    && rm -rf /var/lib/apt/lists/*
