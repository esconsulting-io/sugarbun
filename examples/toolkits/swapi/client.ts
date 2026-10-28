// The Star Wars API client the tools share. Not exported from swapi.ts, so
// nothing here is a tool.

export const DEFAULT_API = "https://swapi.dev/api";

export type Kind = "people" | "planets" | "films" | "species" | "starships" | "vehicles";
export type Ref = { kind: Kind; id: number };
export type Rec = Record<string, any>;

const KINDS: Kind[] = ["people", "planets", "films", "species", "starships", "vehicles"];
const REF = /\/api\/(people|planets|films|species|starships|vehicles)\/(\d+)\/?$/;

// sugarbun lets a run have at most 8 fetches in flight.
const IN_FLIGHT = 6;
const MAX_PAGES = 10;

/** A resource URL from either mirror ("…/api/people/1/" or "…/api/people/1"), as a kind and an id. */
export function parseRef(url: string): Ref | null {
  const m = REF.exec(url);
  return m ? { kind: m[1] as Kind, id: Number(m[2]) } : null;
}

export function refs(urls: unknown): Ref[] {
  const list = Array.isArray(urls) ? urls : typeof urls === "string" ? [urls] : [];
  return list.map((u) => parseRef(String(u))).filter((r): r is Ref => r !== null);
}

export function isKind(k: string): k is Kind {
  return (KINDS as string[]).includes(k);
}

/**
 * One call's view of the API. Records name each other by absolute URL on
 * whichever mirror served them; the client turns every URL back into a
 * kind and an id and fetches it from its own base, so a call only ever
 * reaches the host it was granted. Each call runs in a fresh JavaScript
 * context, so the cache lasts one call.
 */
export class Swapi {
  readonly base: string;
  requests = 0;
  private cache = new Map<string, Promise<Rec | null>>();
  private active = 0;
  private waiting: (() => void)[] = [];

  constructor(base?: string) {
    const b = (base ?? "").trim() || DEFAULT_API;
    if (!/^https:\/\/[^/]+(\/.*)?$/.test(b)) throw new TypeError(`api_base must be an https URL, not ${JSON.stringify(b)}`);
    this.base = b.replace(/\/+$/, "");
  }

  private async fetchJson(url: string): Promise<{ status: number; body: unknown }> {
    while (this.active >= IN_FLIGHT) await new Promise<void>((r) => this.waiting.push(r));
    this.active++;
    try {
      this.requests++;
      const res = await fetch(url, { headers: { accept: "application/json" } });
      if (res.status === 404) return { status: 404, body: null };
      if (!res.ok) throw new Error(`SWAPI answered ${res.status} for ${url}`);
      return { status: res.status, body: await res.json() };
    } finally {
      this.active--;
      this.waiting.shift()?.();
    }
  }

  /** One record, or null when the API has no such id. */
  get(kind: Kind, id: number): Promise<Rec | null> {
    const key = `${kind}/${id}`;
    let p = this.cache.get(key);
    if (!p) {
      p = this.fetchJson(`${this.base}/${kind}/${id}/`).then((r) => r.body as Rec | null);
      this.cache.set(key, p);
    }
    return p;
  }

  async getMany(list: Ref[]): Promise<(Rec | null)[]> {
    return await Promise.all(list.map((r) => this.get(r.kind, r.id)));
  }

  /**
   * Records whose name (or title) contains `q`, case-insensitively.
   * swapi.dev pages its lists and honors `?search=`; swapi.info returns the
   * whole list as one array and ignores it. Both work: pages are followed
   * through `next`, and the filter runs here too.
   */
  async search(kind: Kind, q: string): Promise<{ ref: Ref; rec: Rec }[]> {
    const needle = q.trim().toLowerCase();
    let url: string | null = `${this.base}/${kind}/?search=${encodeURIComponent(q.trim())}`;
    const found: { ref: Ref; rec: Rec }[] = [];
    for (let page = 0; url && page < MAX_PAGES; page++) {
      const { body } = await this.fetchJson(url);
      const b = body as Rec | Rec[] | null;
      const results: Rec[] = Array.isArray(b) ? b : (b?.results ?? []);
      for (const rec of results) {
        const ref = parseRef(String(rec.url ?? ""));
        const label = String(rec.name ?? rec.title ?? "").toLowerCase();
        if (ref && label.includes(needle)) {
          found.push({ ref, rec });
          this.cache.set(`${ref.kind}/${ref.id}`, Promise.resolve(rec));
        }
      }
      url = Array.isArray(b) || !b?.next ? null : this.onBase(String(b.next));
    }
    return found;
  }

  /** A pagination link from the API, moved onto this client's base. */
  private onBase(link: string): string | null {
    const i = link.indexOf("/api/");
    return i < 0 ? null : `${this.base}/${link.slice(i + 5)}`;
  }

  /**
   * A numeric id, or a name to search for. Prefers an exact
   * (case-insensitive) name match, then the first partial match.
   */
  async resolve(kind: Kind, nameOrId: string | number): Promise<{ ref: Ref; rec: Rec }> {
    const s = String(nameOrId ?? "").trim();
    if (!s) throw new TypeError(`give a ${kindLabel(kind)} name or id`);
    if (/^\d+$/.test(s)) {
      const ref = { kind, id: Number(s) };
      const rec = await this.get(kind, ref.id);
      if (!rec) throw new Error(`no ${kindLabel(kind)} with id ${s}`);
      return { ref, rec };
    }
    const hits = await this.search(kind, s);
    if (hits.length === 0) throw new Error(`no ${kindLabel(kind)} matches ${JSON.stringify(s)}`);
    const exact = hits.find((h) => String(h.rec.name ?? h.rec.title).toLowerCase() === s.toLowerCase());
    return exact ?? hits[0];
  }
}

export function kindLabel(kind: Kind): string {
  return { people: "character", planets: "planet", films: "film", species: "species", starships: "starship", vehicles: "vehicle" }[kind];
}

export function labelOf(rec: Rec): string {
  return String(rec.name ?? rec.title ?? "?");
}
