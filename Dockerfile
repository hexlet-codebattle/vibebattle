FROM rust:1.100.0-alpine AS build
WORKDIR /build
RUN apk add --no-cache musl-dev
COPY Cargo.toml Cargo.lock bot_wrapper.py sandbox-seccomp.json ./
COPY src ./src
RUN cargo build --locked --release \
    && ./target/release/vibebattle --simulate snakes 42 /tmp/smoke.vibe \
    && test -s /tmp/smoke.vibe

FROM docker:29-cli
COPY --from=build /build/target/release/vibebattle /usr/local/bin/vibebattle
ENV VIBE_BIND=0.0.0.0:4007
EXPOSE 4007
ENTRYPOINT ["/usr/local/bin/vibebattle"]
CMD []
