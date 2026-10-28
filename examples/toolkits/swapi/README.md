# Star Wars API toolkit

Seven related tools for the [Star Wars API](https://swapi.dev) in one module. You bundle the module once and load it into one warm worker, and that worker serves every call. Two of the tools return relationship graphs as JSON that a drawing library can load.

`swapi.ts` is the toolkit. Every function it exports is a tool. `client.ts` (the API client) and `graph.ts` (the graph builder) are helpers. The toolkit exports nothing from them, so they are not tools. There are no npm packages.

| Tool | Arguments | Returns |
| --- | --- | --- |
| `search_characters` | `name` | characters whose name contains the text: `id`, `name`, `birth_year`, `gender`, `homeworld_id`, `films` (a count) |
| `get_character` | `character` (a name or an id) | one character, with homeworld, species, films, starships, and vehicles resolved to `{id, name}` |
| `search_planets` | `name` | planets whose name contains the text, with climate, terrain, population, and counts |
| `get_planet` | `planet` (a name or an id) | one planet, with residents and films resolved to `{id, name}` |
| `list_films` | none | the six films in episode order |
| `character_graph` | `character`, `depth` (1 to 3, default 2), `max_nodes` (2 to 250, default 80) | a character's relationship graph |
| `planet_graph` | `planet`, `depth` (1 to 3, default 2), `max_nodes` (2 to 250, default 80) | a planet's relationship graph |

Every tool also takes an optional `api_base`, so you can point it at another mirror or a test server. A host that puts the tools in front of a model should hide `api_base` from the model and set it itself; [the graph agent](../../agents/swapi-graph-agent/README.md) does that.

## Run it

```bash
sugarbun inspect examples/toolkits/swapi/swapi.ts
sugarbun run examples/toolkits/swapi/swapi.ts --export search_characters --allow-net=swapi.dev --args '{"name": "skywalker"}'
sugarbun run examples/toolkits/swapi/swapi.ts --export character_graph --allow-net=swapi.dev \
  --args '{"character": "Luke Skywalker", "depth": 2}'
```

`inspect` runs nothing. It reports the seven tools with their descriptions, an `args_schema` built from the parameter types (`depth?: integer` becomes an optional `{"type": "integer"}`), and the raw JSDoc tags.

Each tool carries `@allowNet swapi.dev`. SugarBun reports that tag and grants nothing from it. The caller passes the grant: `--allow-net=swapi.dev` on the CLI, or `allow_net=["swapi.dev"]` when a worker is loaded. Without a grant, a call fails with `swapi.dev:443 is not a granted host`.

To keep one worker warm for many calls, bundle the toolkit once:

```bash
sugarbun bundle examples/toolkits/swapi/swapi.ts --toolkit -o swapi.sugar
printf '%s\n' \
  '{"op":"load","path":"swapi.sugar","allow_net":["swapi.dev"]}' \
  '{"op":"call","export":"search_planets","args":{"name":"tatoo"}}' \
  '{"op":"call","export":"planet_graph","args":{"planet":"Tatooine","depth":1}}' | sugarbun serve
```

In Python, use `sugarbun.Worker` or `AsyncWorker` with `load(artifact, allow_net=["swapi.dev"])`. Every call then reuses that worker, and each call still gets a fresh JavaScript context.

## The graph schema

`character_graph` and `planet_graph` return networkx's node-link format, with the edges under an `edges` key:

```json
{
  "directed": true,
  "multigraph": false,
  "graph": {
    "name": "Luke Skywalker (character)", "root": "character:1", "tool": "character_graph",
    "depth": 2, "max_nodes": 80, "truncated": false, "source": "https://swapi.dev/api", "requests": 63
  },
  "nodes": [
    {"id": "character:1", "label": "Luke Skywalker", "type": "character", "depth": 0, "root": true, "gender": "male", "birth_year": "19BBY"},
    {"id": "planet:1", "label": "Tatooine", "type": "planet", "depth": 1, "climate": "arid", "terrain": "desert", "population": "200000"},
    {"id": "film:1", "label": "A New Hope", "type": "film", "depth": 1, "episode_id": 4, "release_date": "1977-05-25", "director": "George Lucas"}
  ],
  "edges": [
    {"source": "character:1", "target": "planet:1", "relation": "homeworld"},
    {"source": "character:1", "target": "film:1", "relation": "appears_in"}
  ]
}
```

| Field | Meaning |
| --- | --- |
| `nodes[].id` | `type:swapi_id`, unique in the graph |
| `nodes[].type` | `character`, `planet`, `film`, `species`, `starship`, or `vehicle` |
| `nodes[].depth` | how many expansion steps from the root (0 is the root, which also has `root: true`) |
| other node fields | a few attributes by type: `gender` and `birth_year`; `climate`, `terrain`, and `population`; `episode_id`, `release_date`, and `director`; `classification` and `language`; `model` with `starship_class` or `vehicle_class` |
| `edges[].relation` | `appears_in` (a character, planet, species, starship, or vehicle in a film), `homeworld` (a character or species to a planet), `species` (a character to a species), or `pilots` (a character to a starship or vehicle) |
| `graph.truncated` | true when `max_nodes` stopped the expansion |
| `graph.requests` | how many HTTP requests the call made |

Edges come from the forward links only: a character's `films`, not a film's `characters`. That way each relationship appears once. An edge is drawn whenever both of its ends are in the graph, so neighbors link to each other as well as to the root.

Loading the graph:

- networkx: `nx.node_link_graph(data, directed=True, multigraph=False, edges="edges")`
- d3-force: use `nodes` as is, and pass `edges` as the links (they already have `source` and `target`).
- vis-network: map edges to `{from: source, to: target}` and use `type` as the `group`.
- Cytoscape.js: wrap each node and edge in `{data: ...}`.

### What each depth adds

| Depth | `character_graph` | `planet_graph` |
| --- | --- | --- |
| 1 | the character's films, homeworld, species, starships, and vehicles | the planet's residents and the films it appears in |
| 2 (default) | other characters who share the homeworld or one of those films (homeworld neighbors first) | the residents' other films, and the other planets in all of those films |
| 3 | those characters' homeworlds and species | the residents of those planets |

Nodes are added in that order until `max_nodes`. On swapi.dev, Luke Skywalker at depth 2 comes to 63 nodes and 119 edges from 63 requests, in about 4 seconds. Tatooine at depth 2 comes to 36 nodes and 71 edges.

## The API

The default is `https://swapi.dev/api`. When this was written it served valid TLS to SugarBun's client, answered in about 0.1 s, and supports `?search=` with pages of ten. `https://swapi.info/api` works too: pass it as `api_base` and grant `swapi.info`. swapi.info returns each list as one array and ignores `search`, so the client filters names itself, and the tools return the same results from either mirror.

Records link to each other by absolute URL on the mirror that served them. The client reads only the kind and the id from each link and fetches from its own `api_base`, so a call reaches only the host it was granted. A call keeps at most six requests in flight, under SugarBun's limit of eight. Each call starts with an empty cache, because each call gets a fresh context.

## Tests

The toolkit's tests are in [the graph agent](../../agents/swapi-graph-agent/README.md#tests). They run against a local HTTPS copy of the API built from recorded records, through the same warm worker the agent uses.
