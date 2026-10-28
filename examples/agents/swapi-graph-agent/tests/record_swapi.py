"""Record every SWAPI record into tests/fixtures/swapi.json, for the offline
fixture server. Drops `created`, `edited`, and the films' `opening_crawl` to
keep the file small; the tools read none of them.

    uv run python tests/record_swapi.py [https://swapi.dev/api]
"""

import json
import sys
import urllib.request
from pathlib import Path

KINDS = ["people", "planets", "films", "species", "starships", "vehicles"]
DROP = {"created", "edited", "opening_crawl"}
OUT = Path(__file__).parent / "fixtures" / "swapi.json"


def fetch(url: str):
    req = urllib.request.Request(url, headers={"User-Agent": "swapi-graph-agent-recorder"})
    with urllib.request.urlopen(req, timeout=30) as r:
        return json.load(r)


def main(base: str = "https://swapi.dev/api") -> None:
    lines = []
    for kind in KINDS:
        url, recs = f"{base}/{kind}/", []
        while url:
            page = fetch(url)
            recs += page["results"]
            url = page["next"]
        recs.sort(key=lambda r: int(r["url"].rstrip("/").rsplit("/", 1)[1]))
        lines.append(f'"{kind}": [\n' + ",\n".join(
            json.dumps({k: v for k, v in r.items() if k not in DROP}, ensure_ascii=False, sort_keys=True)
            for r in recs) + "\n]")
        print(f"{kind}: {len(recs)}", file=sys.stderr)
    OUT.write_text("{\n" + ",\n".join(lines) + "\n}\n")


if __name__ == "__main__":
    main(*sys.argv[1:])
