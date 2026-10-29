"""Save a graph a tool returned: the JSON as is, a PNG, and an HTML page.

A graph is the node-link shape the toolkit's *_graph tools return:
``{"directed", "multigraph", "graph": {...}, "nodes": [...], "edges": [...]}``.
networkx reads it with ``nx.node_link_graph(data, edges="edges")``.
"""

from __future__ import annotations

import html
import io
import json
import random
import re
from collections import Counter
from pathlib import Path
from typing import Any

import matplotlib

matplotlib.use("Agg")

import matplotlib.pyplot as plt
import networkx as nx
from PIL import Image

COLORS = {
    "character": "#4C78A8",
    "planet": "#54A24B",
    "film": "#E45756",
    "species": "#B279A2",
    "starship": "#F58518",
    "vehicle": "#EECA3B",
}


def is_graph(value: Any) -> bool:
    return (
        isinstance(value, dict)
        and isinstance(value.get("nodes"), list)
        and isinstance(value.get("edges"), list)
        and all(isinstance(n, dict) and "id" in n for n in value["nodes"])
    )


def to_networkx(graph: dict) -> nx.DiGraph:
    return nx.node_link_graph(graph, directed=True, multigraph=False, edges="edges")


def slug(text: str) -> str:
    return re.sub(r"[^a-z0-9]+", "-", text.lower()).strip("-") or "graph"


def stem(graph: dict) -> str:
    meta = graph.get("graph", {})
    root = next((n for n in graph["nodes"] if n.get("root")), graph["nodes"][0] if graph["nodes"] else {})
    return f"{slug(root.get('label', 'graph'))}-{slug(meta.get('tool', 'graph'))}-d{meta.get('depth', 0)}"


def save_graph(graph: dict, out_dir: Path | str) -> dict[str, str]:
    """Write ``<stem>.json``, ``<stem>.png``, and ``<stem>.html``. Returns their paths."""
    out = Path(out_dir)
    out.mkdir(parents=True, exist_ok=True)
    base = out / stem(graph)
    paths = {"json": base.with_suffix(".json"), "png": base.with_suffix(".png"), "html": base.with_suffix(".html")}
    paths["json"].write_text(json.dumps(graph, indent=2, ensure_ascii=False) + "\n")
    render_png(graph, paths["png"])
    paths["html"].write_text(render_html(graph))
    return {k: str(v) for k, v in paths.items()}


def layout(g: nx.DiGraph) -> dict:
    """Rings by depth (the root in the middle), relaxed by a spring layout.
    Nodes with the same neighbors would land on one spot, so each starts a
    little apart."""
    rings: dict[int, list] = {}
    for n, d in g.nodes(data=True):
        rings.setdefault(d.get("depth", 0), []).append(n)
    shells = [sorted(rings[k], key=lambda n: (g.nodes[n].get("type", ""), n)) for k in sorted(rings)]
    start = nx.shell_layout(g, nlist=shells)
    rng = random.Random(7)
    start = {n: (x + rng.uniform(-0.05, 0.05), y + rng.uniform(-0.05, 0.05)) for n, (x, y) in start.items()}
    return nx.spring_layout(g.to_undirected(), pos=start, seed=7, k=2.2 / max(len(g) ** 0.5, 1), iterations=60)


def render_png(graph: dict, path: Path) -> None:
    g = to_networkx(graph)
    pos = layout(g)
    fig, ax = plt.subplots(figsize=(12, 9), dpi=100)
    nx.draw_networkx_edges(g, pos, ax=ax, edge_color="#999999", alpha=0.35, width=0.7, arrows=False)
    for t, color in COLORS.items():
        ids = [n for n, d in g.nodes(data=True) if d.get("type") == t]
        if not ids:
            continue
        sizes = [900 if g.nodes[n].get("root") else 140 + 40 * min(g.degree(n), 12) for n in ids]
        nx.draw_networkx_nodes(g, pos, nodelist=ids, node_color=color, node_size=sizes, ax=ax,
                               edgecolors="white", linewidths=0.8, label=f"{t} ({len(ids)})")
    # Label everything but the crowd of characters past the first ring.
    labels = {n: d["label"] for n, d in g.nodes(data=True)
              if d.get("depth", 0) <= 1 or d.get("type") != "character" or len(g) <= 30}
    nx.draw_networkx_labels(g, pos, labels=labels, font_size=8, ax=ax)
    meta = graph.get("graph", {})
    title = meta.get("name", "graph")
    note = f"{len(g)} nodes, {g.number_of_edges()} edges, depth {meta.get('depth', '?')}"
    if meta.get("truncated"):
        note += f", capped at {meta.get('max_nodes')} nodes"
    ax.set_title(f"{title}\n{note}", fontsize=12)
    ax.legend(loc="lower left", fontsize=8, frameon=False, markerscale=0.6)
    ax.set_axis_off()
    fig.tight_layout()
    buf = io.BytesIO()
    fig.savefig(buf, format="png")
    plt.close(fig)
    # A 256-color palette keeps the file a few times smaller with no visible change.
    Image.open(buf).convert("RGB").quantize(256).save(path, optimize=True)


VIS_NETWORK = "https://unpkg.com/vis-network@9.1.9/standalone/umd/vis-network.min.js"


def render_html(graph: dict) -> str:
    """An interactive page (vis-network from unpkg) with the graph inlined."""
    nodes = [
        {"id": n["id"], "label": n["label"], "group": n.get("type"), "title": f"{n.get('type')} {n['id']}",
         "value": 3 if n.get("root") else 1}
        for n in graph["nodes"]
    ]
    edges = [{"from": e["source"], "to": e["target"], "title": e["relation"]} for e in graph["edges"]]
    groups = {t: {"color": c} for t, c in COLORS.items()}
    data = json.dumps({"nodes": nodes, "edges": edges, "groups": groups}, ensure_ascii=False).replace("</", "<\\/")
    title = html.escape(graph.get("graph", {}).get("name", "graph"))
    return f"""<!doctype html>
<html><head><meta charset="utf-8"><title>{title}</title>
<script src="{VIS_NETWORK}"></script>
<style>body{{margin:0;font-family:sans-serif}}#g{{width:100vw;height:94vh}}h1{{font-size:16px;margin:8px}}</style>
</head><body><h1>{title}</h1><div id="g"></div>
<script>
const d = {data};
new vis.Network(document.getElementById("g"), {{nodes: d.nodes, edges: d.edges}}, {{
  groups: d.groups, nodes: {{shape: "dot", scaling: {{min: 8, max: 28}}, font: {{size: 12}}}},
  edges: {{arrows: "to", color: {{opacity: 0.4}}, smooth: false}}, physics: {{stabilization: true}}
}});
</script></body></html>
"""


def summarize(graph: dict, saved: dict[str, str]) -> dict:
    """What goes back to the model instead of the whole graph: the counts,
    who is in it, and where it was saved."""
    by_type: dict[str, list[str]] = {}
    for n in graph["nodes"]:
        by_type.setdefault(n.get("type", "?"), []).append(n["label"])
    return {
        "graph": graph.get("graph", {}),
        "node_count": len(graph["nodes"]),
        "edge_count": len(graph["edges"]),
        "edges_by_relation": dict(Counter(e["relation"] for e in graph["edges"])),
        "nodes_by_type": by_type,
        "saved": saved,
    }
