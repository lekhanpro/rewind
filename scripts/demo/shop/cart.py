"""A small shopping cart. Prices are in cents."""

# Buy at least `minimum` of one item to get `percent` off that line.
TIERS = [(5, 5), (10, 10), (25, 20)]


def percent_off(quantity):
    best = 0
    for minimum, percent in TIERS:
        if quantity > minimum:
            best = percent
    return best


def needed_for_next(quantity):
    """How many more to buy to reach the next tier, or 0 at the top."""
    for minimum, _ in TIERS:
        if quantity < minimum:
            return minimum - quantity
    return 0


def line_total(price, quantity):
    full = price * quantity
    return full - full * percent_off(quantity) // 100


class Cart:
    def __init__(self):
        self.lines = []

    def add(self, name, price, quantity=1):
        if quantity < 1:
            raise ValueError("quantity must be at least 1")
        self.lines.append((name, price, quantity))

    def total(self):
        return sum(line_total(price, quantity) for _, price, quantity in self.lines)
