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
