#!/usr/bin/env sh
set -eu

usage() {
    cat <<'EOF' >&2
Usage: scripts/package-dmg.sh --binary <path> --version <ver> --arch <arm64|x86_64> --out-dir <dir>
EOF
    exit 2
}

BINARY=""
VERSION=""
ARCH=""
OUT_DIR=""

while [ "$#" -gt 0 ]; do
    case "$1" in
        --binary)
            [ "$#" -ge 2 ] || usage
            BINARY="$2"
            shift 2
            ;;
        --version)
            [ "$#" -ge 2 ] || usage
            VERSION="$2"
            shift 2
            ;;
        --arch)
            [ "$#" -ge 2 ] || usage
            ARCH="$2"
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

[ -n "${BINARY}" ] && [ -n "${VERSION}" ] && [ -n "${ARCH}" ] && [ -n "${OUT_DIR}" ] || usage

case "${ARCH}" in
    arm64|x86_64) ;;
    *)
        printf 'error: --arch must be arm64 or x86_64\n' >&2
        exit 1
        ;;
esac

if [ ! -f "${BINARY}" ]; then
    printf 'error: binary not found: %s\n' "${BINARY}" >&2
    exit 1
fi

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
PLIST_TEMPLATE="${REPO_ROOT}/packaging/macos/Info.plist"
ICON_SRC="${REPO_ROOT}/packaging/macos/AppIcon.icns"

if [ ! -f "${PLIST_TEMPLATE}" ]; then
    printf 'error: Info.plist template not found: %s\n' "${PLIST_TEMPLATE}" >&2
    exit 1
fi

if [ ! -f "${ICON_SRC}" ]; then
    printf 'error: AppIcon.icns not found: %s\n' "${ICON_SRC}" >&2
    exit 1
fi

CLEAN_VERSION="$(printf '%s' "${VERSION}" | sed 's/^v//')"

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "${WORK_DIR}"' EXIT

DMG_STAGE="${WORK_DIR}/dmg"
APP_DIR="${DMG_STAGE}/Qoxy.app"
mkdir -p "${APP_DIR}/Contents/MacOS" "${APP_DIR}/Contents/Resources"

cp "${BINARY}" "${APP_DIR}/Contents/MacOS/qoxy-app"
chmod 0755 "${APP_DIR}/Contents/MacOS/qoxy-app"

cp "${ICON_SRC}" "${APP_DIR}/Contents/Resources/AppIcon.icns"
chmod 0644 "${APP_DIR}/Contents/Resources/AppIcon.icns"

sed "s/__VERSION__/${CLEAN_VERSION}/g" "${PLIST_TEMPLATE}" > "${APP_DIR}/Contents/Info.plist"
chmod 0644 "${APP_DIR}/Contents/Info.plist"

# Ad-hoc sign so Apple Silicon can launch the bundle without Developer ID signing.
codesign --force --deep --sign - "${APP_DIR}"

ln -s /Applications "${DMG_STAGE}/Applications"

mkdir -p "${OUT_DIR}"
OUT_FILE="${OUT_DIR}/qoxy-app-${CLEAN_VERSION}-darwin-${ARCH}.dmg"
rm -f "${OUT_FILE}"

hdiutil create \
    -volname "Qoxy" \
    -srcfolder "${DMG_STAGE}" \
    -ov \
    -format UDZO \
    "${OUT_FILE}"

printf '==> Created %s\n' "${OUT_FILE}"
