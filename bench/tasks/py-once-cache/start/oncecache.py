import threading


class OnceCache:
    def __init__(self, compute):
        self._compute = compute
        self._values = {}
        self._lock = threading.Lock()

    def get(self, key):
        with self._lock:
            value = self._values.get(key)
        if value is None:
            value = self._compute(key)
            with self._lock:
                self._values[key] = value
        return value

    def invalidate(self, key):
        with self._lock:
            self._values.pop(key, None)
