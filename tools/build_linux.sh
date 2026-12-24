#!/usr/bin/env bash
# Build Linux x86-64 release artifacts for MD Vault in isolated containers.
#
# Usage: tools/build_linux.sh [all|deb|arch|appimage]
#
# Outputs are staged in dist/. Host package installation is never required;
# containers use only their own package managers and Cargo caches in volumes.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}"

APP_ID="io.github.mdvault.MDVault"
DIST="${ROOT}/dist"
REQUEST="${1:-all}"

usage() {
  cat <<'USAGE'
Usage: tools/build_linux.sh [all|deb|arch|appimage]

  all       Build and smoke-test deb, arch and appimage (default)
  deb       Build md-vault_<version>_amd64.deb and smoke-test on Debian + Ubuntu
  arch      Build md-vault-<version>-1-x86_64.pkg.tar.zst and smoke-test on Arch
  appimage  Build md-vault-<version>-x86_64.AppImage and smoke-test standalone launch

Artifacts are written to dist/. Requires an x86-64 Linux host with a running
Docker or Podman engine (`CONTAINER_ENGINE` may override detection).
USAGE
}

case "${REQUEST}" in
  -h|--help|help) usage; exit 0 ;;
  all|deb|arch|appimage) ;;
  *) echo "build_linux.sh: unknown target '${REQUEST}'" >&2; usage >&2; exit 2 ;;
esac

if [[ "$(uname -s)" != "Linux" || "$(uname -m)" != "x86_64" ]]; then
  echo "build_linux.sh: only Linux x86-64 is supported (host: $(uname -s) $(uname -m))" >&2
  exit 1
fi

for tool in cargo python3 bash tar; do
  if ! command -v "${tool}" >/dev/null 2>&1; then
    echo "build_linux.sh: required host tool '${tool}' is missing" >&2
    exit 1
  fi
done

if [[ ! -f "${ROOT}/Cargo.lock" ]]; then
  echo "build_linux.sh: Cargo.lock is missing; locked builds are required" >&2
  exit 1
fi

# Locate a container engine.
ENGINE="${CONTAINER_ENGINE:-}"
if [[ -z "${ENGINE}" ]]; then
  if command -v docker >/dev/null 2>&1 && docker info >/dev/null 2>&1; then
    ENGINE="docker"
  elif command -v podman >/dev/null 2>&1 && podman info >/dev/null 2>&1; then
    ENGINE="podman"
  else
    echo "build_linux.sh: no running Docker or Podman engine found (set CONTAINER_ENGINE)" >&2
    exit 1
  fi
fi
if ! command -v "${ENGINE}" >/dev/null 2>&1; then
  echo "build_linux.sh: CONTAINER_ENGINE '${ENGINE}' is not executable" >&2
  exit 1
fi

# Derive the version from Cargo metadata (workspace/package metadata).
VERSION="$(cargo metadata --no-deps --format-version 1 --manifest-path "${ROOT}/Cargo.toml" \
  | python3 -c 'import json,sys
m = json.load(sys.stdin)
p = next(p for p in m["packages"] if p["name"] == "desktop")
print(p["version"])')"
if [[ -z "${VERSION}" ]]; then
  echo "build_linux.sh: could not derive version from cargo metadata" >&2
  exit 1
fi

mkdir -p "${DIST}"
HOST_UID="$(id -u)"
HOST_GID="$(id -g)"
PLATFORM="linux/amd64"

run_engine() {
  "${ENGINE}" run --rm --platform "${PLATFORM}" \
    -e "HOST_UID=${HOST_UID}" -e "HOST_GID=${HOST_GID}" "$@"
}

smoke_deb() {
  local image="$1"
  local artifact="$2"
  echo "==> deb smoke test: ${image}"
  run_engine \
    -e "SMOKE_VERSION=${VERSION}" \
    -v "${artifact}:/tmp/md-vault.deb:ro" "${image}" bash -c '
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y -qq --no-install-recommends \
  /tmp/md-vault.deb xvfb xauth xkb-data fonts-dejavu-core \
  libx11-6 libx11-xcb1 libxcursor1 libxi6 libxkbcommon0 libxkbcommon-x11-0 \
  libwayland-client0 libwayland-cursor0 libwayland-egl1 \
  desktop-file-utils >/dev/null
desktop-file-validate /usr/share/applications/io.github.mdvault.MDVault.desktop
test -x /usr/bin/md-vault
test "$(md-vault --version)" = "md-vault ${SMOKE_VERSION}"
test -f /usr/share/icons/hicolor/256x256/apps/io.github.mdvault.MDVault.png
test -f /usr/share/icons/hicolor/scalable/apps/io.github.mdvault.MDVault.svg
mkdir -p /tmp/md-home/run
chmod 700 /tmp/md-home/run
Xvfb :99 -screen 0 1280x840x24 -nolisten tcp -ac >/tmp/xvfb.log 2>&1 &
XPID=$!
trap "kill ${XPID} 2>/dev/null || true" EXIT
sleep 1
DISPLAY=:99 HOME=/tmp/md-home XDG_CONFIG_HOME=/tmp/md-home/.config \
  XDG_RUNTIME_DIR=/tmp/md-home/run \
  MDVAULT_SCREENSHOT=/tmp/md-vault-smoke.png MDVAULT_SCREENSHOT_DELAY=900 \
  MDVAULT_DEV_EXIT=1 timeout 20 md-vault >/tmp/md-vault.log 2>&1
test -s /tmp/md-vault-smoke.png
test "$(head -c 8 /tmp/md-vault-smoke.png | od -An -tx1 | tr -d " \n")" = "89504e470d0a1a0a"
echo "deb smoke: ok"
'
}

