import inspect

import shipping

ORIGINAL = '''
import math

REMOTE = {"IS", "NZ", "AU"}


def price(carrier, kg, country):
    if kg <= 0:
        raise ValueError("weight must be positive")
    if carrier == "post":
        if kg > 10:
            raise ValueError("post: too heavy")
        cost = 3.5 + 0.8 * math.ceil(kg)
        if country in REMOTE:
            cost += 4
        return round(cost, 2)
    elif carrier == "swift":
        if kg >= 30:
            raise ValueError("swift: too heavy")
        cost = 7 + 1.2 * kg
        if country in REMOTE:
            cost = cost * 1.5
        return round(cost, 2)
    elif carrier == "freight":
        if kg > 1000:
            raise ValueError("freight: too heavy")
        cost = max(40, 0.35 * kg)
        if country in REMOTE:
            cost += 60
        return round(cost, 2)
    else:
        raise KeyError(carrier)


def days(carrier, kg, country):
    if carrier == "post":
        n = 5
        if country in REMOTE:
            n += 7
    elif carrier == "swift":
        n = 1
        if country in REMOTE:
            n += 2
        if kg > 20:
            n += 1
    elif carrier == "freight":
        n = 9
        if country in REMOTE:
            n += 21
    else:
        raise KeyError(carrier)
    return n


def options(kg, country):
    """Every carrier that takes the parcel, cheapest first."""
    found = []
    if kg <= 10:
        found.append(("post", price("post", kg, country), days("post", kg, country)))
    if kg < 30:
        found.append(("swift", price("swift", kg, country), days("swift", kg, country)))
    if 20 <= kg <= 1000:
        found.append(("freight", price("freight", kg, country), days("freight", kg, country)))
    return sorted(found, key=lambda o: o[1])
'''
old = {}
exec(ORIGINAL, old)


def outcome(f, *args):
    try:
        return f(*args)
    except Exception as e:
        return type(e).__name__, str(e)


weights = [-1, 0, 0.01, 0.5, 1, 1.005, 2.345, 9.99, 10, 10.01, 19.99, 20, 20.01, 29.99, 30, 30.01, 114.3, 999, 1000, 1000.1, 5000]
for kg in weights + [w / 7 for w in range(1, 400)]:
    for country in ("DE", "IS", "AU", ""):
        for carrier in ("post", "swift", "freight", "nope"):
            for f in ("price", "days"):
                got, want = outcome(getattr(shipping, f), carrier, kg, country), outcome(old[f], carrier, kg, country)
                assert got == want, (f, carrier, kg, country, got, want)
        got, want = outcome(shipping.options, kg, country), outcome(old["options"], kg, country)
        assert got == want, ("options", kg, country, got, want)

for f in (shipping.price, shipping.days, shipping.options):
    source = inspect.getsource(f)
    for name in ("post", "swift", "freight"):
        assert f'"{name}"' not in source and f"'{name}'" not in source, (f.__name__, name)

shipping.register("drone", base=4.0, per_kg=1.5, max_kg=20, days=3, remote_fee=2.5, remote_days=1)
assert shipping.price("drone", 2, "DE") == 7.0 and shipping.price("drone", 2, "NZ") == 9.5
assert shipping.days("drone", 2, "DE") == 3 and shipping.days("drone", 2, "NZ") == 4
assert outcome(shipping.price, "drone", 20.5, "DE") == ("ValueError", "drone: too heavy")
assert ("drone", 34.0, 3) in shipping.options(20, "DE") and "drone" not in [o[0] for o in shipping.options(21, "DE")]
for name in ("drone", "post"):
    assert outcome(shipping.register, name, 1, 1, 1, 1, 0, 0)[0] == "ValueError", name
# Equal prices stay in order.
shipping.register("zeta", base=4.0, per_kg=1.5, max_kg=20, days=9, remote_fee=0, remote_days=0)
shipping.register("alpha", base=4.0, per_kg=1.5, max_kg=20, days=9, remote_fee=0, remote_days=0)
assert [o[0] for o in shipping.options(2, "DE") if o[1] == 7.0] == ["drone", "zeta", "alpha"]
