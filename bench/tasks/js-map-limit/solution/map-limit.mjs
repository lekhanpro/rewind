export async function mapLimit(items, limit, fn) {
  if (!Number.isInteger(limit) || limit < 1) {
    throw new RangeError(`limit must be a whole number of at least 1, not ${limit}`);
  }
  const results = [];
  const iterator = items[Symbol.iterator]();
  let index = 0;
  let stopped = false;

  async function worker() {
    try {
      while (!stopped) {
        const { done, value } = iterator.next();
        if (done) {
          stopped = true;
          return;
        }
        const i = index++;
        results[i] = await fn(value, i);
      }
    } catch (error) {
      stopped = true;
      throw error;
    }
  }

  const workers = [];
  while (workers.length < limit && !stopped) workers.push(worker());
  await Promise.all(workers);
  return results;
}
