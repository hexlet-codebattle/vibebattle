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

TOKEN = "integration-test-token-kept-out-of-python"
URL = "http://127.0.0.1:4007"
MATCH = "/internal/v1/matches/"
REPLAY = "/internal/v1/timeline/decode"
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

SOURCES = [
    ISOLATED,
    'def decide(observation):\n    return {"move": "east"}',
    'def decide(observation):\n    return {"move": "south"}',
    'def decide(observation):\n    return {"move": "north"}',
]


def request(path, payload=None):
    req = urllib.request.Request(
        URL + path,
        data=payload,
        headers={"Authorization": f"Bearer {TOKEN}", "Content-Type": "application/json"},
    )
    with urllib.request.urlopen(req, timeout=22) as response:
        data = response.read()
        return json.loads(data) if data else None


def match(match_id, sources, *, sandbox=False):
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
        "game": {"name": "depot_dash", "rules_version": 1, "engine_version": "depot-dash-v1"},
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


def verify_replay(outcome):
    result = outcome["result"]
    recording = outcome["recording"]
    data = base64.b64decode(recording["data"], validate=True)
    assert len(data) == recording["size_bytes"], outcome
    assert hashlib.sha256(data).hexdigest() == recording["sha256"], outcome
    replay = request(REPLAY, data)
    assert replay["placements"] == result["placements"], (outcome, replay)
    assert sorted(placement["seat"] for placement in result["placements"]) == [1, 2, 3, 4]


def verify_good(outcome):
    assert outcome["status"] == "completed", outcome
    assert outcome["result"]["faults"] == [], outcome
    assert outcome["result"]["turns_played"] == 60, outcome
    verify_replay(outcome)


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
    verify_replay(failures)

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
