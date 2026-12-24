#!/usr/bin/env bash
# Runs inside a clean Debian bullseye container (rust:1.92-bullseye).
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
  echo "deb.sh: VERSION is required" >&2
  exit 1
fi
if [[ ! -f /src/Cargo.lock ]]; then
  echo "deb.sh: /src/Cargo.lock is missing" >&2
  exit 1
fi

export DEBIAN_FRONTEND=noninteractive
# The rust:1.92-bullseye image is the conservative glibc 2.31 baseline; Debian 11
# repositories now live on archive.debian.org.
sed -i 's|http://deb.debian.org|http://archive.debian.org|g; s|http://security.debian.org|http://archive.debian.org|g' /etc/apt/sources.list
echo 'Acquire::Check-Valid-Until "false";' > /etc/apt/apt.conf.d/99archive
apt-get update -qq
apt-get install -y -qq --no-install-recommends \
  dpkg-dev desktop-file-utils file ca-certificates >/dev/null

export CARGO_HOME=/cargo-home
export CARGO_TARGET_DIR=/cargo-target
cargo build --release --locked --bin md-vault --manifest-path /src/Cargo.toml

BIN="/cargo-target/release/md-vault"
STAGE="/out/deb-stage"
ROOTFS="${STAGE}/root"
PKGDIR="/out/deb-pkg"
rm -rf "${STAGE}" "${PKGDIR}"
mkdir -p "${ROOTFS}"

install -Dm755 "${BIN}" "${ROOTFS}/usr/bin/md-vault"
install -Dm644 "/src/packaging/${APP_ID}.desktop" \
  "${ROOTFS}/usr/share/applications/${APP_ID}.desktop"
install -d "${ROOTFS}/usr/share/icons"
cp -a /src/packaging/icons/hicolor "${ROOTFS}/usr/share/icons/hicolor"
chmod -R u=rwX,go=rX "${ROOTFS}/usr/share/icons/hicolor"

desktop-file-validate "${ROOTFS}/usr/share/applications/${APP_ID}.desktop"

# Derive runtime library dependencies from the actual ELF binary.
mkdir -p "${STAGE}/shlib/debian"
cat > "${STAGE}/shlib/debian/control" <<'EOF'
Source: md-vault
Section: editors
Priority: optional
Maintainer: MD Vault contributors <md-vault@example.invalid>
Standards-Version: 4.5.1

Package: md-vault
Architecture: amd64
Description: Edit Markdown notes and view local HTML pages read-only
EOF
(
  cd "${STAGE}/shlib"
  dpkg-shlibdeps -O -e"${ROOTFS}/usr/bin/md-vault"
) > "${STAGE}/shlib.out" 2> "${STAGE}/shlib.err"

DEPENDS="$(sed -n 's/^shlibs:Depends=//p' "${STAGE}/shlib.out" | tail -n 1)"
if [[ -z "${DEPENDS}" ]]; then
  echo "deb.sh: dpkg-shlibdeps produced no runtime dependencies" >&2
  cat "${STAGE}/shlib.err" >&2 || true
  exit 1
fi

add_dep() {
  local dep="$1"
  case ", ${DEPENDS}," in
    *", ${dep},"*) ;;
    *) DEPENDS="${DEPENDS}, ${dep}" ;;
  esac
}
add_dep "hicolor-icon-theme"
# winit loads these X11/Wayland client libraries dynamically at runtime.
for dep in \
  libx11-6 libx11-xcb1 libxcursor1 libxi6 \
  libxkbcommon0 libxkbcommon-x11-0 \
  libwayland-client0 libwayland-cursor0 libwayland-egl1
do
  add_dep "${dep}"
done

# Copy the staged tree plus generated control metadata.
mkdir -p "${PKGDIR}/DEBIAN"
cp -a "${ROOTFS}/." "${PKGDIR}/"
INSTALLED_SIZE="$(du -sk "${PKGDIR}" | cut -f1)"
cat > "${PKGDIR}/DEBIAN/control" <<EOF
Package: md-vault
Version: ${VERSION}
Architecture: amd64
Maintainer: MD Vault contributors <md-vault@example.invalid>
Installed-Size: ${INSTALLED_SIZE}
Depends: ${DEPENDS}
Recommends: xdg-desktop-portal | zenity
Section: editors
Priority: optional
Description: Edit Markdown notes and view local HTML pages read-only
 MD Vault opens an ordinary folder as a vault, edits Markdown notes in place
 with a rich or source view, and displays standalone HTML pages read-only.
 It never modifies HTML files or creates metadata inside a vault.
EOF

ARTIFACT="/out/md-vault_${VERSION}_amd64.deb"
dpkg-deb --build --root-owner-group "${PKGDIR}" "${ARTIFACT}" >/dev/null

dpkg-deb --info "${ARTIFACT}" >/dev/null
CONTENTS="$(dpkg-deb --contents "${ARTIFACT}")"
for path in \
  "./usr/bin/md-vault" \
  "./usr/share/applications/${APP_ID}.desktop" \
  "./usr/share/icons/hicolor/scalable/apps/${APP_ID}.svg" \
  "./usr/share/icons/hicolor/256x256/apps/${APP_ID}.png"
do
  if ! grep -F " ${path}" <<<"${CONTENTS}" >/dev/null; then
    echo "deb.sh: missing expected package path ${path}" >&2
    echo "${CONTENTS}" >&2
    exit 1
  fi
done

file "${BIN}" | grep -F "ELF 64-bit LSB" >/dev/null
test "$("${BIN}" --version)" = "md-vault ${VERSION}"
rm -rf "${STAGE}" "${PKGDIR}"

echo "deb: built ${ARTIFACT} (Depends: ${DEPENDS})"
