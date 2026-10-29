// A Star Wars API toolkit: seven related tools in one module, bundled once
// and served from one warm worker. Every exported function is a tool, its
// JSDoc is the tool's metadata, and its parameter types become args_schema.
// No npm packages; two relative imports.
//
//   sugarbun inspect examples/toolkits/swapi/swapi.ts
//   sugarbun run examples/toolkits/swapi/swapi.ts --export search_characters --allow-net=swapi.dev \
//     --args '{"name": "skywalker"}'
//   sugarbun run examples/toolkits/swapi/swapi.ts --export character_graph --allow-net=swapi.dev \
//     --args '{"character": "Luke Skywalker", "depth": 2}'
//
// Every tool carries `@allowNet swapi.dev`. SugarBun reports that tag and
// grants nothing from it: the host passes the network grant. Each tool takes
// an optional api_base for another mirror (https://swapi.info/api) or a test
// server; the grant has to name that host instead.

import { kindLabel, labelOf, type Rec, type Ref, refs, Swapi } from "./client.ts";
import { bounded, Graph, MAX_DEPTH, MAX_NODES, nodeId } from "./graph.ts";

type integer = number;

function brief(ref: Ref, rec: Rec | null): Rec {
  return { id: ref.id, name: rec ? labelOf(rec) : null };
}

async function briefs(swapi: Swapi, urls: unknown): Promise<Rec[]> {
  const list = refs(urls);
  const recs = await swapi.getMany(list);
  return list.map((r, i) => brief(r, recs[i]));
}

/**
 * Find Star Wars characters whose name contains the text, case-insensitively.
 *
 * @param name Part of a character's name, such as "skywalker"
 * @param api_base SWAPI base URL; leave it out for https://swapi.dev/api
 * @tags starwars, search
 * @category Star Wars
 * @allowNet swapi.dev
 */
export async function search_characters(name: string, api_base?: string) {
  const swapi = new Swapi(api_base);
  const hits = await swapi.search("people", name);
  return hits.map(({ ref, rec }) => ({
    id: ref.id,
    name: rec.name,
    birth_year: rec.birth_year,
    gender: rec.gender,
    homeworld_id: refs(rec.homeworld)[0]?.id ?? null,
    films: refs(rec.films).length,
  }));
}

/**
 * One character's details, with homeworld, species, films, starships, and
 * vehicles resolved to names.
 *
 * @param character A character's name (searched) or numeric SWAPI id
 * @param api_base SWAPI base URL; leave it out for https://swapi.dev/api
 * @tags starwars
 * @category Star Wars
 * @allowNet swapi.dev
 */
export async function get_character(character: string, api_base?: string) {
  const swapi = new Swapi(api_base);
  const { ref, rec } = await swapi.resolve("people", character);
  const [homeworld, species, films, starships, vehicles] = await Promise.all(
    ["homeworld", "species", "films", "starships", "vehicles"].map((f) => briefs(swapi, rec[f])),
  );
  const { name, height, mass, hair_color, skin_color, eye_color, birth_year, gender } = rec;
  return {
    id: ref.id, name, height, mass, hair_color, skin_color, eye_color, birth_year, gender,
    homeworld: homeworld[0] ?? null, species, films, starships, vehicles,
  };
}

/**
 * Find planets whose name contains the text, case-insensitively.
 *
 * @param name Part of a planet's name, such as "tatoo"
 * @param api_base SWAPI base URL; leave it out for https://swapi.dev/api
 * @tags starwars, search
 * @category Star Wars
 * @allowNet swapi.dev
 */
export async function search_planets(name: string, api_base?: string) {
  const swapi = new Swapi(api_base);
  const hits = await swapi.search("planets", name);
  return hits.map(({ ref, rec }) => ({
    id: ref.id,
    name: rec.name,
    climate: rec.climate,
    terrain: rec.terrain,
    population: rec.population,
    residents: refs(rec.residents).length,
    films: refs(rec.films).length,
  }));
}

/**
 * One planet's details, with residents and films resolved to names.
 *
 * @param planet A planet's name (searched) or numeric SWAPI id
 * @param api_base SWAPI base URL; leave it out for https://swapi.dev/api
 * @tags starwars
 * @category Star Wars
 * @allowNet swapi.dev
 */
export async function get_planet(planet: string, api_base?: string) {
  const swapi = new Swapi(api_base);
  const { ref, rec } = await swapi.resolve("planets", planet);
  const [residents, films] = await Promise.all([briefs(swapi, rec.residents), briefs(swapi, rec.films)]);
  const { name, climate, terrain, population, diameter, gravity, orbital_period, rotation_period, surface_water } = rec;
  return {
    id: ref.id, name, climate, terrain, population, diameter, gravity, orbital_period, rotation_period, surface_water,
    residents, films,
  };
}

