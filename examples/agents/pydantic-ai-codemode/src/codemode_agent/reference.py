"""Fixed programs for the demos and tests, written the way the agent is asked to."""

import json

# The answer to DEFAULT_QUESTION in one program: every page of planets, the
# desert ones, then each film they appear in (fetched once each), joined.
_DESERT_FILMS = r"""
export default async function () {
  const getJson = async (url: string) => {
    const r = await fetch(url);
    if (!r.ok) throw new Error(`GET ${url}: HTTP ${r.status}`);
    return r.json();
  };
  // swapi.dev pages with `next`; swapi.info returns one array.
  const all = async (url: string) => {
    const out: any[] = [];
    for (let next: string | null = url; next; ) {
      const page = await getJson(next);
      if (Array.isArray(page)) return page;
      out.push(...page.results);
      next = page.next;
    }
    return out;
  };

  const planets = await all(`${base}/planets/`);
  const desert = planets.filter((p) => /desert/i.test(p.terrain));
  const filmUrls = [...new Set(desert.flatMap((p) => p.films))];
  const films = await Promise.all(filmUrls.map(getJson));
  const title = new Map(filmUrls.map((u, i) => [u, films[i].title]));

  const perFilm = filmUrls.map((u) => {
    const ps = desert.filter((p) => p.films.includes(u));
    return {
      film: title.get(u),
      desertPlanets: ps.map((p) => p.name),
      residents: ps.reduce((n, p) => n + p.residents.length, 0),
    };
  }).sort((a, b) => b.desertPlanets.length - a.desertPlanets.length);

  const most = perFilm[0].desertPlanets.length;
  return {
    planetsScanned: planets.length,
    desertPlanets: desert.map((p) => ({ name: p.name, residents: p.residents.length })),
    topFilms: perFilm.filter((f) => f.desertPlanets.length === most),
    perFilm,
  };
}
"""



def desert_films(base: str) -> str:
    """The program, with the API base written in, as a model would."""
    return f"const base = {json.dumps(base.rstrip('/'))};\n" + _DESERT_FILMS.lstrip()


# Granted only the API host, so this fetch is refused by sugarbun's parent
# process before any connection is made.
OTHER_HOST = r"""
export default async function () {
  const r = await fetch("https://example.com/");
  return { status: r.status };
}
"""
