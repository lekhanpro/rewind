import threading

_MISSING = object()


class OnceCache:
    def __init__(self, compute):
        self._compute = compute
        self._values = {}
        self._lock = threading.RLock()

    def get(self, key):
        with self._lock:
            value = self._values.get(key, _MISSING)
            if value is _MISSING:
                value = self._values[key] = self._compute(key)
            return value

    def invalidate(self, key):
        with self._lock:
            self._values.pop(key, None)
