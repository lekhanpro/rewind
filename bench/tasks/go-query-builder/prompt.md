`query.go` builds SQL. Handlers start from a shared base query and add to it, and now and then a request gets the conditions
or arguments of another one. Fix the package so that every method leaves its receiver as it was, and queries built from the
same base never affect each other, in any order.

- `Args` returns the arguments in the order of the `?` in `SQL`. Changing the returned slice must not affect the query.
- The caller may reuse or change a slice after passing it to `In` or `Where`.
- `In` with an empty list matches nothing: it adds the condition `1 = 0`, where today it makes broken SQL.
- `OrderBy` replaces the order that was set before. Apart from all this the SQL text stays exactly as it is.

The zero `Query` is not used; everything starts with `From`.
