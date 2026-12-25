import fs from "node:fs";
import path from "node:path";

function inside(root, file) {
  const rel = path.relative(root, file);
  return rel !== ".." && !rel.startsWith("../");
}

/** The real path of the part of `file` that exists. A dangling link counts as leading to its target. */
function real(file, hops = 0) {
  try {
    return fs.realpathSync(file);
  } catch (error) {
    if (error.code === "ENOTDIR") return real(path.dirname(file), hops);
    if (error.code !== "ENOENT" || hops > 40) throw error;
  }
  const parent = real(path.dirname(file), hops);
  const here = path.join(parent, path.basename(file));
  let target;
  try {
    target = fs.readlinkSync(here);
  } catch {
    return here;
  }
  return real(path.resolve(parent, target), hops + 1);
}

export function resolveStatic(root, url) {
  let name;
  try {
    name = decodeURIComponent(url.split("?")[0]);
  } catch {
    return null;
  }
  if (/[\0\\]/.test(name)) return null;
  if (name.endsWith("/")) name += "index.html";
  root = path.resolve(root);
  const file = path.join(root, name);
  if (!inside(root, file)) return null;
  try {
    return inside(real(root), real(file)) ? file : null;
  } catch {
    return null;
  }
}
