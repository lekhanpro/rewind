`src/lib.rs` keeps a set of `u64` numbers as sorted ranges; we use it to track which blocks of a download have arrived. Some
downloads never count as complete, and the last block of the number space makes it panic. Fix `RangeSet`:

- Ranges are inclusive on both ends, `first..=last`. `insert` with `first > last` does nothing.
- `ranges()` lists the smallest number of ranges, sorted: overlapping ranges and ranges that touch, such as `0..=4` and
  `5..=9`, are one.
- `remove(first, last)` takes the numbers out, splitting ranges where needed.
- `contains`, `missing(first, last)` (the gaps inside `first..=last`, as ranges) and `count` are exact over all of `u64`.
  `count` returns `u128`.
- `insert` and `contains` must stay quick with 100,000 separate ranges: no full scan for `contains`.

Keep the public signatures. No crates.
