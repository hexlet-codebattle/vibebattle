FROM --platform=$BUILDPLATFORM rust:1.100.0-alpine AS build
ARG TARGETARCH
WORKDIR /build
RUN apk add --no-cache musl-dev
COPY Cargo.toml Cargo.lock bot_wrapper.py sandbox-seccomp.json ./
COPY src ./src
RUN set -eu; \
    case "$TARGETARCH" in \
        amd64) target=x86_64-unknown-linux-musl ;; \
        arm64) target=aarch64-unknown-linux-musl ;; \
        *) echo "Unsupported architecture: $TARGETARCH" >&2; exit 1 ;; \
    esac; \
    host="$(rustc --print host-tuple)"; \
    set --; \
    if [ "$host" != "$target" ]; then \
        rustup target add "$target"; \
        linker="$(rustc --print sysroot)/lib/rustlib/$host/bin/rust-lld"; \
        set -- --config "target.$target.linker='$linker'" \
               --config "target.$target.rustflags=['-C', 'linker-flavor=ld.lld']"; \
    fi; \
    cargo "$@" build --locked --release --target "$target"; \
    cp "target/$target/release/vibebattle" /vibebattle

FROM docker:29-cli
COPY --from=build /vibebattle /usr/local/bin/vibebattle
COPY LICENSE /usr/share/doc/vibebattle/LICENSE
RUN vibebattle --simulate snakes 42 /tmp/smoke.vibe \
    && test -s /tmp/smoke.vibe \
    && rm /tmp/smoke.vibe /tmp/smoke.vibe.json
ENV VIBE_BIND=0.0.0.0:4007
EXPOSE 4007
ENTRYPOINT ["/usr/local/bin/vibebattle"]
CMD []
