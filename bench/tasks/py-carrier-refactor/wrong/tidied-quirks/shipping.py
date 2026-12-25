import math

REMOTE = {"IS", "NZ", "AU"}
CARRIERS = {}


def register(name, base, per_kg, max_kg, days, remote_fee=0, remote_days=0):
    if name in CARRIERS:
        raise ValueError(f"{name} is already registered")
    CARRIERS[name] = dict(base=base, per_kg=per_kg, max_kg=max_kg, days=days, remote_fee=remote_fee, remote_days=remote_days)


register("post", 3.5, 0.8, 10, 5, 4, 7)
register("swift", 7, 1.2, 30, 1, 0, 2)
register("freight", 0, 0.35, 1000, 9, 60, 21)
CARRIERS["post"]["round_up"] = True
CARRIERS["swift"]["remote_factor"] = 1.5
CARRIERS["freight"]["minimum"] = 40


def price(carrier, kg, country):
    if kg <= 0:
        raise ValueError("weight must be positive")
    c = CARRIERS[carrier]
    if kg > c["max_kg"]:
        raise ValueError(f"{carrier}: too heavy")
    cost = max(c.get("minimum", 0), c["base"] + c["per_kg"] * (math.ceil(kg) if c.get("round_up") else kg))
    if country in REMOTE:
        cost = cost * c.get("remote_factor", 1) + c["remote_fee"]
    return round(cost, 2)


def days(carrier, kg, country):
    c = CARRIERS[carrier]
    return c["days"] + (c["remote_days"] if country in REMOTE else 0)


def options(kg, country):
    found = [(n, price(n, kg, country), days(n, kg, country)) for n, c in CARRIERS.items() if kg <= c["max_kg"]]
    return sorted(found, key=lambda o: o[1])
