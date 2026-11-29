"""Exercise real Python submissions over the HTTP API inside the runner container."""

import base64
import hashlib
import json
import os
import subprocess
import time
import urllib.error
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

TOKEN = "integration-test-token-kept-out-of-python"
URL = "http://127.0.0.1:4007"
MATCH = "/internal/v1/matches/"
REPLAY = "/internal/v1/timeline/decode"
GAMES = {"depot_dash": ("depot-dash-v1", 1), "snakes": ("snakes-v1", 2)}
LIMITS = {
    "max_source_lines": 100,
    "max_source_bytes": 65536,
    "guest_memory_bytes": 64 * 1024 * 1024,
    "cpu_vcpus": 1,
    "cpu_budget_ms": 3000,
    "startup_wall_ms": 3000,
    "turn_wall_ms": 200,
    "match_wall_ms": 18000,
    "scratch_bytes": 1024,
    "observation_bytes": 16384,
    "action_bytes": 1024,
    "diagnostics_bytes": 1024,
}

ISOLATED = """
import os
assert "VIBE_RUNNER_TOKEN" not in os.environ
try:
    import socket
    with socket.socket():
        pass
except (ImportError, OSError):
    pass
else:
    raise AssertionError("guest sockets are available")
for path, mode in [
    ("/etc/passwd", "r"),
    ("/proc/self/environ", "r"),
    ("/python/isolation-probe", "w"),
]:
    try:
        open(path, mode)
    except OSError:
        pass
    else:
        raise AssertionError(path)
try:
    bytearray(128 * 1024 * 1024)
except MemoryError:
    pass
else:
    raise AssertionError("guest memory limit not enforced")

def decide(observation):
    return {"move": "wait"}
"""

def constant_move(move):
    return f'def decide(observation):\n    return {{"move": {move!r}}}'


SOURCES = [ISOLATED, *map(constant_move, ("east", "south", "north"))]


def request(path, payload=None):
    req = urllib.request.Request(
        URL + path,
        data=payload,
        headers={"Authorization": f"Bearer {TOKEN}", "Content-Type": "application/json"},
    )
    with urllib.request.urlopen(req, timeout=22) as response:
        data = response.read()
        return json.loads(data) if data else None


def match(match_id, sources, *, game="depot_dash", sandbox=False):
    seats = [
        {
            "seat": i,
            "kind": "submission",
            "submission_id": str(i),
            "language": "python",
            "source_code": source,
        }
        for i, source in enumerate(sources, 1)
    ]
    if sandbox:
        seats.extend(
            {"seat": i, "kind": "builtin", "bot_id": "collector-v1"}
            for i in range(2, 5)
        )
    spec = {
        "task": {"id": "1", "version": 1},
        "mode": "sandbox" if sandbox else "ranked",
        "game": {"name": game, "rules_version": 1, "engine_version": GAMES[game][0]},
        "scenario": {
            "key": "sandbox_reference" if sandbox else "ranked",
            "seed": "42",
            "max_turns": 60,
        },
        "runner_profile": "python-isolated-v1",
        "seats": seats,
        "limits": LIMITS,
    }
    return request(MATCH + str(match_id), json.dumps(spec).encode())


def verify_replay(outcome, game):
    result = outcome["result"]
    recording = outcome["recording"]
    data = base64.b64decode(recording["data"], validate=True)
    engine, version = GAMES[game]
    assert recording["format_version"] == version, outcome
    assert len(data) == recording["size_bytes"], outcome
    assert hashlib.sha256(data).hexdigest() == recording["sha256"], outcome
    replay = request(REPLAY, data)
    assert (replay["game"], replay["engine"]) == (game, engine), replay
    assert replay["turns"] == result["turns_played"], replay
    assert replay["placements"] == result["placements"], (outcome, replay)
    assert sorted(placement["seat"] for placement in result["placements"]) == [1, 2, 3, 4]
    return replay


