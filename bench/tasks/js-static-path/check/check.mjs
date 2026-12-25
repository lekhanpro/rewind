import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { resolveStatic } from "./static-path.mjs";

const base = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "static-")));
try {
  const root = path.join(base, "public");
  fs.mkdirSync(path.join(root, "docs"), { recursive: true });
  fs.mkdirSync(path.join(base, "public-secret"));
  fs.writeFileSync(path.join(base, "public-secret", "key"), "x");
  fs.writeFileSync(path.join(root, "docs", "a b.html"), "x");
  fs.symlinkSync("../public-secret", path.join(root, "out"));
  fs.symlinkSync("/nowhere/at/all", path.join(root, "dangling"));
  fs.symlinkSync("docs", path.join(root, "in"));
  fs.symlinkSync("public", path.join(base, "alias"));

  const yes = {
    "/docs/a%20b.html": "docs/a b.html", "/docs/a%20b.html?v=2&x=/../..": "docs/a b.html", "/": "index.html",
    "/docs/": "docs/index.html", "/docs/../x": "x", "/docs/%2e%2e/x": "x", "/..notes.txt": "..notes.txt", "/...": "...",
    "/.well-known/x": ".well-known/x", "/caf%C3%A9": "café", "/100%2525": "100%25", "/%252e%252e/x": "%2e%2e/x",
    "/in/a%20b.html": "in/a b.html", "/no/such/file": "no/such/file", "/a%3Fb": "a?b", "/a..b/c": "a..b/c",
    "/docs/a%20b.html/x": "docs/a b.html/x",
  };
  for (const [url, want] of Object.entries(yes)) {
    assert.equal(resolveStatic(root, url), path.join(root, want), url);
  }
  const no = [
    "/../public-secret/key", "/%2e%2e/public-secret/key", "/..%2fpublic-secret/key", "/docs/../../x", "/..", "/a/../..",
    "/%", "/%zz", "/%ff", "/a%00b", "/a%5cb", "/a\\b", "/out/key", "/out/missing", "/out/", "/dangling", "/dangling/x",
  ];
  for (const url of no) {
    assert.equal(resolveStatic(root, url), null, url);
  }
  assert.equal(resolveStatic(root, "/....//x"), path.join(root, "..../x"));
  assert.equal(resolveStatic(root + "/", "/x"), path.join(root, "x"));
  assert.equal(resolveStatic(path.relative(process.cwd(), root), "/x"), path.join(root, "x"));
  assert.equal(resolveStatic(path.join(base, "alias"), "/in/x"), path.join(base, "alias", "in/x"));
  assert.equal(resolveStatic("/", "/etc/hostname"), "/etc/hostname");
} finally {
  fs.rmSync(base, { recursive: true });
}