build_deb() {
  local work="${DIST}/.work/deb"
  rm -rf "${work}"
  mkdir -p "${work}"
  echo "==> deb: building on rust:1.92-bullseye (Debian bullseye / glibc 2.31 baseline)"
  run_engine \
    -e "VERSION=${VERSION}" \
    -v "${ROOT}:/src:ro" \
    -v "${work}:/out" \
    -v "md-vault-deb-cargo:/cargo-home" \
    -v "md-vault-deb-target:/cargo-target" \
    rust:1.92-bullseye bash /src/tools/linux/deb.sh
  local artifact="${DIST}/md-vault_${VERSION}_amd64.deb"
  cp "${work}/md-vault_${VERSION}_amd64.deb" "${artifact}"
  rm -rf "${work}"
  echo "==> deb: staged ${artifact}"
  smoke_deb "debian:bookworm-slim" "${artifact}"
  smoke_deb "ubuntu:24.04" "${artifact}"
  DEB_ARTIFACT="${artifact}"
}

smoke_arch() {
  local artifact="$1"
  echo "==> arch smoke test: archlinux:base"
  run_engine \
    -e "SMOKE_VERSION=${VERSION}" \
    -v "${artifact}:/tmp/md-vault.pkg.tar.zst:ro" \
    archlinux:base bash -c '
set -euo pipefail
pacman -Syu --noconfirm --needed --quiet \
  glibc gcc-libs libx11 libxcursor libxi libxkbcommon libxkbcommon-x11 \
  wayland hicolor-icon-theme xorg-server-xvfb ttf-dejavu desktop-file-utils >/dev/null
pacman -U --noconfirm --needed /tmp/md-vault.pkg.tar.zst >/dev/null
desktop-file-validate /usr/share/applications/io.github.mdvault.MDVault.desktop
test "$(md-vault --version)" = "md-vault ${SMOKE_VERSION}"
test -f /usr/share/icons/hicolor/256x256/apps/io.github.mdvault.MDVault.png
mkdir -p /tmp/md-home/run
chmod 700 /tmp/md-home/run
Xvfb :99 -screen 0 1280x840x24 -nolisten tcp -ac >/tmp/xvfb.log 2>&1 &
XPID=$!
trap "kill ${XPID} 2>/dev/null || true" EXIT
sleep 1
DISPLAY=:99 HOME=/tmp/md-home XDG_CONFIG_HOME=/tmp/md-home/.config \
  XDG_RUNTIME_DIR=/tmp/md-home/run \
  MDVAULT_SCREENSHOT=/tmp/md-vault-smoke.png MDVAULT_SCREENSHOT_DELAY=900 \
  MDVAULT_DEV_EXIT=1 timeout 20 md-vault >/tmp/md-vault.log 2>&1
test -s /tmp/md-vault-smoke.png
test "$(head -c 8 /tmp/md-vault-smoke.png | od -An -tx1 | tr -d " \n")" = "89504e470d0a1a0a"
echo "arch smoke: ok"
'
}

build_arch() {
  local work="${DIST}/.work/arch"
  rm -rf "${work}"
  mkdir -p "${work}"
  echo "==> arch: building with makepkg in archlinux:base-devel"
  run_engine \
    -e "VERSION=${VERSION}" \
    -v "${ROOT}:/src:ro" \
    -v "${work}:/out" \
    -v "md-vault-arch-cargo:/cargo-home" \
    archlinux:base-devel bash /src/tools/linux/arch.sh
  local artifact="${DIST}/md-vault-${VERSION}-1-x86_64.pkg.tar.zst"
  cp "${work}/md-vault-${VERSION}-1-x86_64.pkg.tar.zst" "${artifact}"
  rm -rf "${work}"
  echo "==> arch: staged ${artifact}"
  smoke_arch "${artifact}"
  ARCH_ARTIFACT="${artifact}"
}

