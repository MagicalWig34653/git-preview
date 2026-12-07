# syntax=docker/dockerfile:1

# 1) Build always on the build platform; for a foreign target platform as a cross build.
#    This avoids emulation (QEMU), under which compilers and linkers can crash.
FROM --platform=$BUILDPLATFORM rust:1-trixie AS build
ARG TARGETPLATFORM
ARG BUILDPLATFORM
ENV CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=x86_64-linux-gnu-gcc \
    CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
    CC_x86_64_unknown_linux_gnu=x86_64-linux-gnu-gcc \
    CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc
RUN set -eu; \
    case "$TARGETPLATFORM" in \
      linux/amd64) t=x86_64-unknown-linux-gnu; pkgs="gcc-x86-64-linux-gnu libc6-dev-amd64-cross" ;; \
      linux/arm64) t=aarch64-unknown-linux-gnu; pkgs="gcc-aarch64-linux-gnu libc6-dev-arm64-cross" ;; \
      *) echo "target platform $TARGETPLATFORM not supported" >&2; exit 1 ;; \
    esac; \
    if [ "$TARGETPLATFORM" != "$BUILDPLATFORM" ]; then \
      apt-get update && apt-get install -y --no-install-recommends $pkgs && rm -rf /var/lib/apt/lists/*; \
    fi; \
    rustup target add "$t"; \
    echo "$t" > /rust-target
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    t=$(cat /rust-target) && cargo build --release --locked --target "$t" && \
    cp "target/$t/release/git-preview" /git-preview

# 2) Runtime: Debian slim, no root. One image for both containers: git-preview (needs git) and
#    `web` (PHP-FPM, started by compose with its own entrypoint).
FROM debian:trixie-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends git ca-certificates \
      php-fpm php-curl php-gd php-mbstring php-xml \
 && rm -rf /var/lib/apt/lists/* \
 && ln -s /usr/sbin/php-fpm8.* /usr/local/sbin/php-fpm \
 && useradd --system --uid 10001 --home-dir /data --shell /usr/sbin/nologin preview \
 && mkdir -p /data/stands && chown -R 10001:10001 /data
COPY --from=build /git-preview /usr/local/bin/git-preview
COPY docker/php-fpm.conf /etc/git-preview/php-fpm.conf
ENV LISTEN=0.0.0.0:8080 DATA_DIR=/data
EXPOSE 8080
USER 10001:10001
ENTRYPOINT ["/usr/local/bin/git-preview"]
