import { setTimeout as wait } from "node:timers/promises";

export class HttpError extends Error {
  constructor(status, body) {
    super(`HTTP ${status}`);
    this.status = status;
    this.body = body;
  }
}

const REPEATABLE = new Set(["GET", "HEAD", "PUT", "DELETE"]);

/** In ms, or undefined without a usable header. */
function retryAfter(response) {
  const value = response.headers.get("retry-after")?.trim();
  if (!value) return undefined;
  if (/^\d+$/.test(value)) return Number(value) * 1000;
  const at = Date.parse(value);
  return Number.isNaN(at) ? undefined : Math.max(at - Date.now(), 0);
}

export async function fetchJson(url, options = {}) {
  const {
    fetch = globalThis.fetch,
    sleep = (ms, signal) => wait(ms, undefined, { signal }),
    retries = 3,
    delay = 200,
    maxWait = 30_000,
    ...init
  } = options;
  const { signal } = init;
  const repeatable =
    REPEATABLE.has((init.method ?? "GET").toUpperCase()) || new Headers(init.headers).has("idempotency-key");

  for (let attempt = 0; ; attempt++) {
    signal?.throwIfAborted();
    let error;
    let pause;
    let retry = repeatable;
    let response;
    let body;
    try {
      response = await fetch(url, init);
      body = await response.text();
    } catch (e) {
      signal?.throwIfAborted();
      error = e;
    }
    if (!error) {
      if (response.ok) return body ? JSON.parse(body) : null;
      error = new HttpError(response.status, body);
      pause = retryAfter(response);
      retry = response.status === 429 || (repeatable && [502, 503, 504].includes(response.status));
    }
    pause ??= delay * 2 ** attempt;
    if (!retry || attempt >= retries || pause > maxWait) throw error;
    try {
      await sleep(pause, signal);
    } catch (e) {
      signal?.throwIfAborted();
      throw e;
    }
  }
}
