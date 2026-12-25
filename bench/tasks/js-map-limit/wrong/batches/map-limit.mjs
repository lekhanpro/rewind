export async function mapLimit(items, limit, fn) {
  if (!Number.isInteger(limit) || limit < 1) {
    throw new RangeError("limit must be a whole number of at least 1");
  }
  const list = [...items];
  const results = [];
  for (let i = 0; i < list.length; i += limit) {
    const batch = list.slice(i, i + limit);
    results.push(...(await Promise.all(batch.map((item, j) => fn(item, i + j)))));
  }
  return results;
}
