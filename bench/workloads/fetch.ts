// One granted fetch round trip. The URL comes in as the argument.
export default async function (a: { url: string }) {
  const r = await fetch(a.url);
  const body = await r.json();
  return { status: r.status, items: body.items.length };
}
