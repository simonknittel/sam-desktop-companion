# check=skip=InvalidDefaultArgInFrom

# The build environment of the Linux program and of its AppImage. See
# docs/reproducible-builds.md.
#
# scripts/build-release-linux.sh builds this image with the values of
# linux-toolchain.json as build arguments. The image contains only tools. The
# source and the build script come from the commit at each build.

# An image of Rust, pinned by its digest. The argument has no default value,
# thus the directive at the top turns off the warning of Docker.
ARG BASE_IMAGE
FROM ${BASE_IMAGE}

ARG DEBIAN_SNAPSHOT
ARG APPIMAGETOOL_VERSION
ARG APPIMAGETOOL_SHA256
ARG APPIMAGE_RUNTIME_VERSION
ARG APPIMAGE_RUNTIME_SHA256

SHELL ["/bin/bash", "-o", "pipefail", "-c"]

# The system packages come from a fixed date of snapshot.debian.org, thus each
# build of the image gets the same versions. apt verifies the signatures of the
# archive with the keys of the image. The time limit of the archive files of
# an old snapshot is in the past, thus apt must not check this limit.
#
# - The libraries and pkg-config: the system packages of GPUI (the same as in
#   the Linux job of .github/workflows/continuous-integration.yml)
# - curl: downloads appimagetool and the AppImage runtime
# - file: appimagetool needs it. appimagetool contains mksquashfs and
#   desktop-file-validate.
RUN set -eux; \
    [[ "${DEBIAN_SNAPSHOT}" =~ ^[0-9]{8}T[0-9]{6}Z$ ]]; \
    . /etc/os-release; \
    rm -f /etc/apt/sources.list /etc/apt/sources.list.d/*; \
    printf '%s\n' \
        'Types: deb' \
        "URIs: https://snapshot.debian.org/archive/debian/${DEBIAN_SNAPSHOT}" \
        "Suites: ${VERSION_CODENAME} ${VERSION_CODENAME}-updates" \
        'Components: main' \
        'Signed-By: /usr/share/keyrings/debian-archive-keyring.gpg' \
        'Check-Valid-Until: no' \
        '' \
        'Types: deb' \
        "URIs: https://snapshot.debian.org/archive/debian-security/${DEBIAN_SNAPSHOT}" \
        "Suites: ${VERSION_CODENAME}-security" \
        'Components: main' \
        'Signed-By: /usr/share/keyrings/debian-archive-keyring.gpg' \
        'Check-Valid-Until: no' \
        > /etc/apt/sources.list.d/snapshot.sources; \
    apt-get -o Acquire::Retries=5 update; \
    DEBIAN_FRONTEND=noninteractive apt-get -o Acquire::Retries=5 install --yes --no-install-recommends \
        curl file \
        libdbus-1-dev libfontconfig-dev libfreetype-dev libvulkan-dev \
        libwayland-dev libx11-xcb-dev libxcb1-dev libxkbcommon-dev \
        libxkbcommon-x11-dev pkg-config; \
    rm -rf /var/lib/apt/lists/*

# appimagetool and the type 2 runtime of AppImage. Each downloaded file is
# untrusted until its SHA-256 is correct, thus each file has its own empty
# folder. The build script verifies the SHA-256 again before each use.
RUN set -eux; \
    [[ "${APPIMAGETOOL_VERSION}" =~ ^[0-9A-Za-z.]+$ ]]; \
    [[ "${APPIMAGE_RUNTIME_VERSION}" =~ ^[0-9A-Za-z.]+$ ]]; \
    mkdir /opt/appimagetool /opt/appimage-runtime; \
    curl --fail --silent --show-error --location --retry 5 --retry-all-errors --proto '=https' \
        --output /opt/appimagetool/appimagetool-x86_64.AppImage \
        "https://github.com/AppImage/appimagetool/releases/download/${APPIMAGETOOL_VERSION}/appimagetool-x86_64.AppImage"; \
    echo "${APPIMAGETOOL_SHA256}  /opt/appimagetool/appimagetool-x86_64.AppImage" | sha256sum --check --strict; \
    curl --fail --silent --show-error --location --retry 5 --retry-all-errors --proto '=https' \
        --output /opt/appimage-runtime/runtime-x86_64 \
        "https://github.com/AppImage/type2-runtime/releases/download/${APPIMAGE_RUNTIME_VERSION}/runtime-x86_64"; \
    echo "${APPIMAGE_RUNTIME_SHA256}  /opt/appimage-runtime/runtime-x86_64" | sha256sum --check --strict; \
    chmod 0755 /opt/appimagetool/appimagetool-x86_64.AppImage; \
    chmod 0644 /opt/appimage-runtime/runtime-x86_64
