"""Snake Arena starter bot. See README for the match command.

Each turn return {"move": "north" | "south" | "west" | "east" | "straight" | "stay"}.
All four snakes move at the same time. Leaving the board, hitting a body or losing a
head-on collision to a snake at least as long kills you. Apples grow you (golden ones by 3).
After 60 turns, living snakes rank first, then by length.
"""

STRATEGY = "greedy"

MOVES = {"north": (0, -1), "south": (0, 1), "west": (-1, 0), "east": (1, 0)}
OPPOSITE = {"north": "south", "south": "north", "west": "east", "east": "west"}


def decide(observation):
    width, height = observation["width"], observation["height"]
    you = observation["you"]
    head = tuple(you["body"][0])
    rivals = [s for s in observation["snakes"] if s["alive"] and s["seat"] != you["seat"]]

    # Cells that will still be occupied next turn (tails of non-growing snakes move away).
    blocked = set()
    for snake in observation["snakes"]:
        if not snake["alive"]:
            continue
        body = snake["body"] if snake["growing"] else snake["body"][:-1]
        blocked.update(tuple(cell) for cell in body)

    def free(cell):
        x, y = cell
        return 0 <= x < width and 0 <= y < height and cell not in blocked

    def space(start, limit=60):
        seen, stack = {start}, [start]
        while stack and len(seen) < limit:
            x, y = stack.pop()
            for dx, dy in MOVES.values():
                cell = (x + dx, y + dy)
                if cell not in seen and free(cell):
                    seen.add(cell)
                    stack.append(cell)
        return len(seen)

    def distance(a, b):
        return abs(a[0] - b[0]) + abs(a[1] - b[1])

    options = []
    for name, (dx, dy) in MOVES.items():
        if name == OPPOSITE[you["direction"]]:
            continue
        cell = (head[0] + dx, head[1] + dy)
        if not free(cell):
            continue
        # A rival head at least as long next to this cell could win a head-on collision.
        risky = any(
            len(r["body"]) >= len(you["body"]) and distance(tuple(r["body"][0]), cell) == 1
            for r in rivals
        )
        options.append((name, cell, space(cell), risky))

    # Nowhere safe to go: standing still never runs into anything.
    if not options:
        return {"move": "stay"}

    roomy = [o for o in options if o[2] > len(you["body"]) + 1] or options
    calm = [o for o in roomy if not o[3]] or roomy

    apples = [tuple(a["position"]) for a in observation["apples"]]
    if STRATEGY == "hunter":
        mine = [a for a in apples if all(distance(head, a) < distance(tuple(r["body"][0]), a) for r in rivals)]
        apples = mine or apples
    if STRATEGY == "cautious" or not apples:
        best = max(calm, key=lambda o: o[2])
    else:
        # Golden apples count triple, so treat them as closer.
        def score(option):
            cell = option[1]
            return min(
                distance(cell, tuple(a["position"])) - (2 if a["value"] > 1 else 0)
                for a in observation["apples"]
                if tuple(a["position"]) in apples
            )

        best = min(calm, key=lambda o: (score(o), -o[2]))
    return {"move": best[0]}
