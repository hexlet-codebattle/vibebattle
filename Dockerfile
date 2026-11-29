FROM --platform=$BUILDPLATFORM rust:1.100.0-alpine AS build
ARG TARGETARCH
WORKDIR /build
RUN apk add --no-cache musl-dev
COPY Cargo.toml Cargo.lock bot_wrapper.py ./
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

FROM --platform=$BUILDPLATFORM debian:trixie-slim AS python-sandbox
ARG TARGETARCH
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl unzip xz-utils
RUN set -eu; \
    fetch_wasmtime() { \
        case "$1" in \
            x86_64) hash=a18020674fac4107f329bc9ed720ea9c88e4b30a61e8a527787bcce051123d32 ;; \
            aarch64) hash=a263f34aefad1b24ba4d9ca635ddfea415f4acfe3f3f1bb6d4525c34fc6a7397 ;; \
            *) echo "Unsupported architecture: $1" >&2; exit 1 ;; \
        esac; \
        asset="wasmtime-v51.0.0-$1-linux"; \
        curl -fsSLo /tmp/wasmtime.tar.xz "https://github.com/bytecodealliance/wasmtime/releases/download/v51.0.0/$asset.tar.xz"; \
        echo "$hash  /tmp/wasmtime.tar.xz" | sha256sum -c -; \
        mkdir -p "$2"; \
        tar -xJf /tmp/wasmtime.tar.xz -C "$2" --strip-components=1 "$asset/wasmtime" "$asset/LICENSE"; \
    }; \
    case "$TARGETARCH" in \
        amd64) target=x86_64 ;; \
        arm64) target=aarch64 ;; \
        *) echo "Unsupported architecture: $TARGETARCH" >&2; exit 1 ;; \
    esac; \
    fetch_wasmtime "$target" /runtime; \
    compiler=/runtime/wasmtime; \
    if [ "$(uname -m)" != "$target" ]; then \
        fetch_wasmtime "$(uname -m)" /compiler; \
        compiler=/compiler/wasmtime; \
    fi; \
    curl -fsSLo /tmp/python.zip https://github.com/brettcannon/cpython-wasi-build/releases/download/v3.13.15/python-3.13.15-wasi_sdk-24.zip; \
    echo '67e1c32a85d5e0600c0939f5fd4023ca0127f1a9e81f5499697467bda67af78d  /tmp/python.zip' | sha256sum -c -; \
    unzip -q /tmp/python.zip -d /python; \
    "$compiler" compile --target "$target-unknown-linux-gnu" -C cache=n -o /python.cwasm /python/python.wasm; \
    rm /python/python.wasm

FROM debian:trixie-slim AS runner
RUN test -x /usr/bin/prlimit
COPY --from=build /vibebattle /usr/local/bin/vibebattle
COPY --from=python-sandbox /runtime/wasmtime /usr/local/bin/wasmtime
COPY --from=python-sandbox /runtime/LICENSE /usr/share/doc/wasmtime/LICENSE
COPY --from=python-sandbox /python /opt/vibebattle/python
COPY --from=python-sandbox /python.cwasm /opt/vibebattle/python.cwasm
COPY LICENSE /usr/share/doc/vibebattle/LICENSE
USER 65532:65532
RUN vibebattle --check-sandbox \
    && vibebattle --simulate snakes 42 /tmp/smoke.vibe \
    && test -s /tmp/smoke.vibe \
    && rm /tmp/smoke.vibe /tmp/smoke.vibe.json
ENV VIBE_BIND=0.0.0.0:4007
EXPOSE 4007
ENTRYPOINT ["/usr/local/bin/vibebattle"]
CMD []

FROM runner AS integration-test
USER root
RUN apt-get update && apt-get install -y --no-install-recommends python3 \
    && rm -rf /var/lib/apt/lists/*
COPY tests/container.py /tests/container.py
COPY samples/depot_dash.py /tests/depot_dash.py
USER 65532:65532
ENTRYPOINT ["/usr/bin/python3", "/tests/container.py"]
CMD []

FROM runner AS release
