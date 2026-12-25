import assert from "node:assert/strict";
import { mapLimit } from "./map-limit.mjs";

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let unhandled = 0;
process.on("unhandledRejection", () => unhandled++);
setTimeout(() => { console.error("hangs"); process.exit(1); }, 7000).unref();

let running = 0, most = 0;
const order = [];
const out = await mapLimit([30, 5, 20, 1, 10, 3], 2, async (ms, i) => {
  order.push(i);
  most = Math.max(most, ++running);
  await sleep(ms);
  running--;
  return `${i}:${ms}`;
});
assert.deepEqual(out, ["0:30", "1:5", "2:20", "3:1", "4:10", "5:3"]);
assert.deepEqual(order, [0, 1, 2, 3, 4, 5]);
assert.equal(most, 2);

// Item 0 only ends once item 5 has run, so the other lane has to go on alone.
let open;
const gate = new Promise((r) => (open = r));
await mapLimit([0, 1, 2, 3, 4, 5], 2, (i) => (i === 0 ? gate : i === 5 ? open() : sleep(1)));

const boom = new Error("boom");
for (const fail of [async () => { throw boom; }, () => { throw boom; }]) {
  const started = [];
  let release;
  const never = new Promise((r) => (release = r));
  const work = mapLimit([0, 1, 2, 3, 4], 2, (i) => {
    started.push(i);
    return i === 1 ? fail() : i === 0 ? never.then(() => { throw new Error("late"); }) : i;
  });
  await assert.rejects(work, (e) => e === boom);
  release();
  await sleep(20);
  assert.deepEqual(started, [0, 1]);
}
assert.equal(unhandled, 0, "unhandled rejection");

function* endless() { for (let i = 0; ; i++) yield i; }
await assert.rejects(mapLimit(endless(), 3, async (i) => { if (i === 50) throw boom; }), (e) => e === boom);
let taken = 0;
function* counted() { for (let i = 0; i < 9; i++) { taken++; yield i; } }
const held = mapLimit(counted(), 2, () => sleep(30));
await sleep(5);
assert.ok(taken <= 3, `took ${taken} items for 2 slots`);
await held;

assert.deepEqual(await mapLimit([], 3, () => assert.fail()), []);
assert.deepEqual(await mapLimit(new Set([1, 2]), 9, (x) => x * 2), [2, 4]);
assert.deepEqual(await mapLimit([1], 1, async () => undefined), [undefined]);
for (const limit of [0, -1, 1.5, NaN, undefined, "2"]) {
  await assert.rejects(mapLimit([1], limit, () => assert.fail("called")), RangeError);
}