def verify_good(outcome, *, game="depot_dash", turns=60):
    assert outcome["status"] == "completed", outcome
    assert outcome["result"]["faults"] == [], outcome
    assert outcome["result"]["turns_played"] == turns, outcome
    return verify_replay(outcome, game)


def verify_depot_dash():
    template = Path(__file__).with_name("depot_dash.py").read_text(encoding="utf-8")
    sources = [
        template + f"\nSTRATEGY = {name!r}\n"
        for name in ("collector", "banker", "bonus", "value")
    ]
    first = match(6, sources)
    second = match(7, sources[1:] + sources[:1])
    for outcome, winner in ((first, 3), (second, 4)):
        replay = verify_good(outcome)
        placements = replay["placements"]
        assert [seat["seat"] for seat in placements if seat["place"] == 1] == [winner], placements
        assert placements[0]["score"] > 0, placements
        print(f"Depot Dash match {outcome['match_id']}: {placements}")
    assert first["recording"]["sha256"] != second["recording"]["sha256"], (first, second)


def verify_snakes():
    for match_id, survivor, moves in (
        (8, 1, ("stay", "north", "south", "east")),
        (9, 2, ("north", "stay", "south", "east")),
    ):
        outcome = match(match_id, list(map(constant_move, moves)), game="snakes")
        replay = verify_good(outcome, game="snakes", turns=16)
        placements = replay["placements"]
        assert placements[0]["place"] == 1, placements
        assert [seat["seat"] for seat in placements if seat["alive"]] == [survivor], placements
        snakes = replay["frames"][-1]["snakes"]
        assert all(snake["death"]["cause"] == "wall" for snake in snakes if not snake["alive"]), snakes
        print(f"Snake Arena match {match_id}: seat {survivor} won after {replay['turns']} turns")


def run():
    with ThreadPoolExecutor(max_workers=2) as pool:
        first, second = list(pool.map(lambda match_id: match(match_id, SOURCES), [1, 1]))
    for outcome in (first, second):
        verify_good(outcome)
    assert first["result"] == second["result"], (first, second)
    assert first["recording"] == second["recording"], (first, second)

    failures = match(
        3,
        [
            "def decide(observation):\n    while True: pass",
            'def decide(observation):\n    raise ValueError("bot failed")',
            'def decide(observation):\n    return {"move": "x" * 4000}',
            SOURCES[2],
        ],
    )
    assert failures["status"] == "completed", failures
    assert failures["result"]["turns_played"] == 60, failures
    assert failures["result"]["placements"][0]["seat"] == 4, failures
    assert failures["result"]["faults"] == [
        {"seat": 1, "turn": 1, "code": "timeout"},
        {"seat": 2, "turn": 1, "code": "bot_error"},
        {"seat": 3, "turn": 1, "code": "output_limit"},
    ], failures
    verify_replay(failures, "depot_dash")

    rejected = match(4, ["def decide(\n"], sandbox=True)
    assert rejected["status"] == "rejected", rejected
    assert rejected["recording"] is None, rejected
    assert rejected["validation"] == {
        "status": "failed", "code": "syntax_error", "line": 1
    }, rejected

    rejected = match(5, ["while True: pass"], sandbox=True)
    assert rejected["status"] == "rejected", rejected
    assert rejected["validation"]["code"] == "timeout", rejected
    verify_good(match(3, SOURCES))
    verify_depot_dash()
    verify_snakes()
    assert request("/health") is None
    print("Container integration passed")


if __name__ == "__main__":
    with subprocess.Popen(
        ["/usr/local/bin/vibebattle"],
        env={**os.environ, "VIBE_RUNNER_TOKEN": TOKEN, "VIBE_MATCH_SLOTS": "2"},
    ) as server:
        try:
            end = time.monotonic() + 10
            while True:
                try:
                    request("/health")
                    break
                except urllib.error.URLError:
                    if server.poll() is not None or time.monotonic() >= end:
                        raise
                    time.sleep(0.05)
            run()
        finally:
            server.terminate()
            try:
                server.wait(timeout=5)
            except subprocess.TimeoutExpired:
                server.kill()
