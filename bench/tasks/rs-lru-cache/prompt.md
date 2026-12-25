`src/lib.rs` is a small cache that drops the least recently used entry when it is full. The hit rate is much lower than expected
and memory grows over time. Fix `Lru`:

- `get` and `put` make an entry the most recent one, also when `put` replaces a value. `peek` and `len` change nothing.
- `put` returns what left the cache because of it: `Some((key, old value))` when it replaced a value, `Some((key, value))` of the
  entry it pushed out, or `None`. Replacing never pushes anything else out.
- `remove` returns the value, and nothing about that key is kept.
- With a capacity of 0 nothing is stored, and `put` hands the new pair straight back.
- `iter` goes from most to least recent.
- `get`, `peek`, `put` and `remove` must take constant time on average, or logarithmic at worst, with 200,000 entries. Many `get`s of the
  same key must not use more and more memory.

Keep the public signatures. No crates, no `unsafe`.
