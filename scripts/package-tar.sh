#!/usr/bin/env sh
set -eu

usage() {
    cat <<'EOF' >&2
Usage: scripts/package-tar.sh --binary <path> --name <archive-base> --out-dir <dir>
EOF
    exit 2
}

BINARY=""
NAME=""
OUT_DIR=""

while [ "$#" -gt 0 ]; do
    case "$1" in
        --binary)
            [ "$#" -ge 2 ] || usage
            BINARY="$2"
            shift 2
            ;;
        --name)
            [ "$#" -ge 2 ] || usage
            NAME="$2"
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

[ -n "${BINARY}" ] && [ -n "${NAME}" ] && [ -n "${OUT_DIR}" ] || usage

if [ ! -f "${BINARY}" ]; then
    printf 'error: binary not found: %s\n' "${BINARY}" >&2
    exit 1
fi

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "${WORK_DIR}"' EXIT

BIN_NAME="$(basename "${BINARY}")"
cp "${BINARY}" "${WORK_DIR}/${BIN_NAME}"
chmod 0755 "${WORK_DIR}/${BIN_NAME}"

mkdir -p "${OUT_DIR}"
OUT_FILE="${OUT_DIR}/${NAME}.tar.gz"
tar -czf "${OUT_FILE}" -C "${WORK_DIR}" "${BIN_NAME}"

printf '==> Created %s\n' "${OUT_FILE}"
