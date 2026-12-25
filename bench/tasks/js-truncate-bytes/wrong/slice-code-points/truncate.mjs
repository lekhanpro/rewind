export function truncate(text, maxBytes) {
  if (Buffer.byteLength(text) <= maxBytes) return text;
  const room = maxBytes - Buffer.byteLength("…");
  if (room < 0) return "";
  let out = "";
  let used = 0;
  for (const char of text) {
    used += Buffer.byteLength(char);
    if (used > room) break;
    out += char;
  }
  return out.trimEnd() + "…";
}
