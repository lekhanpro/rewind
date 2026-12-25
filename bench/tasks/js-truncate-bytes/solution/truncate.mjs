const DOTS = "…";
const characters = new Intl.Segmenter(undefined, { granularity: "grapheme" });

export function truncate(text, maxBytes) {
  if (Buffer.byteLength(text) <= maxBytes) return text;
  const room = maxBytes - Buffer.byteLength(DOTS);
  if (room < 0) return "";
  let used = 0;
  let end = 0;
  for (const { segment, index } of characters.segment(text)) {
    used += Buffer.byteLength(segment);
    if (used > room) break;
    end = index + segment.length;
  }
  return text.slice(0, end).trimEnd() + DOTS;
}
