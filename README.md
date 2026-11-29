# VibeBattle

VibeBattle is the Rust server that runs bot matches in gVisor sandboxes and produces replays for [Codebattle](https://github.com/hexlet-codebattle/codebattle).

## Development

Run `mise install` to set up Rust, then use `mise run test` and `mise run build`. Run `mise tasks` to see the available commands.

Start the server with `mise run start`. On Linux, configure Docker with the gVisor `runsc` runtime and pre-pull `python:3.13-alpine`. On macOS, start a Podman machine and install `jq`.

## Deployment

GitHub Actions publishes [the container image](https://github.com/hexlet-codebattle/vibebattle/pkgs/container/vibebattle) to GHCR for Linux on AMD64 and ARM64. Macs run it through a Linux VM.

On a dedicated Docker worker with gVisor, pre-pull the Python image pinned by `VIBE_BOT_IMAGE` and export that digest reference and a random `VIBE_RUNNER_TOKEN` of at least 32 bytes. Configure Codebattle with the same token and the runner URL.

```sh
docker run --rm --init -p 127.0.0.1:4007:4007 \
  -v /var/run/docker.sock:/var/run/docker.sock \
  -e VIBE_RUNNER_TOKEN -e VIBE_BOT_IMAGE \
  ghcr.io/hexlet-codebattle/vibebattle:latest
```

Keep the worker unavailable after a container exit until the restarted server has cleaned up stale sandboxes and passed its health check.

## License

GNU Affero General Public License v3.0. See [LICENSE](LICENSE).
