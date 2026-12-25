`fetch-json.mjs` wraps `fetch` with retries. It returns error pages as if they were data, created the same order twice after a
time out, hammers servers that ask it to slow down, and keeps going after the caller cancelled. Fix
`fetchJson(url, options)`:

- A 2xx answer resolves to the parsed JSON, or to `null` for an empty body.
- Any other answer rejects with an `HttpError` that has `status` and `body` (the text). Broken JSON in a 2xx answer rejects
  and is not retried.
- Retry after network errors and after 429, 502, 503 and 504, at most `retries` extra times (3 by default). Then reject with
  the last error.
- After a network error or a 502, 503 or 504, only retry GET, HEAD, PUT and DELETE, or a request with an `Idempotency-Key`
  header. After 429 any method may be retried.
- Wait `delay * 2 ** n` ms before retry number n, counted from 0. If the answer has a `Retry-After` header in seconds or as an HTTP
  date, wait that long instead. Do not retry if it asks for more than `maxWait` ms (30000 by default).
- `options.signal` stops everything at once, waiting included, and rejects with the reason of the signal. A cancelled
  request is never retried.

The remaining options go to `fetch` unchanged. `options.headers` can be anything `fetch` accepts. `options.fetch` and
`options.sleep(ms, signal)` can replace the real ones, for tests; a replaced `sleep` rejects when its signal fires.
Methods may be in lower case. Node's standard library only.
