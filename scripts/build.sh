#!/usr/bin/env sh
set -eu

usage() {
    cat <<'EOF' >&2
Usage: scripts/build.sh --bin <qoxy|qoxy-app> [--target <triple>] [--out-dir <dir>]

Options:
  --bin <name>       Binary to build: qoxy or qoxy-app (required)
  --target <triple>  Rust target triple (defaults to rustc host triple)
  --out-dir <dir>    Copy built binary into <dir>/<bin>
EOF
    exit 2
}

BIN=""
TARGET=""
OUT_DIR=""

while [ "$#" -gt 0 ]; do
    case "$1" in
        --bin)
            [ "$#" -ge 2 ] || usage
            BIN="$2"
            shift 2
            ;;
        --target)
            [ "$#" -ge 2 ] || usage
            TARGET="$2"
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

case "${BIN}" in
    qoxy|qoxy-app) ;;
    *)
        printf 'error: --bin must be qoxy or qoxy-app\n' >&2
        usage
        ;;
esac

if [ -z "${TARGET}" ]; then
    TARGET="$(rustc -vV | sed -n 's/^host: //p')"
fi

if [ -z "${TARGET}" ]; then
    printf 'error: failed to detect rustc host target\n' >&2
    exit 1
fi

TARGET_UPPER="$(printf '%s' "${TARGET}" | tr 'a-z-' 'A-Z_')"

case "${BIN}:${TARGET}" in
    qoxy:*-unknown-linux-musl)
        export BORING_BSSL_RUST_CPPLIB="static:-bundle=stdc++"
        export RUSTC_BOOTSTRAP=1
        export CARGO_UNSTABLE_TARGET_APPLIES_TO_HOST=true
        export CARGO_TARGET_APPLIES_TO_HOST=false
        export CARGO_UNSTABLE_HOST_CONFIG=true
        export CARGO_HOST_RUSTFLAGS="-C target-feature=-crt-static"
        export "CARGO_TARGET_${TARGET_UPPER}_RUSTFLAGS=-C target-feature=+crt-static -C strip=symbols"
        ;;
    qoxy-app:*-unknown-linux-musl)
        printf 'error: qoxy-app cannot use static musl target (%s) because Linux GUI/OpenGL requires dlopen; use *-unknown-linux-gnu\n' "${TARGET}" >&2
        exit 1
        ;;
    *:*-unknown-linux-gnu)
        export BORING_BSSL_RUST_CPPLIB="static:-bundle=stdc++"
        export "CARGO_TARGET_${TARGET_UPPER}_RUSTFLAGS=-C link-arg=-static-libgcc -C strip=symbols"
        ;;
    *:*-apple-darwin)
        export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-11.0}"
        export "CARGO_TARGET_${TARGET_UPPER}_RUSTFLAGS=-C strip=symbols"
        ;;
    *)
        printf 'error: unsupported target for build.sh: %s\n' "${TARGET}" >&2
        exit 1
        ;;
esac

printf '==> Building %s for %s\n' "${BIN}" "${TARGET}"
cargo build --release --locked --target "${TARGET}" --bin "${BIN}"

TARGET_DIR="${CARGO_TARGET_DIR:-target}"
BINARY="${TARGET_DIR}/${TARGET}/release/${BIN}"

if [ ! -f "${BINARY}" ]; then
    printf 'error: expected binary not found: %s\n' "${BINARY}" >&2
    exit 1
fi

verify_linux_musl_static() {
    bin_path="$1"
    if command -v readelf >/dev/null 2>&1; then
        if readelf -l "${bin_path}" | grep -q 'INTERP'; then
            printf 'error: expected fully static musl binary, but INTERP segment found:\n' >&2
            readelf -l "${bin_path}" | grep 'INTERP' >&2
            exit 1
        fi
        needed="$(readelf -d "${bin_path}" 2>/dev/null | grep '(NEEDED)' || true)"
        if [ -n "${needed}" ]; then
            printf 'error: expected fully static musl binary, but NEEDED entries found:\n%s\n' "${needed}" >&2
            exit 1
        fi
        printf '==> Linkage check passed: %s is statically linked (no INTERP / no NEEDED)\n' "${bin_path}"
        return
    fi

    if command -v ldd >/dev/null 2>&1; then
        ldd_out="$(ldd "${bin_path}" 2>&1 || true)"
        case "${ldd_out}" in
            *"not a dynamic executable"*|*"statically linked"*)
                printf '==> Linkage check passed: %s (%s)\n' "${bin_path}" "${ldd_out}"
                return
                ;;
            *)
                printf 'error: expected statically linked binary, ldd reported:\n%s\n' "${ldd_out}" >&2
                exit 1
                ;;
        esac
    fi

    printf 'warning: neither readelf nor ldd available; skipping static linkage check\n' >&2
}

verify_linux_gnu_linkage() {
    bin_path="$1"
    if ! command -v readelf >/dev/null 2>&1; then
        printf 'warning: readelf not available; skipping linkage check\n' >&2
        return
    fi

    needed="$(readelf -d "${bin_path}" | grep '(NEEDED)' || true)"
    printf '==> Dynamic dependencies for %s:\n%s\n' "${bin_path}" "${needed}"

    forbidden="$(printf '%s\n' "${needed}" | grep -E 'libstdc\+\+\.so|libgcc_s\.so|libssl\.so|libcrypto\.so' || true)"
    if [ -n "${forbidden}" ]; then
        printf 'error: forbidden dynamic library linked:\n%s\n' "${forbidden}" >&2
        exit 1
    fi
}

verify_macos_linkage() {
    bin_path="$1"
    deps="$(otool -L "${bin_path}" | tail -n +2 | awk '{print $1}')"
    printf '==> Dynamic dependencies for %s:\n%s\n' "${bin_path}" "${deps}"

    bad_deps="$(printf '%s\n' "${deps}" | grep -vE '^(/usr/lib/|/System/Library/)' || true)"
    if [ -n "${bad_deps}" ]; then
        printf 'error: non-system dynamic library linked:\n%s\n' "${bad_deps}" >&2
        exit 1
    fi
}

case "${TARGET}" in
    *-unknown-linux-musl)
        verify_linux_musl_static "${BINARY}"
        ;;
    *-unknown-linux-gnu)
        verify_linux_gnu_linkage "${BINARY}"
        ;;
    *-apple-darwin)
        verify_macos_linkage "${BINARY}"
        ;;
esac

if [ -n "${OUT_DIR}" ]; then
    mkdir -p "${OUT_DIR}"
    cp "${BINARY}" "${OUT_DIR}/${BIN}"
    chmod 0755 "${OUT_DIR}/${BIN}"
    printf '==> Copied binary to %s/%s\n' "${OUT_DIR}" "${BIN}"
fi
