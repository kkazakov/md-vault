#!/usr/bin/env bash
# Runs inside a clean Debian bullseye container (rust:1.92-bullseye).
# Inputs: /src (read-only checkout), /out (writable), VERSION, HOST_UID, HOST_GID.
set -euo pipefail

APP_ID="io.github.mdvault.MDVault"
APPIMAGETOOL_URL="https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage"

cleanup_owner() {
  if [[ -n "${HOST_UID:-}" && -n "${HOST_GID:-}" ]]; then
    chown -R "${HOST_UID}:${HOST_GID}" /out 2>/dev/null || true
  fi
}
trap cleanup_owner EXIT

if [[ -z "${VERSION:-}" ]]; then
  echo "appimage.sh: VERSION is required" >&2
  exit 1
fi
if [[ ! -f /src/Cargo.lock ]]; then
  echo "appimage.sh: /src/Cargo.lock is missing" >&2
  exit 1
fi

export DEBIAN_FRONTEND=noninteractive
# The rust:1.92-bullseye image is the conservative glibc 2.31 baseline; Debian 11
# repositories now live on archive.debian.org.
sed -i 's|http://deb.debian.org|http://archive.debian.org|g; s|http://security.debian.org|http://archive.debian.org|g' /etc/apt/sources.list
echo 'Acquire::Check-Valid-Until "false";' > /etc/apt/apt.conf.d/99archive
apt-get update -qq
apt-get install -y -qq --no-install-recommends \
  curl ca-certificates file squashfs-tools desktop-file-utils >/dev/null

export CARGO_HOME=/cargo-home
export CARGO_TARGET_DIR=/cargo-target
cargo build --release --locked --bin md-vault --manifest-path /src/Cargo.toml

BIN="/cargo-target/release/md-vault"
APPDIR="/out/AppDir"
rm -rf "${APPDIR}"
mkdir -p "${APPDIR}/usr/bin" "${APPDIR}/usr/share/applications" "${APPDIR}/usr/share/icons"

install -Dm755 "${BIN}" "${APPDIR}/usr/bin/md-vault"
install -Dm644 "/src/packaging/${APP_ID}.desktop" \
  "${APPDIR}/usr/share/applications/${APP_ID}.desktop"
cp -a /src/packaging/icons/hicolor "${APPDIR}/usr/share/icons/hicolor"
chmod -R u=rwX,go=rX "${APPDIR}/usr/share/icons/hicolor"

# AppImage root metadata.
install -Dm644 "/src/packaging/${APP_ID}.desktop" "${APPDIR}/${APP_ID}.desktop"
install -Dm644 "/src/packaging/icons/hicolor/256x256/apps/${APP_ID}.png" \
  "${APPDIR}/${APP_ID}.png"
ln -sf "${APP_ID}.png" "${APPDIR}/.DirIcon"

cat > "${APPDIR}/AppRun" <<'EOF'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
export PATH="$HERE/usr/bin:${PATH:-/usr/bin:/bin}"
export XDG_DATA_DIRS="$HERE/usr/share:${XDG_DATA_DIRS:-/usr/local/share:/usr/share}"
if [ -d "$HERE/usr/lib" ]; then
  export LD_LIBRARY_PATH="$HERE/usr/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
fi
exec "$HERE/usr/bin/md-vault" "$@"
EOF
chmod 755 "${APPDIR}/AppRun"
desktop-file-validate "${APPDIR}/${APP_ID}.desktop"

# The pure-Rust binary links only glibc/libm/libgcc_s, which are system libraries
# on the supported glibc baseline. No non-system shared libraries are required
# in the AppDir; the build fails loudly if that ever stops being true.
NON_SYSTEM_LIBS="$(ldd "${BIN}" | awk '
  $1 == "linux-vdso.so.1" || $1 ~ /^\/lib64\/ld-linux/ { next }
  /=>/ {
    name = $1
    if (name ~ /^(libc\.so|libm\.so|libpthread\.so|libdl\.so|librt\.so|libresolv\.so|libgcc_s\.so|libstdc\+\+\.so|ld-linux)/) next
    print $3
  }
')"
if [[ -n "${NON_SYSTEM_LIBS}" ]]; then
  mkdir -p "${APPDIR}/usr/lib"
  while IFS= read -r lib; do
    [[ -z "${lib}" ]] && continue
    cp -L "${lib}" "${APPDIR}/usr/lib/$(basename "${lib}")"
  done <<<"${NON_SYSTEM_LIBS}"
fi

TOOL="/out/appimagetool.AppImage"
curl -fsSL -o "${TOOL}" "${APPIMAGETOOL_URL}"
chmod +x "${TOOL}"
rm -rf /out/squashfs-root
(cd /out && "${TOOL}" --appimage-extract >/dev/null)
if [[ ! -x /out/squashfs-root/AppRun ]]; then
  echo "appimage.sh: failed to extract appimagetool" >&2
  exit 1
fi

ARTIFACT="/out/md-vault-${VERSION}-x86_64.AppImage"
rm -f "${ARTIFACT}"
ARCH=x86_64 /out/squashfs-root/AppRun --no-appstream "${APPDIR}" "${ARTIFACT}" >/dev/null

file "${ARTIFACT}" | grep -Fi "AppImage" >/dev/null
test -s "${ARTIFACT}"
rm -rf "${APPDIR}" /out/squashfs-root "${TOOL}"

echo "appimage: built ${ARTIFACT}"
