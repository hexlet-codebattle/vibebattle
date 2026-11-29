# VibeBattle

Rust referee and sandbox supervisor for Codebattle Vibe Tournaments. The application API is in the Codebattle repository under `docs/vibe-tournaments-plan.md`.

## Build

```sh
mise install
mise exec -- rustup component add rustfmt clippy
mise run fmt-check
mise run lint
mise run test
mise run build
```

GitHub Actions also runs `mise run wasm-build` to compile the browser replay decoder.

## Games

| Name | Engine | Rules |
| --- | --- | --- |
| `snakes` | `snakes-v1` | Snake Arena, `src/snakes.rs`. Four snakes on a 20×14 board move at the same time for up to 60 turns. Bots return `{"move": "north" \| "south" \| "west" \| "east" \| "straight"}`; a reverse counts as straight. Apples grow a snake by 1, a golden apple every 15 turns by 3. A snake dies leaving the board, hitting any body, or in a head-on collision with a snake at least as long. The match ends at the turn limit or when one snake is left. Living snakes rank first, then by length; dead snakes by how long they survived. Reference bots: `apple-chaser-v1`, `space-keeper-v1`, `hunter-v1`. |
| `depot_dash` | `depot-dash-v1` | Depot Dash, `src/depot_dash.rs`. Couriers collect coins and bank them at depots. |

`GET /internal/v1/games` lists these games with their engine, rules version, built-in bots, actions and turn limits. Matches take three modes: `sandbox` (one submission against built-in bots, a full 60-turn game) and `ranked` (submissions, topped up with built-in bots, 60 turns) are the tournament contracts; `exhibition` (scenario key `exhibition`) takes any mix of submissions and built-in bots, even built-ins only, for 1 to 60 turns. Every completed match returns a `.vibe` recording, and `POST /internal/v1/timeline/decode` turns any recording into frames for visualization.

Recordings: format 1 is Depot Dash (unchanged), format 2 adds a game byte (see `src/lib.rs`). The same Rust rules run in the referee and, compiled to WASM, in the browser replay.

## Snake Arena quick preview (no sandboxes)

Built-in bots on all four seats, natively, in a second:

```sh
mise run simulate -- snakes 42 .local/matches/snakes-42.vibe
```

It prints placements and writes the recording plus `snakes-42.vibe.json`. To watch a simulated match in the browser, let the adjacent Codebattle checkout simulate and import it in one step (it prints the replay URL):

```sh
cd ~/Projects/codebattle
make db-migrate
make vibe-replay              # Snake Arena, seed 42
make vibe-replay SEED=7       # another board
```

## Play a sandboxed match locally

Real Python bots in gVisor sandboxes, as in production. Start the runner, then play Snake Arena (or Depot Dash) with four example bots:

```sh
mise -C ~/Projects/vibebattle run start
mise -C ~/Projects/vibebattle run match-snakes
mise -C ~/Projects/vibebattle run match
```

`match-snakes` uses `samples/snakes.py` with four strategies. Pass up to four of your own files to take seats: `mise run match-snakes -- my_bot.py`.

## Play Depot Dash locally

From any directory, start the server in one terminal and run the four-bot match from another:

```sh
mise -C ~/Projects/vibebattle run start
mise -C ~/Projects/vibebattle run match
```

On macOS, start your Podman machine first and install `jq`. The start task uses the VM's rootful connection to run a dedicated Linux Docker daemon with gVisor. Docker's control socket stays inside that worker. The referee publishes port 4007 on host loopback and uses the fixed local token `vibebattle-local-development-token`, which Codebattle's development config also uses; set `VIBE_RUNNER_TOKEN` to override it. Use `VIBE_PODMAN_CONNECTION` if your rootful connection has a different name. On Linux, install Docker with the `runsc` runtime and pre-pull `python:3.13-alpine`. The task pins the container image to the locally pulled digest.

Each of four separate Python bots plays up to 60 simultaneous turns. Collect coins and bank them at a depot. The rotating bonus depot rewards arriving before its bonus expires or runs out. The example match tries collecting, early banking, bonus hunting and value-based coin selection. Supply one to four Python files as positional arguments to take those seats:

