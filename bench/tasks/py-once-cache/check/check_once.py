import os
import threading
import time

from oncecache import OnceCache

# A deadlock must fail, not hang.
watchdog = threading.Timer(7, lambda: (print("deadlock", flush=True), os._exit(1)))
watchdog.daemon = True
watchdog.start()


def together(n, f):
    out = [None] * n

    def run(i):
        try:
            out[i] = ("ok", f(i))
        except Exception as e:
            out[i] = ("err", str(e))

    threads = [threading.Thread(target=run, args=(i,), daemon=True) for i in range(n)]
    for t in threads:
        t.start()
    return threads, out


def wait(threads):
    for t in threads:
        t.join()


# One computation per key.
calls = []
cache = OnceCache(lambda k: (calls.append(k), time.sleep(0.2), object())[2])
threads, out = together(12, lambda i: cache.get("a"))
wait(threads)
assert len(calls) == 1 and len({id(v) for _, v in out}) == 1 and out[0][0] == "ok", (calls, out)

# Different keys meet inside compute, which is only possible when they overlap.
barrier = threading.Barrier(3)
threads, out = together(3, OnceCache(lambda k: (barrier.wait(3), k)[1]).get)
wait(threads)
assert [v for v in out] == [("ok", 0), ("ok", 1), ("ok", 2)], out

# Failures reach every waiter and are not cached.
attempts = []


def flaky(k):
    attempts.append(k)
    time.sleep(0.2)
    if len(attempts) == 1:
        raise ValueError("first")
    return "second"


cache = OnceCache(flaky)
threads, out = together(6, lambda i: cache.get("k"))
wait(threads)
assert out == [("err", "first")] * 6 and len(attempts) == 1, (out, attempts)
assert cache.get("k") == "second" == cache.get("k") and len(attempts) == 2

calls = []
cache = OnceCache(lambda k: calls.append(k))
assert cache.get(1) is None and cache.get(1) is None and calls == [1], calls

# compute may use the cache.
cache = OnceCache(lambda n: n if n < 2 else cache.get(n - 1) + cache.get(n - 2))
assert cache.get(20) == 6765

# An invalidated computation must not come back.
started, release, version = threading.Event(), threading.Event(), [1]


def slow(k):
    v = version[0]
    if v == 1:
        started.set()
        release.wait(5)
    return v


cache = OnceCache(slow)
threads, out = together(1, lambda i: cache.get("k"))
started.wait(5)
version[0] = 2
cache.invalidate("k")
assert cache.get("k") == 2
release.set()
wait(threads)
assert cache.get("k") == 2