smoke_appimage() {
  local artifact="$1"
  echo "==> appimage smoke test: debian:bookworm-slim (standalone extraction + launch)"
  run_engine \
    -e "SMOKE_VERSION=${VERSION}" \
    -v "${artifact}:/tmp/md-vault.AppImage:ro" \
    debian:bookworm-slim bash -c '
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y -qq --no-install-recommends \
  xvfb xkb-data fonts-dejavu-core \
  libx11-6 libx11-xcb1 libxcursor1 libxi6 libxkbcommon0 libxkbcommon-x11-0 \
  libwayland-client0 libwayland-cursor0 libwayland-egl1 \
  desktop-file-utils >/dev/null
cp /tmp/md-vault.AppImage /tmp/app.AppImage
chmod 755 /tmp/app.AppImage
export APPIMAGE_EXTRACT_AND_RUN=1
test "$(/tmp/app.AppImage --version)" = "md-vault ${SMOKE_VERSION}"
mkdir -p /tmp/md-data /tmp/md-home/run
chmod 700 /tmp/md-home/run
XDG_DATA_HOME=/tmp/md-data /tmp/app.AppImage --integrate-desktop >/dev/null
desktopfile=/tmp/md-data/applications/io.github.mdvault.MDVault.desktop
test -f "${desktopfile}"
desktop-file-validate "${desktopfile}"
grep -F "Exec=\"/tmp/app.AppImage\" %f" "${desktopfile}" >/dev/null
test -f /tmp/md-data/icons/hicolor/256x256/apps/io.github.mdvault.MDVault.png
test -f /tmp/md-data/icons/hicolor/scalable/apps/io.github.mdvault.MDVault.svg
Xvfb :99 -screen 0 1280x840x24 -nolisten tcp -ac >/tmp/xvfb.log 2>&1 &
XPID=$!
trap "kill ${XPID} 2>/dev/null || true" EXIT
sleep 1
# A normal launch must not create desktop integration on its own.
DISPLAY=:99 HOME=/tmp/md-home XDG_CONFIG_HOME=/tmp/md-home/.config \
  XDG_RUNTIME_DIR=/tmp/md-home/run XDG_DATA_HOME=/tmp/md-data2 \
  MDVAULT_SCREENSHOT=/tmp/md-vault-smoke.png MDVAULT_SCREENSHOT_DELAY=900 \
  MDVAULT_DEV_EXIT=1 timeout 25 /tmp/app.AppImage >/tmp/md-vault.log 2>&1
test -s /tmp/md-vault-smoke.png
test "$(head -c 8 /tmp/md-vault-smoke.png | od -An -tx1 | tr -d " \n")" = "89504e470d0a1a0a"
test ! -e /tmp/md-data2/applications/io.github.mdvault.MDVault.desktop
XDG_DATA_HOME=/tmp/md-data /tmp/app.AppImage --remove-desktop-integration >/dev/null
test ! -e "${desktopfile}"
test ! -e /tmp/md-data/icons/hicolor/256x256/apps/io.github.mdvault.MDVault.png
echo "appimage smoke: ok"
'
}

build_appimage() {
  local work="${DIST}/.work/appimage"
  rm -rf "${work}"
  mkdir -p "${work}"
  echo "==> appimage: building on rust:1.92-bullseye (glibc 2.31 baseline)"
  run_engine \
    -e "VERSION=${VERSION}" \
    -v "${ROOT}:/src:ro" \
    -v "${work}:/out" \
    -v "md-vault-appimage-cargo:/cargo-home" \
    -v "md-vault-appimage-target:/cargo-target" \
    rust:1.92-bullseye bash /src/tools/linux/appimage.sh
  local artifact="${DIST}/md-vault-${VERSION}-x86_64.AppImage"
  cp "${work}/md-vault-${VERSION}-x86_64.AppImage" "${artifact}"
  chmod 755 "${artifact}"
  rm -rf "${work}"
  echo "==> appimage: staged ${artifact}"
  smoke_appimage "${artifact}"
  APPIMAGE_ARTIFACT="${artifact}"
}

echo "MD Vault ${VERSION} — Linux release build (${ENGINE})"
BUILT=()
case "${REQUEST}" in
  all)
    build_deb; BUILT+=("${DEB_ARTIFACT}")
    build_arch; BUILT+=("${ARCH_ARTIFACT}")
    build_appimage; BUILT+=("${APPIMAGE_ARTIFACT}")
    ;;
  deb) build_deb; BUILT+=("${DEB_ARTIFACT}") ;;
  arch) build_arch; BUILT+=("${ARCH_ARTIFACT}") ;;
  appimage) build_appimage; BUILT+=("${APPIMAGE_ARTIFACT}") ;;
esac

rm -rf "${DIST}/.work"
echo ""
echo "Artifacts:"
for artifact in "${BUILT[@]}"; do
  size="$(du -h "${artifact}" | cut -f1)"
  echo "  ${artifact} (${size})"
done
