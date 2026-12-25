import path from "node:path";

export function resolveStatic(root, url) {
  let name = url.split("?")[0];
  if (name.endsWith("/")) name += "index.html";
  const file = path.join(root, name);
  if (!file.startsWith(root)) return null;
  return file;
}
