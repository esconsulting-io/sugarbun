"""`uv run agent.py "question"`: the same as `uv run swapi-graph-agent`."""

import sys

from swapi_graph_agent.cli import main

if __name__ == "__main__":
    sys.exit(main())
