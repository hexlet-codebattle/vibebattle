"""Collect coins and bank them. See README for the match command."""

STRATEGY = "collector"


def decide(observation):
    you = observation["you"]
    x, y = you["position"]
    depots = observation["depots"]

    def distance(position):
        return abs(x - position[0]) + abs(y - position[1])

    depot = min(depots, key=distance)
    bonus = depots[observation["bonus_depot"]]
    remaining = observation["turn_limit"] - observation["turn"] + 1
    cargo = you["cargo"]
    target = depot
    thresholds = {"collector": 9, "banker": 4, "bonus": 7, "value": 6}

    if (
        STRATEGY == "bonus"
        and cargo >= 4
        and observation["bonus_remaining"] > 0
        and distance(bonus) <= min(remaining, observation["bonus_closes_at"] - observation["turn"] + 1)
    ):
        target = bonus
    elif cargo < thresholds[STRATEGY] and remaining > distance(depot) + 3:
        coins = observation["coins"]
        if STRATEGY == "value":
            key = lambda coin: (1 + distance(coin["position"])) / coin["amount"]
        else:
            key = lambda coin: distance(coin["position"])
        if coins:
            target = min(coins, key=key)["position"]

    tx, ty = target
    if x != tx:
        return {"move": "east" if x < tx else "west"}
    if y != ty:
        return {"move": "south" if y < ty else "north"}
    return {"move": "wait"}
