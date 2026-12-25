`map-limit.mjs` runs an async function over a list with at most `limit` calls at a time. We see too many calls at once,
results in the wrong places, and after a failure it keeps starting new work. Fix `mapLimit(items, limit, fn)`:

- Calls `fn(item, index)` in order, never more than `limit` at a time. As soon as one finishes the next starts, so one slow
  item does not hold back the others.
- Resolves to the results in the order of the items. `items` is any iterable, and may be endless when `fn` fails at some
  point, so take items only when they are about to be used.
- When a call fails, by rejecting or by throwing, reject with that first error at once and start nothing more. Later
  failures must not become unhandled rejections.
- An empty list gives `[]`. A `limit` that is not a whole number of at least 1 rejects with a `RangeError`, without
  calling `fn`.

No dependencies.
