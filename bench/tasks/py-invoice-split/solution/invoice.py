from fractions import Fraction


def _cents(amount):
    """Rounded half away from zero."""
    cents = int(abs(amount) * 100 + Fraction(1, 2))
    return -cents if amount < 0 else cents


def _text(cents):
    whole, part = divmod(abs(cents), 100)
    return f"{'-' if cents < 0 else ''}{whole}.{part:02}"


def _line(price, quantity):
    return _cents(Fraction(price) * Fraction(quantity))


def line_total(price, quantity):
    return _text(_line(price, quantity))


def invoice_total(lines, tax_percent):
    net = sum(_line(price, quantity) for price, quantity in lines)
    tax = _cents(Fraction(net, 100) * Fraction(tax_percent) / 100)
    return _text(net), _text(tax), _text(net + tax)


def split(total, weights):
    cents = _cents(Fraction(total))
    sign = -1 if cents < 0 else 1
    shares = [divmod(abs(cents) * w, sum(weights)) for w in weights]
    parts = [whole for whole, _ in shares]
    by_remainder = sorted(range(len(weights)), key=lambda i: -shares[i][1])
    for i in by_remainder[: abs(cents) - sum(parts)]:
        parts[i] += 1
    return [_text(sign * p) for p in parts]
