#!/usr/bin/env bash
set -euo pipefail

export VIBE_RUNNER_TOKEN="${VIBE_RUNNER_TOKEN:-vibebattle-local-development-token}"
exec "${CONTAINER_ENGINE:-docker}" run --rm --init --read-only --cap-drop ALL \
  --security-opt no-new-privileges -p 127.0.0.1:4007:4007 \
  -e VIBE_RUNNER_TOKEN "${VIBE_IMAGE:-ghcr.io/hexlet-codebattle/vibebattle:latest}"
