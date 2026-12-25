export async function mapLimit(items, limit, fn) {
  const list = [...items];
  const results = [];
  let running = 0;
  for (let i = 0; i < list.length; i++) {
    if (running > limit) {
      await new Promise((resolve) => setTimeout(resolve, 10));
    }
    running++;
    fn(list[i], i).then((result) => {
      results.push(result);
      running--;
    });
  }
  while (running > 0) {
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
  return results;
}
