#!/usr/bin/env bash
set -euo pipefail

engine="${CONTAINER_ENGINE:-docker}"
image=vibebattle:integration
"$engine" build --target integration-test --tag "$image" .
"$engine" run --rm --read-only --cap-drop ALL --security-opt no-new-privileges --network none "$image"
