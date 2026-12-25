import assert from "node:assert/strict";
import { truncate } from "./truncate.mjs";

const family = "\u{1F468}‍\u{1F469}‍\u{1F467}"; // 18 bytes
const flag = "\u{1F1E9}\u{1F1EA}"; // 8 bytes
const cases = [
  ["hello", 5, "hello"], ["hello!", 5, "he…"], ["안녕하세요", 15, "안녕하세요"], ["안녕하세요", 14, "안녕하…"], ["안녕하세요", 11, "안녕…"],
  ["hello world", 9, "hello…"], ["hello world", 10, "hello w…"],
  [`ab${family}cdef`, 22, "ab…"], [`ab${family}cdef`, 23, `ab${family}…`], [`a${flag}bcdef`, 11, "a…"],
  [`a${flag}bcdef`, 12, `a${flag}…`], ["café ole", 8, "caf…"], ["café oles", 9, "café…"],
  [family, 17, "…"], [family, 3, "…"], [family, 2, ""], ["abcd", 0, ""], ["", 0, ""], ["abcd", 3, "…"], ["   abcdef", 6, "…"],
];
for (const [text, max, want] of cases) {
  const got = truncate(text, max);
  assert.equal(got, want, `truncate(${JSON.stringify(text)}, ${max})`);
  assert.ok(Buffer.byteLength(got) <= max);
}
const long = "é ".repeat(2_000_000);
const began = performance.now();
assert.equal(truncate(long, 32), "é ".repeat(9) + "é…");
assert.equal(truncate(long, long.length * 2), long);
truncate(long, 5_000);
assert.ok(performance.now() - began < 2000, "too slow");
