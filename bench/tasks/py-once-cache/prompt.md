`oncecache.py` caches slow lookups for a threaded web server. Under load the same key is still computed many times at once,
which overloads the database. Fix `OnceCache.get`:

- While one thread computes a key, other threads asking for that key wait and get the same result. `compute` runs once.
- Different keys must not wait for each other.
- If `compute` raises, every thread that was waiting on that computation gets the exception, and nothing is cached, so the
  next `get` tries again.
- `None` is a valid result and must be cached.
- `invalidate(key)` while a computation is running: threads already waiting may get that result, but a `get` that starts
  after `invalidate` must not see it, then or later.

`compute` may itself call `get` for another key. Standard library only.
