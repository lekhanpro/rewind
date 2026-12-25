from fractions import Fraction

from invoice import invoice_total, line_total, split


def eq(got, want):
    got = tuple(got) if isinstance(got, (list, tuple)) else got
    assert got == want, (got, want)


eq(line_total("1.005", "1"), "1.01")
eq(line_total("2.675", "1"), "2.68")
eq(line_total("0.125", "1"), "0.13")
eq(line_total("1.005", "-1"), "-1.01")
eq(line_total("19.99", "2.5"), "49.98")
eq(line_total("0.001", "-1"), "0.00")
eq(line_total("123456789012345678901234567890.01", "3"), "370370367037037036703703703670.03")
eq(invoice_total([], "8.25"), ("0.00", "0.00", "0.00"))
eq(invoice_total([("0.10", "3"), ("0.20", "1")], "0"), ("0.50", "0.00", "0.50"))
eq(invoice_total([("1.005", "1")] * 3, "8.25"), ("3.03", "0.25", "3.28"))
eq(invoice_total([("10.00", "1")], "8.25"), ("10.00", "0.83", "10.83"))
eq(invoice_total([("10.00", "-1")], "8.25"), ("-10.00", "-0.83", "-10.83"))
eq(split("100.00", [1, 1, 1]), ("33.34", "33.33", "33.33"))
eq(split("-100.00", [1, 1, 1]), ("-33.34", "-33.33", "-33.33"))
eq(split("0.05", [1, 1, 1]), ("0.02", "0.02", "0.01"))
eq(split("0.01", [1, 2, 1]), ("0.00", "0.01", "0.00"))
eq(split("-0.01", [1, 2, 1]), ("0.00", "-0.01", "0.00"))
eq(split("1.00", [1, 2, 3]), ("0.17", "0.33", "0.50"))
eq(split("99999999999999999999.99", [1, 1]), ("50000000000000000000.00", "49999999999999999999.99"))
for cents in range(-60, 61, 7):
    total = f"{'-' if cents < 0 else ''}0.{abs(cents):02}"
    for weights in ([1, 1, 1, 1, 1, 1, 1], [3, 1, 4, 1, 5], [97, 2, 1]):
        parts = split(total, weights)
        assert sum(map(Fraction, parts)) == Fraction(cents, 100), (total, weights, parts)
        for part, w in zip(parts, weights):
            assert abs(Fraction(part) * 100 - Fraction(cents * w, sum(weights))) < 1, (total, weights, parts)
