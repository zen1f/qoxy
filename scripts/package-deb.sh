#!/usr/bin/env sh
set -eu
umask 022

usage() {
    cat <<'EOF' >&2
Usage: scripts/package-deb.sh --bin <qoxy|qoxy-app> --binary <path> --arch <amd64|arm64> --version <ver> --out-dir <dir>
EOF
    exit 2
}

BIN=""
BINARY=""
ARCH=""
VERSION=""
OUT_DIR=""

while [ "$#" -gt 0 ]; do
    case "$1" in
        --bin)
            [ "$#" -ge 2 ] || usage
            BIN="$2"
            shift 2
            ;;
        --binary)
            [ "$#" -ge 2 ] || usage
            BINARY="$2"
            shift 2
            ;;
        --arch)
            [ "$#" -ge 2 ] || usage
            ARCH="$2"
            shift 2
            ;;
        --version)
            [ "$#" -ge 2 ] || usage
            VERSION="$2"
            shift 2
            ;;
        --out-dir)
            [ "$#" -ge 2 ] || usage
            OUT_DIR="$2"
            shift 2
            ;;
        -h|--help)
            usage
            ;;
        *)
            printf 'error: unknown argument: %s\n' "$1" >&2
            usage
            ;;
    esac
done

[ -n "${BIN}" ] && [ -n "${BINARY}" ] && [ -n "${ARCH}" ] && [ -n "${VERSION}" ] && [ -n "${OUT_DIR}" ] || usage

case "${BIN}" in
    qoxy|qoxy-app) ;;
    *)
        printf 'error: --bin must be qoxy or qoxy-app\n' >&2
        exit 1
        ;;
esac

case "${ARCH}" in
    amd64|arm64) ;;
    *)
        printf 'error: --arch must be amd64 or arm64\n' >&2
        exit 1
        ;;
esac

if [ ! -f "${BINARY}" ]; then
    printf 'error: binary not found: %s\n' "${BINARY}" >&2
    exit 1
fi

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

DEB_VERSION="$(printf '%s' "${VERSION}" | sed 's/^v//' | tr '_' '-')"
case "${DEB_VERSION}" in
    [0-9]*) ;;
    *) DEB_VERSION="0.0.0-${DEB_VERSION}" ;;
esac

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "${WORK_DIR}"' EXIT

STAGE_DIR="${WORK_DIR}/${BIN}"
mkdir -p "${STAGE_DIR}/DEBIAN" "${STAGE_DIR}/usr/bin"

cp "${BINARY}" "${STAGE_DIR}/usr/bin/${BIN}"
chmod 0755 "${STAGE_DIR}/usr/bin/${BIN}"

if [ "${BIN}" = "qoxy-app" ]; then
    DESKTOP_SRC="${REPO_ROOT}/packaging/linux/qoxy-app.desktop"
    ICON_SRC="${REPO_ROOT}/packaging/linux/qoxy-app.png"
    if [ ! -f "${DESKTOP_SRC}" ]; then
        printf 'error: desktop template not found: %s\n' "${DESKTOP_SRC}" >&2
        exit 1
    fi
    if [ ! -f "${ICON_SRC}" ]; then
        printf 'error: icon not found: %s\n' "${ICON_SRC}" >&2
        exit 1
    fi
    mkdir -p "${STAGE_DIR}/usr/share/applications" "${STAGE_DIR}/usr/share/icons/hicolor/512x512/apps"
    cp "${DESKTOP_SRC}" "${STAGE_DIR}/usr/share/applications/qoxy-app.desktop"
    chmod 0644 "${STAGE_DIR}/usr/share/applications/qoxy-app.desktop"
    cp "${ICON_SRC}" "${STAGE_DIR}/usr/share/icons/hicolor/512x512/apps/qoxy-app.png"
    chmod 0644 "${STAGE_DIR}/usr/share/icons/hicolor/512x512/apps/qoxy-app.png"
fi

INSTALLED_SIZE="$(du -sk "${STAGE_DIR}/usr" | awk '{print $1}')"

if [ "${BIN}" = "qoxy" ]; then
    cat <<EOF > "${STAGE_DIR}/DEBIAN/control"
Package: qoxy
Version: ${DEB_VERSION}
Section: net
Priority: optional
Architecture: ${ARCH}
Installed-Size: ${INSTALLED_SIZE}
Maintainer: Qoxy Maintainers <noreply@qoxy.local>
Description: Qoxy OpenAI-compatible proxy CLI and server
 Statically linked Qoxy proxy service and command-line tool.
EOF
else
    cat <<EOF > "${STAGE_DIR}/DEBIAN/control"
Package: qoxy-app
Version: ${DEB_VERSION}
Section: net
Priority: optional
Architecture: ${ARCH}
Installed-Size: ${INSTALLED_SIZE}
Depends: libc6 (>= 2.35), libgcc-s1
Recommends: libgl1, libx11-6 | libwayland-client0
Maintainer: Qoxy Maintainers <noreply@qoxy.local>
Description: Qoxy desktop tray and settings application
 Cross-platform native desktop application for managing Qoxy proxy.
EOF
fi
chmod 0644 "${STAGE_DIR}/DEBIAN/control"

mkdir -p "${OUT_DIR}"
OUT_FILE="${OUT_DIR}/${BIN}_${DEB_VERSION}_${ARCH}.deb"

if dpkg-deb --help 2>&1 | grep -q -- '--root-owner-group'; then
    dpkg-deb --root-owner-group --build "${STAGE_DIR}" "${OUT_FILE}"
else
    dpkg-deb --build "${STAGE_DIR}" "${OUT_FILE}"
fi

printf '==> Created %s\n' "${OUT_FILE}"
