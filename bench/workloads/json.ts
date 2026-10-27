// JSON-heavy: build 20,000 records, then stringify and parse them 20 times.
export default function () {
  const records = Array.from({ length: 20_000 }, (_, i) => ({
    id: i,
    name: `user-${i}`,
    email: `user${i}@example.com`,
    tags: ["a", "b", "c"].map((t) => t + (i % 7)),
    score: (i * 7919) % 1000 / 10,
    nested: { active: i % 2 === 0, created: "2026-10-26T00:00:00Z", parent: i > 0 ? i - 1 : null },
  }));
  let bytes = 0;
  let check = 0;
  for (let round = 0; round < 20; round++) {
    const text = JSON.stringify(records);
    bytes += text.length;
    const back = JSON.parse(text) as typeof records;
    check += back[round * 100].id + back.length;
  }
  return { bytes, check };
}
