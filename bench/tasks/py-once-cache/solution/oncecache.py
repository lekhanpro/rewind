import threading
from concurrent.futures import Future


class OnceCache:
    def __init__(self, compute):
        self._compute = compute
        self._futures = {}
        self._lock = threading.Lock()

    def get(self, key):
        with self._lock:
            future = self._futures.get(key)
            mine = future is None
            if mine:
                future = self._futures[key] = Future()
        if mine:
            try:
                future.set_result(self._compute(key))
            except BaseException as e:
                with self._lock:
                    # After an invalidate this may already be someone else's.
                    if self._futures.get(key) is future:
                        del self._futures[key]
                future.set_exception(e)
        return future.result()

    def invalidate(self, key):
        with self._lock:
            self._futures.pop(key, None)