```sh
mise run match -- samples/depot_dash.py
```

The command prints placements and downloads a replay under `.local/matches`. Use `VIBE_MATCH_SEED` to change the board seed.

For the browser and MCP flow, use the adjacent Codebattle checkout:

```sh
cd ~/Projects/codebattle
make vibe-demo   # once: creates the demo tournaments
make server      # or start the server your usual way
```

Open [http://localhost:4000/vibebattle](http://localhost:4000/vibebattle). In development Codebattle connects to the runner at `http://host.containers.internal:4007` with the local token; override `VIBE_RUNNER_URL` or `VIBE_RUNNER_TOKEN` if yours differ. The local server lets newly created development accounts consent to write scopes.

## Deploy

### Container image

GitHub Actions publishes `ghcr.io/hexlet-codebattle/vibebattle` after CI passes on `main`. Each build has a `sha-<full-commit-sha>` tag and updates `latest`. Docker selects the `linux/amd64` or `linux/arm64` variant for the host. On macOS, Docker or Podman runs the image in a Linux VM.

To run a built-in match from the image:

```sh
docker run --rm ghcr.io/hexlet-codebattle/vibebattle:latest --simulate snakes 42 /tmp/match.vibe
```

For a sandbox worker, configure gVisor on the dedicated Docker daemon and pre-pull the digest-pinned `VIBE_BOT_IMAGE` there. Set `VIBE_RUNNER_TOKEN` and `VIBE_BOT_IMAGE` in the shell before starting the runner:

```sh
docker run --rm --init --name vibebattle -p 127.0.0.1:4007:4007 \
  -v /var/run/docker.sock:/var/run/docker.sock \
  -e VIBE_RUNNER_TOKEN -e VIBE_BOT_IMAGE \
  ghcr.io/hexlet-codebattle/vibebattle:latest
```

The container's watchdog processes stop when the container exits. For public submissions, keep the worker fenced until a restarted runner finishes sandbox cleanup and becomes healthy.

### Worker requirements

The executable requires Linux and Docker with a configured gVisor `runsc` runtime for execution. Use a dedicated worker host and one coordinator per Docker daemon. The coordinator uses Docker's control socket, so it belongs outside the web application and all bot containers. Bot sandboxes use a pinned Python image, disabled networking, a read-only root, no capabilities, restricted syscalls, memory and CPU limits, and a host watchdog. The watchdog process needs a service manager that preserves it when the referee process exits unexpectedly. Reconcile or fence a worker that cannot confirm cleanup before scheduling more work there.

Set `VIBE_RUNNER_TOKEN` to a random secret of at least 32 bytes, `VIBE_BOT_IMAGE` to a locally available Python image **by digest**. The runner is stateless: no data directory, no database. `POST /internal/v1/matches/{id}` plays the match and answers with the result and the base64 `.vibe` recording; Codebattle stores both. A dropped request is retried by playing the match again. The server listens on `127.0.0.1:4007` by default. Put it behind an internal TLS proxy that requires the Codebattle client identity before connecting from another host. Use the same token and `VIBE_RUNNER_URL` in Codebattle. Apply the Vibe migration before enabling the workers. A `429` (all slots busy) leaves scheduling to Oban.

For wasm replay assets, build the browser decoder with the wasm-bindgen CLI version from `Cargo.lock`:

```sh
rustup target add wasm32-unknown-unknown
cargo rustc --locked --release --lib --crate-type cdylib --target wasm32-unknown-unknown
wasm-bindgen --target web --no-typescript --out-dir target/viewer \
  target/wasm32-unknown-unknown/release/vibebattle.wasm
```

Or run `mise run wasm`. Publish the generated JavaScript and WASM under Codebattle's `static/vibe/<engine>` (`snakes-v1`, `depot-dash-v1`). The viewer can also request a timeline decoded on the server.

Verify four real bots, network isolation, CPU and wall-clock termination, restart cleanup and latency on the actual gVisor worker before accepting public submissions.
