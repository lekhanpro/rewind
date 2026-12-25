from decimal import ROUND_HALF_UP, Decimal

CENT = Decimal("0.01")


def _round(x):
    return x.quantize(CENT, rounding=ROUND_HALF_UP)


def line_total(price, quantity):
    return str(_round(Decimal(price) * Decimal(quantity)))


def invoice_total(lines, tax_percent):
    net = sum((Decimal(line_total(p, q)) for p, q in lines), Decimal("0.00"))
    tax = _round(net * Decimal(tax_percent) / 100)
    return str(net), str(tax), str(net + tax)


def split(total, weights):
    total = Decimal(total)
    parts = [_round(total * w / sum(weights)) for w in weights]
    parts[-1] += total - sum(parts)
    return [str(p) for p in parts]