/**
 * Every film, in episode order, with how many characters and planets each has.
 *
 * @param api_base SWAPI base URL; leave it out for https://swapi.dev/api
 * @tags starwars
 * @category Star Wars
 * @allowNet swapi.dev
 */
export async function list_films(api_base?: string) {
  const swapi = new Swapi(api_base);
  const hits = await swapi.search("films", "");
  return hits
    .map(({ ref, rec }) => ({
      id: ref.id,
      episode_id: rec.episode_id,
      title: rec.title,
      release_date: rec.release_date,
      director: rec.director,
      characters: refs(rec.characters).length,
      planets: refs(rec.planets).length,
    }))
    .sort((a, b) => a.episode_id - b.episode_id);
}

/**
 * A character's relationship graph, ready to draw. Depth 1 is the character's
 * films, homeworld, species, starships, and vehicles. Depth 2 (the default)
 * adds the other characters who share a film or the homeworld. Depth 3 adds
 * those characters' homeworlds and species. Returns {directed, graph, nodes,
 * edges}: node ids are "type:id", edges are {source, target, relation} with
 * relation one of appears_in, homeworld, species, pilots.
 *
 * @param character A character's name (searched) or numeric SWAPI id
 * @param depth How far to expand, 1 to 3 (default 2)
 * @param max_nodes Stop adding nodes at this many, 2 to 250 (default 80); graph.truncated says when it stopped
 * @param api_base SWAPI base URL; leave it out for https://swapi.dev/api
 * @tags starwars, graph
 * @category Star Wars
 * @allowNet swapi.dev
 */
export async function character_graph(character: string, depth?: integer, max_nodes?: integer, api_base?: string) {
  const swapi = new Swapi(api_base);
  const d = bounded(depth, 2, 1, MAX_DEPTH);
  const g = new Graph(swapi, bounded(max_nodes, 80, 2, MAX_NODES));
  const { ref, rec } = await swapi.resolve("people", character);
  g.root(ref, rec);

  await g.addAll(g.linked(ref, ["homeworld", "species", "films", "starships", "vehicles"]), 1);
  if (d >= 2) {
    // Neighbors through the homeworld first: there are fewer of them, and
    // they share more with the root than a crowd scene does.
    const viaHome = g.at(1, "planets").flatMap((p) => g.linked(p, ["residents"]));
    const viaFilms = g.at(1, "films").flatMap((f) => g.linked(f, ["characters"]));
    await g.addAll([...viaHome, ...viaFilms], 2);
  }
  if (d >= 3) {
    await g.addAll(g.at(2, "people").flatMap((p) => g.linked(p, ["homeworld", "species"])), 3);
  }
  return g.toJSON({ name: `${labelOf(rec)} (${kindLabel(ref.kind)})`, root: nodeId(ref), tool: "character_graph", depth: d });
}

/**
 * A planet's relationship graph, ready to draw. Depth 1 is the planet's
 * residents and the films it appears in. Depth 2 (the default) adds the
 * residents' other films and the other planets in all of those films.
 * Depth 3 adds the residents of those planets. Same shape as
 * character_graph.
 *
 * @param planet A planet's name (searched) or numeric SWAPI id
 * @param depth How far to expand, 1 to 3 (default 2)
 * @param max_nodes Stop adding nodes at this many, 2 to 250 (default 80); graph.truncated says when it stopped
 * @param api_base SWAPI base URL; leave it out for https://swapi.dev/api
 * @tags starwars, graph
 * @category Star Wars
 * @allowNet swapi.dev
 */
export async function planet_graph(planet: string, depth?: integer, max_nodes?: integer, api_base?: string) {
  const swapi = new Swapi(api_base);
  const d = bounded(depth, 2, 1, MAX_DEPTH);
  const g = new Graph(swapi, bounded(max_nodes, 80, 2, MAX_NODES));
  const { ref, rec } = await swapi.resolve("planets", planet);
  g.root(ref, rec);

  await g.addAll(g.linked(ref, ["residents", "films"]), 1);
  if (d >= 2) {
    await g.addAll(g.at(1, "people").flatMap((p) => g.linked(p, ["films"])), 2);
    const films = [...g.at(1, "films"), ...g.at(2, "films")];
    await g.addAll(films.flatMap((f) => g.linked(f, ["planets"])), 2);
  }
  if (d >= 3) {
    await g.addAll(g.at(2, "planets").flatMap((p) => g.linked(p, ["residents"])), 3);
  }
  return g.toJSON({ name: `${labelOf(rec)} (${kindLabel(ref.kind)})`, root: nodeId(ref), tool: "planet_graph", depth: d });
}
