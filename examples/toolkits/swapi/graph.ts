// The relationship graph the *_graph tools return. Not exported from
// swapi.ts, so nothing here is a tool.
//
// The shape is networkx's node-link format with an "edges" key
// (nx.node_link_graph(data, edges="edges")), and d3, vis-network, and
// Cytoscape take it with a one-line rename:
//
//   {"directed": true, "multigraph": false,
//    "graph": {"name", "root", "tool", "depth", "max_nodes", "truncated", "source", "requests"},
//    "nodes": [{"id": "character:1", "label": "Luke Skywalker", "type": "character", "depth": 0, ...}],
//    "edges": [{"source": "character:1", "target": "film:1", "relation": "appears_in"}]}

import { type Kind, labelOf, type Rec, type Ref, refs, type Swapi } from "./client.ts";

export type NodeType = "character" | "planet" | "film" | "species" | "starship" | "vehicle";
export type GraphNode = { id: string; label: string; type: NodeType; depth: number; [attr: string]: unknown };
export type GraphEdge = { source: string; target: string; relation: string };

const TYPE: Record<Kind, NodeType> = {
  people: "character",
  planets: "planet",
  films: "film",
  species: "species",
  starships: "starship",
  vehicles: "vehicle",
};

const ATTRS: Record<Kind, string[]> = {
  people: ["gender", "birth_year"],
  planets: ["climate", "terrain", "population"],
  films: ["episode_id", "release_date", "director"],
  species: ["classification", "language"],
  starships: ["model", "starship_class"],
  vehicles: ["model", "vehicle_class"],
};

// Edges come only from these fields. The inverse lists (a film's
// "characters", a planet's "residents", a starship's "pilots") say the same
// thing from the other end, so following them too would double every edge.
const FORWARD: Record<Kind, [field: string, relation: string][]> = {
  people: [["homeworld", "homeworld"], ["species", "species"], ["films", "appears_in"], ["starships", "pilots"], ["vehicles", "pilots"]],
  planets: [["films", "appears_in"]],
  species: [["homeworld", "homeworld"], ["films", "appears_in"]],
  starships: [["films", "appears_in"]],
  vehicles: [["films", "appears_in"]],
  films: [],
};

export const MAX_DEPTH = 3;
export const MAX_NODES = 250;

export function nodeId(r: Ref): string {
  return `${TYPE[r.kind]}:${r.id}`;
}

export function bounded(n: unknown, fallback: number, lo: number, hi: number): number {
  const v = Math.trunc(Number(n ?? fallback));
  return Number.isFinite(v) ? Math.min(Math.max(v, lo), hi) : fallback;
}

export class Graph {
  truncated = false;
  private nodes = new Map<string, GraphNode>();
  private records = new Map<string, { ref: Ref; rec: Rec }>();

  constructor(private swapi: Swapi, readonly maxNodes: number) {}

  get size(): number {
    return this.nodes.size;
  }

  has(r: Ref): boolean {
    return this.nodes.has(nodeId(r));
  }

  private put(ref: Ref, rec: Rec, depth: number): boolean {
    const id = nodeId(ref);
    if (this.nodes.has(id)) return true;
    if (this.nodes.size >= this.maxNodes) {
      this.truncated = true;
      return false;
    }
    const node: GraphNode = { id, label: labelOf(rec), type: TYPE[ref.kind], depth };
    for (const a of ATTRS[ref.kind]) if (rec[a] !== undefined) node[a] = rec[a];
    this.nodes.set(id, node);
    this.records.set(id, { ref, rec });
    return true;
  }

  root(ref: Ref, rec: Rec): void {
    this.put(ref, rec, 0);
    this.nodes.get(nodeId(ref))!.root = true;
  }

  /**
   * Fetch and add the records `list` names, in order, until the node cap.
   * Refs already in the graph cost nothing.
   */
  async addAll(list: Ref[], depth: number): Promise<void> {
    const seen = new Set<string>();
    const fresh: Ref[] = [];
    for (const r of list) {
      const id = nodeId(r);
      if (this.nodes.has(id) || seen.has(id)) continue;
      seen.add(id);
      fresh.push(r);
    }
    const room = this.maxNodes - this.nodes.size;
    if (fresh.length > room) this.truncated = true;
    const take = fresh.slice(0, Math.max(room, 0));
    const recs = await this.swapi.getMany(take);
    take.forEach((r, i) => {
      const rec = recs[i];
      if (rec) this.put(r, rec, depth);
    });
  }

  /** Every ref a node's record links to through `fields`. */
  linked(r: Ref, fields: string[]): Ref[] {
    const rec = this.records.get(nodeId(r))?.rec;
    return rec ? fields.flatMap((f) => refs(rec[f])) : [];
  }

  /** Refs of the nodes at one depth and of one kind. */
  at(depth: number, kind?: Kind): Ref[] {
    const out: Ref[] = [];
    for (const [id, { ref }] of this.records) {
      if (this.nodes.get(id)!.depth === depth && (!kind || ref.kind === kind)) out.push(ref);
    }
    return out;
  }

  toJSON(meta: Rec): Rec {
    const edges: GraphEdge[] = [];
    const keys = new Set<string>();
    for (const [source, { ref, rec }] of this.records) {
      for (const [field, relation] of FORWARD[ref.kind]) {
        for (const t of refs(rec[field])) {
          const target = nodeId(t);
          const key = `${source}|${relation}|${target}`;
          if (target === source || !this.nodes.has(target) || keys.has(key)) continue;
          keys.add(key);
          edges.push({ source, target, relation });
        }
      }
    }
    return {
      directed: true,
      multigraph: false,
      graph: { ...meta, max_nodes: this.maxNodes, truncated: this.truncated, source: this.swapi.base, requests: this.swapi.requests },
      nodes: [...this.nodes.values()],
      edges,
    };
  }
}
