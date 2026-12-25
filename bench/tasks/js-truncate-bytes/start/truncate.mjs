export function truncate(text, maxBytes) {
  if (text.length <= maxBytes) return text;
  return text.slice(0, maxBytes - 1).trimEnd() + "…";
}
