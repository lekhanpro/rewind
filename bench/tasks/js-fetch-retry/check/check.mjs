import assert from "node:assert/strict";
import { HttpError, fetchJson } from "./fetch-json.mjs";

setTimeout(() => { console.error("hangs"); process.exit(1); }, 7000).unref();

const net = () => { throw new TypeError("fetch failed"); };
const reply = (status, body = "", headers = {}) => () => new Response([204, 304].includes(status) ? null : body, { status, headers });

/** Answers with `steps` in turn, then reports what happened. */
async function run(steps, options = {}) {
  const calls = [], waits = [];
  const fetch = async (url, init) => {
    calls.push(init);
    assert.ok(calls.length <= steps.length, "too many requests");
    return steps[calls.length - 1]();
  };
  const sleep = async (ms) => void waits.push(ms);
  const result = await fetchJson("http://x.test/", { fetch, sleep, ...options }).then((value) => ({ value }), (error) => ({ error }));
  return { ...result, n: calls.length, calls, waits };
}
const isHttp = (r, status, body) => {
  assert.ok(r.error instanceof HttpError, `expected HttpError, got ${r.error ?? JSON.stringify(r.value)}`);
  assert.equal(r.error.status, status);
  if (body !== undefined) assert.equal(r.error.body, body);
};

assert.deepEqual((await run([reply(200, '{"a":1}')])).value, { a: 1 });
assert.equal((await run([reply(204)])).value, null);
assert.equal((await run([reply(200, "")])).value, null);

for (const status of [400, 404, 500, 409]) {
  const r = await run([reply(status, '{"no":1}')]);
  isHttp(r, status, '{"no":1}');
  assert.equal(r.n, 1);
}
let r = await run([reply(200, "<html>")]);
assert.ok(r.error instanceof SyntaxError);
assert.equal(r.n, 1);

r = await run([net, reply(503), reply(200, "7")]);
assert.deepEqual([r.value, r.waits], [7, [200, 400]]);
r = await run([net, net, net], { retries: 2, delay: 10 });
assert.equal(r.error?.message, "fetch failed");
assert.deepEqual(r.waits, [10, 20]);
isHttp(await run([net, reply(502, "last")], { retries: 1 }), 502, "last");

for (const options of [{ method: "POST" }, { method: "post" }, { method: "PATCH" }]) {
  assert.equal((await run([net], options)).error?.message, "fetch failed");
  isHttp(await run([reply(503)], options), 503);
  assert.equal((await run([reply(429), reply(200, "1")], options)).value, 1);
}
for (const headers of [{ "Idempotency-Key": "k" }, new Headers({ "idempotency-key": "k" }), [["IDEMPOTENCY-KEY", "k"]]]) {
  assert.equal((await run([net, reply(504), reply(200, "1")], { method: "POST", headers })).value, 1);
}
assert.equal((await run([net, reply(200, "1")], { method: "delete" })).value, 1);

r = await run([reply(429, "", { "Retry-After": "7" }), reply(503, "", { "Retry-After": "0" }), reply(200, "1")]);
assert.deepEqual(r.waits, [7000, 0]);
r = await run([reply(503, "", { "Retry-After": new Date(Date.now() + 9000).toUTCString() }), reply(200, "1")]);
assert.ok(r.waits.length === 1 && r.waits[0] > 6000 && r.waits[0] <= 9000, `${r.waits}`);
r = await run([reply(429, "slow", { "Retry-After": "31" })]);
isHttp(r, 429, "slow");
assert.deepEqual(r.waits, []);
assert.equal((await run([reply(429, "", { "Retry-After": "31" }), reply(200, "1")], { maxWait: 31000 })).value, 1);

// Options go through, ours do not.
r = await run([reply(200, "1")], { method: "PUT", body: "b", retries: 0, delay: 1, maxWait: 5 });
assert.equal(r.calls[0].body, "b");
for (const ours of ["retries", "delay", "maxWait", "sleep"]) assert.ok(!(ours in r.calls[0]), ours);

const reason = new Error("stop");
let stop = new AbortController();
r = await run([() => { stop.abort(reason); throw new DOMException("x", "AbortError"); }], { signal: stop.signal });
assert.equal(r.error, reason);
stop = new AbortController();
const began = performance.now();
setTimeout(() => stop.abort(reason), 30);
await assert.rejects(fetchJson("http://x.test/", { fetch: async () => net(), delay: 60000, maxWait: 1e6, signal: stop.signal }), (e) => e === reason);
assert.ok(performance.now() - began < 2000);
r = await run([], { signal: AbortSignal.abort(reason) });
assert.equal(r.error, reason);
