# syntax=docker/dockerfile:1
FROM rust:1.97.1-alpine AS builder

RUN apk add --no-cache \
    build-base \
    musl-dev \
    cmake \
    perl \
    git \
    clang-dev

WORKDIR /src
COPY . .

RUN TARGET="$(rustc -vV | sed -n 's/^host: //p')" && \
    TARGET_UPPER="$(printf '%s' "${TARGET}" | tr 'a-z-' 'A-Z_')" && \
    export BORING_BSSL_RUST_CPPLIB="static:-bundle=stdc++" && \
    export RUSTC_BOOTSTRAP=1 && \
    export CARGO_UNSTABLE_TARGET_APPLIES_TO_HOST=true && \
    export CARGO_TARGET_APPLIES_TO_HOST=false && \
    export CARGO_UNSTABLE_HOST_CONFIG=true && \
    export CARGO_HOST_RUSTFLAGS="-C target-feature=-crt-static" && \
    export "CARGO_TARGET_${TARGET_UPPER}_RUSTFLAGS=-C target-feature=+crt-static" && \
    cargo build --release --target "${TARGET}" --bin qoxy && \
    cp "target/${TARGET}/release/qoxy" /qoxy

FROM busybox:musl

ARG UID=1000
ARG GID=1000

RUN addgroup -g ${GID} qoxy && \
    adduser -D -u ${UID} -G qoxy -s /sbin/nologin qoxy

COPY --from=builder /qoxy /usr/local/bin/qoxy

RUN mkdir -p /etc/qoxy /var/lib/qoxy && chown qoxy:qoxy /etc/qoxy /var/lib/qoxy

USER qoxy
EXPOSE 27680

CMD ["qoxy", "--conf", "/etc/qoxy/qoxy.yaml"]