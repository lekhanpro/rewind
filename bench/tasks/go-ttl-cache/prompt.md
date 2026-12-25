`cache.go` is a small in-memory cache with expiry. In production it crashes with `concurrent map read and map write`, and two
requests sometimes both believe they created the same entry. Make it safe for use from many goroutines:

- An entry is gone from the moment its time is up: at exactly `ttl` after it was set, it no longer exists.
- `GetOrSet` returns the live value and `true`, or stores `value` and returns it with `false`. For one key, only one of
  several concurrent callers may get `false` while the entry lives. Finding a live value does not extend its life.
- `Len` counts live entries only. `Sweep` removes expired ones from memory and returns how many it removed.
- `Close` stops the background sweeper and returns once it has stopped. Calling it twice, or from several goroutines, is fine.
  The cache still works afterwards, only without the sweeper.

Keep the exported names and signatures. `now` stays a field, because our tests replace it. It may itself be slow, or call back
into the cache, so do not hold the lock while calling it.
