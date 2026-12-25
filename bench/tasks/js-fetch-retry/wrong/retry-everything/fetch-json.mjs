import { setTimeout as wait } from "node:timers/promises";

export class HttpError extends Error {
  constructor(status, body) {
    super(`HTTP ${status}`);
    this.status = status;
    this.body = body;
  }
}

export async function fetchJson(url, options = {}) {
  const { fetch = globalThis.fetch, sleep = (ms) => wait(ms), retries = 3, delay = 200, maxWait = 30000, ...init } = options;
  for (let attempt = 0; ; attempt++) {
    try {
      const response = await fetch(url, init);
      if (!response.ok) {
        const error = new HttpError(response.status, await response.text());
        error.after = Number(response.headers.get("retry-after")) * 1000;
        throw error;
      }
      const text = await response.text();
      return text ? JSON.parse(text) : null;
    } catch (error) {
      if (attempt >= retries || init.signal?.aborted) throw error;
      await sleep(error.after || delay * 2 ** attempt);
    }
  }
}
