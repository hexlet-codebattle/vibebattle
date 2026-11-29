#!/usr/bin/env bash
set -euo pipefail

if (( $# > 4 )); then
  echo "Usage: mise run match -- [seat1.py [seat2.py [seat3.py [seat4.py]]]]" >&2
  exit 2
fi

token="${VIBE_RUNNER_TOKEN:-vibebattle-local-development-token}"
url="${VIBE_RUNNER_URL:-http://127.0.0.1:4007}/internal/v1/matches"
id="$(date +%s)$RANDOM$RANDOM"
seed="${VIBE_MATCH_SEED:-72491}"
game="${VIBE_GAME:-depot_dash}"
case "$game" in
  depot_dash) engine=depot-dash-v1; sample=samples/depot_dash.py; strategies=(collector banker bonus value) ;;
  snakes) engine=snakes-v1; sample=samples/snakes.py; strategies=(greedy hunter cautious greedy) ;;
  *) echo "Unknown VIBE_GAME: $game (use depot_dash or snakes)" >&2; exit 2 ;;
esac
seats=()
for i in 1 2 3 4; do
  if (( i <= $# )); then
    source="$(cat "${!i}")"
  else
    source="$(sed "s/^STRATEGY = .*/STRATEGY = \"${strategies[i-1]}\"/" "$sample")"
  fi
  seats+=("$(jq -cn --argjson seat "$i" --arg source "$source" \
    '{seat:$seat, kind:"submission", submission_id:($seat|tostring), language:"python", source_code:$source}')")
done

spec="$(jq -cn --arg seed "$seed" --arg game "$game" --arg engine "$engine" --argjson seats "$(printf '%s\n' "${seats[@]}" | jq -s .)" '{
  task:{id:"1", version:1}, game:{name:$game, rules_version:1, engine_version:$engine},
  mode:"ranked", scenario:{key:"ranked", seed:$seed, max_turns:60},
  runner_profile:"python-isolated-v1", seats:$seats,
  limits:{max_source_lines:1024, max_source_bytes:65536, guest_memory_bytes:67108864,
    cpu_vcpus:1, cpu_budget_ms:3000, startup_wall_ms:3000, turn_wall_ms:150, match_wall_ms:20000,
    scratch_bytes:8388608, observation_bytes:16384, action_bytes:1024, diagnostics_bytes:16384}
}')"

request() { curl --fail-with-body --silent --show-error --max-time 60 -H "Authorization: Bearer $token" "$@"; }
# One request: the runner plays the match and answers with the result and the recording.
outcome="$(request -X POST -H 'Content-Type: application/json' --data "$spec" "$url/$id")"
case "$(jq -r .status <<< "$outcome")" in
  completed)
    mkdir -p .local/matches
    recording=".local/matches/$game-$id.vibe"
    jq -r '.recording.data' <<< "$outcome" | base64 --decode > "$recording"
    jq '.result | {turns_played, placements, faults}' <<< "$outcome"
    printf 'Replay saved to %s\n' "$recording"
    jq -e '.result.faults | length == 0' <<< "$outcome" >/dev/null ;;
  *) jq 'del(.recording.data)' <<< "$outcome" >&2; exit 1 ;;
esac
