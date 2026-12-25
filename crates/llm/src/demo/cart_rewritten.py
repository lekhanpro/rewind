"""A small shopping cart. Prices are in cents."""

from dataclasses import dataclass, field
from typing import NamedTuple


class Tier(NamedTuple):
    minimum: int  # the smallest quantity that gets the discount
    percent: int


TIERS = [Tier(5, 5), Tier(10, 10), Tier(25, 20)]


def percent_off(quantity):
    return max((t.percent for t in TIERS if quantity >= t.minimum), default=0)


def needed_for_next(quantity):
    """How many more to buy to reach the next tier, or 0 at the top."""
    missing = (t.minimum - quantity for t in TIERS if quantity < t.minimum)
    return min(missing, default=0)


@dataclass(frozen=True)
class Line:
    name: str
    price: int
    quantity: int

    @property
    def total(self):
        full = self.price * self.quantity
        return full - full * percent_off(self.quantity) // 100


def line_total(price, quantity):
    return Line("", price, quantity).total


@dataclass
class Cart:
    lines: list = field(default_factory=list)

    def add(self, name, price, quantity=1):
        if quantity < 1:
            raise ValueError("quantity must be at least 1")
        self.lines.append(Line(name, price, quantity))

    def total(self):
        return sum(line.total for line in self.lines)
