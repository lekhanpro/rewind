Accounting says our invoices are off by a cent now and then, and that shared bills do not add up to the total. Fix
`invoice.py`.

- Prices, quantities and rates come in as strings such as `"19.99"`, `"2.5"` and `"8.25"` (percent). Amounts go out as
  strings with exactly two decimals. Nothing in between may lose precision, for amounts of any size.
- `line_total(price, quantity)` rounds half away from zero to the cent. Refunds have a negative quantity.
- `invoice_total(lines, tax_percent)` adds the rounded lines, computes tax on that sum, rounds the tax the same way, and
  returns `(net, tax, gross)`.
- `split(total, weights)` shares an amount in proportion to positive integer weights. The parts must add up to exactly
  `total`. Each part is the exact share rounded towards zero, and the cents left over go one each to the parts with the
  largest remainder, the earlier one on a tie. This also holds for negative totals.
- There is no negative zero: an amount of zero is `"0.00"`.
