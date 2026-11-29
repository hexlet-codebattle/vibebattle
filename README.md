# VibeBattle

VibeBattle is the Rust server that runs Python bot matches and produces replays for [Codebattle](https://github.com/hexlet-codebattle/codebattle).

## Development

Run `mise install` to set up Rust, then use `mise run test` and `mise run build`. Run `mise tasks` to see the available commands.

Run `mise run test-container` to build the image and exercise real Python matches inside a test container. Use `CONTAINER_ENGINE=podman` for Podman. Run `mise run start` to start the published image locally.

## Deployment

GitHub Actions publishes [the container image](https://github.com/hexlet-codebattle/vibebattle/pkgs/container/vibebattle) to GHCR for Linux on AMD64 and ARM64. Macs run it through a Linux VM.

The image includes CPython 3.13. Each bot runs as a separate Wasmtime process with bounded memory, CPU time, and turn time. Bots receive game observations and read-only Python libraries. Native extensions, subprocesses, and network access are unavailable. A failed bot forfeits its seat in a ranked match.

```sh
docker run --rm --init --read-only --cap-drop ALL -p 127.0.0.1:4007:4007 \
  -e VIBE_RUNNER_TOKEN \
  ghcr.io/hexlet-codebattle/vibebattle:latest
```

For Kubernetes, run the replicas behind an internal Service and use `GET /health` for readiness. Set a random `VIBE_RUNNER_TOKEN` of at least 32 bytes via a Secret and share it with Codebattle. Start with `VIBE_MATCH_SLOTS=1` per replica. Run as non-root with a read-only root filesystem and set CPU and memory limits for four bots plus the runner.

## License

GNU Affero General Public License v3.0. See [LICENSE](LICENSE).
