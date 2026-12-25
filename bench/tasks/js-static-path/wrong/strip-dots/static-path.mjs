import path from "node:path";

export function resolveStatic(root, url) {
  let name;
  try {
    name = decodeURIComponent(url.split("?")[0]);
  } catch {
    return null;
  }
  if (name.includes("\0") || name.includes("\\")) return null;
  name = name.replaceAll("../", "");
  if (name.endsWith("/")) name += "index.html";
  const base = path.resolve(root);
  const file = path.join(base, name);
  return file.startsWith(base) ? file : null;
}
