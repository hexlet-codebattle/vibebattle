#!/usr/bin/env bash
set -euo pipefail
umask 077
mkdir -p .local

# Local development only: Codebattle's config/dev.exs uses the same token. Deployments set their own.
export VIBE_RUNNER_TOKEN="${VIBE_RUNNER_TOKEN:-vibebattle-local-development-token}"

if [[ "$(uname -s)" == Linux ]]; then
  export VIBE_BOT_IMAGE="${VIBE_BOT_IMAGE:-$(docker image inspect --format '{{index .RepoDigests 0}}' python:3.13-alpine)}"
  exec cargo run --locked --release
fi

case "$(uname -m)" in
  arm64) target=aarch64-unknown-linux-musl ;;
  x86_64) target=x86_64-unknown-linux-musl ;;
  *) echo "Unsupported architecture for the local Linux runner" >&2; exit 1 ;;
esac

host="$(rustc -vV | sed -n 's/^host: //p')"
linker="$(rustc --print sysroot)/lib/rustlib/$host/bin/rust-lld"
rustup target add "$target"
cargo --config "target.$target.linker='$linker'" --config "target.$target.rustflags=['-C', 'linker-flavor=ld.lld']" \
  build --locked --release --target "$target"

worker=vibebattle-local
local_podman() {
  podman --connection "${VIBE_PODMAN_CONNECTION:-podman-machine-default-root}" "$@"
}
# Port publishing is fixed when the worker is created: recreate one made for another port.
if local_podman container exists "$worker" && ! local_podman port "$worker" 4007/tcp >/dev/null 2>&1; then
  echo "Recreating $worker to publish port 4007 (gVisor and the Python image are installed again)"
  local_podman rm -f "$worker" >/dev/null
fi
if ! local_podman container exists "$worker"; then
  local_podman run -d --name "$worker" --privileged --cgroupns=host -p 127.0.0.1:4007:4007 \
    --entrypoint dockerd docker.io/library/docker:29-dind \
    --host=unix:///var/run/docker.sock --storage-driver=vfs --iptables=false --ip6tables=false --bridge=none \
    --cgroup-parent=/vibebattle-local-bots
fi
local_podman start "$worker" >/dev/null
for attempt in {1..30}; do
  if local_podman exec "$worker" docker info >/dev/null 2>&1; then break; fi
  sleep 1
done
if ! local_podman exec "$worker" docker info --format '{{json .Runtimes}}' | jq -e 'has("runsc")' >/dev/null; then
  local_podman exec "$worker" sh -ec '
    apk add --no-cache curl zstd
    mkdir -p /opt/gvisor
    cd /opt/gvisor
    url=https://storage.googleapis.com/gvisor/releases/release/latest/$(uname -m)
    curl -fSsO "$url/gvisor.tar.zstd"
    curl -fSsO "$url/gvisor.tar.zstd.sha512"
    sha512sum -c gvisor.tar.zstd.sha512
    zstd -d -f gvisor.tar.zstd -o gvisor.tar
    tar -xf gvisor.tar
    ./runsc install
    kill -HUP 1
  '
fi
if ! local_podman exec "$worker" docker image inspect python:3.13-alpine >/dev/null 2>&1; then
  local_podman exec "$worker" docker pull python:3.13-alpine
fi
image="${VIBE_BOT_IMAGE:-$(local_podman exec "$worker" docker image inspect --format '{{index .RepoDigests 0}}' python:3.13-alpine)}"
# Replace a runner left from an earlier start: Ctrl+C on a non-TTY `podman exec` only stops the
# client, so the old referee may still hold the port inside the worker. (BusyBox pkill: match the
# command line, anchored so it never matches itself.)
if local_podman exec "$worker" pkill -f "^/usr/local/bin/vibebattle" 2>/dev/null; then
  echo "Stopping the previous VibeBattle runner"
  for attempt in {1..20}; do
    local_podman exec "$worker" pgrep -f "^/usr/local/bin/vibebattle" >/dev/null 2>&1 || break
    sleep 0.25
  done
  local_podman exec "$worker" pkill -9 -f "^/usr/local/bin/vibebattle" 2>/dev/null || true
fi
local_podman cp "target/$target/release/vibebattle" "$worker:/usr/local/bin/vibebattle"
echo "Starting VibeBattle on http://127.0.0.1:4007"
# With a terminal, -t forwards Ctrl+C to the runner itself.
tty=()
[[ -t 0 ]] && tty=(-t)
exec podman --connection "${VIBE_PODMAN_CONNECTION:-podman-machine-default-root}" exec -i ${tty[@]+"${tty[@]}"} \
  -e VIBE_RUNNER_TOKEN -e VIBE_BIND=0.0.0.0:4007 \
  -e "VIBE_BOT_IMAGE=$image" "$worker" /usr/local/bin/vibebattle
