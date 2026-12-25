import math
from dataclasses import dataclass
from typing import Callable

REMOTE = {"IS", "NZ", "AU"}


@dataclass(frozen=True)
class Carrier:
    cost: Callable  # (kg, remote) -> unrounded price
    days: Callable  # (kg, remote) -> days
    takes: Callable  # kg -> whether it can carry this at all
    offers: Callable  # kg -> whether to list it, which can be stricter than `takes`


CARRIERS = {}


def _add(name, cost, days, takes, offers=None):
    if name in CARRIERS:
        raise ValueError(f"{name} is already registered")
    CARRIERS[name] = Carrier(cost, days, takes, offers or takes)


def register(name, base, per_kg, max_kg, days, remote_fee=0, remote_days=0):
    _add(
        name,
        cost=lambda kg, remote: base + per_kg * kg + (remote_fee if remote else 0),
        days=lambda kg, remote: days + (remote_days if remote else 0),
        takes=lambda kg: kg <= max_kg,
    )


_add(
    "post",
    cost=lambda kg, remote: 3.5 + 0.8 * math.ceil(kg) + (4 if remote else 0),
    days=lambda kg, remote: 12 if remote else 5,
    takes=lambda kg: kg <= 10,
)
_add(
    "swift",
    cost=lambda kg, remote: (7 + 1.2 * kg) * (1.5 if remote else 1),
    days=lambda kg, remote: (3 if remote else 1) + (1 if kg > 20 else 0),
    takes=lambda kg: kg < 30,
)
_add(
    "freight",
    cost=lambda kg, remote: max(40, 0.35 * kg) + (60 if remote else 0),
    days=lambda kg, remote: 30 if remote else 9,
    takes=lambda kg: kg <= 1000,
    offers=lambda kg: 20 <= kg <= 1000,
)


def price(carrier, kg, country):
    if kg <= 0:
        raise ValueError("weight must be positive")
    rules = CARRIERS[carrier]
    if not rules.takes(kg):
        raise ValueError(f"{carrier}: too heavy")
    return round(rules.cost(kg, country in REMOTE), 2)


def days(carrier, kg, country):
    return CARRIERS[carrier].days(kg, country in REMOTE)


def options(kg, country):
    """Every carrier that takes the parcel, cheapest first."""
    found = [
        (name, price(name, kg, country), days(name, kg, country))
        for name, rules in CARRIERS.items()
        if rules.offers(kg)
    ]
    return sorted(found, key=lambda o: o[1])
