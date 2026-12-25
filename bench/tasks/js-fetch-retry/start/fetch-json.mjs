import { setTimeout as wait } from "node:timers/promises";

export class HttpError extends Error {
  constructor(status, body) {
    super(`HTTP ${status}`);
    this.status = status;
    this.body = body;
  }
}

export async function fetchJson(url, options = {}) {
  const { fetch = globalThis.fetch, sleep = (ms) => wait(ms), retries = 3, delay = 200, ...init } = options;
  for (let attempt = 0; ; attempt++) {
    try {
      const response = await fetch(url, init);
      return await response.json();
    } catch (error) {
      if (attempt >= retries) throw error;
      await sleep(delay * attempt);
    }
  }
}
