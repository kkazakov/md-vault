#!/usr/bin/env bash
# Runs inside a clean Arch Linux container (archlinux:base-devel).
# Inputs: /src (read-only checkout), /out (writable), VERSION, HOST_UID, HOST_GID.
set -euo pipefail

APP_ID="io.github.mdvault.MDVault"

cleanup_owner() {
  if [[ -n "${HOST_UID:-}" && -n "${HOST_GID:-}" ]]; then
    chown -R "${HOST_UID}:${HOST_GID}" /out 2>/dev/null || true
  fi
}
trap cleanup_owner EXIT

if [[ -z "${VERSION:-}" ]]; then
  echo "arch.sh: VERSION is required" >&2
  exit 1
fi
if [[ ! -f /src/Cargo.lock ]]; then
  echo "arch.sh: /src/Cargo.lock is missing" >&2
  exit 1
fi

pacman -Syu --noconfirm --needed --quiet \
  rust pkgconf libx11 libxcursor libxi libxkbcommon libxkbcommon-x11 wayland \
  hicolor-icon-theme desktop-file-utils >/dev/null

if ! id builder >/dev/null 2>&1; then
  useradd -m -s /bin/bash builder
fi
mkdir -p /cargo-home
chown builder:builder /cargo-home

WORK="/out/arch"
rm -rf "${WORK}"
mkdir -p "${WORK}/pkg" "${WORK}/packages" "${WORK}/srcroot/md-vault-${VERSION}"

# Build the source archive from the read-only checkout, excluding build output.
tar -C /src \
  --exclude=.git \
  --exclude=target \
  --exclude=dist \
  --exclude=.work \
  -cf - . | tar -C "${WORK}/srcroot/md-vault-${VERSION}" -xf -
tar -C "${WORK}/srcroot" -czf "${WORK}/pkg/md-vault-${VERSION}.tar.gz" \
  "md-vault-${VERSION}"
rm -rf "${WORK}/srcroot"

sed "s/^pkgver=.*/pkgver=${VERSION}/" /src/packaging/arch/PKGBUILD > "${WORK}/pkg/PKGBUILD"

chown -R builder:builder "${WORK}"

# makepkg must run as an unprivileged user.
su - builder -c "export CARGO_HOME=/cargo-home; cd '${WORK}/pkg' && PKGDEST='${WORK}/packages' makepkg -f --noconfirm"

PKG="${WORK}/packages/md-vault-${VERSION}-1-x86_64.pkg.tar.zst"
if [[ -z "${PKG}" || ! -f "${PKG}" ]]; then
  echo "arch.sh: makepkg did not produce a package" >&2
  find "${WORK}" -maxdepth 3 -type f >&2 || true
  exit 1
fi

ARTIFACT="/out/md-vault-${VERSION}-1-x86_64.pkg.tar.zst"
cp "${PKG}" "${ARTIFACT}"

CONTENTS="$(tar -tf "${ARTIFACT}")"
for path in \
  "usr/bin/md-vault" \
  "usr/share/applications/${APP_ID}.desktop" \
  "usr/share/icons/hicolor/scalable/apps/${APP_ID}.svg" \
  "usr/share/icons/hicolor/256x256/apps/${APP_ID}.png"
do
  if ! grep -Fx "${path}" <<<"${CONTENTS}" >/dev/null; then
    echo "arch.sh: missing expected package path ${path}" >&2
    echo "${CONTENTS}" >&2
    exit 1
  fi
done

CHECK="/tmp/md-vault-pkg-check"
rm -rf "${CHECK}"
mkdir -p "${CHECK}"
tar -xf "${ARTIFACT}" -C "${CHECK}"
desktop-file-validate "${CHECK}/usr/share/applications/${APP_ID}.desktop"
test "$("${CHECK}/usr/bin/md-vault" --version)" = "md-vault ${VERSION}"
rm -rf "${CHECK}" "${WORK}"

echo "arch: built ${ARTIFACT}"
