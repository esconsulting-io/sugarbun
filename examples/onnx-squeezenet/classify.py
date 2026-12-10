"""Classify images with SqueezeNet inside a sugarbun tool.

    uv run python fetch_model.py
    uv run python classify.py path/to/cat.jpg [more.jpg ...] [--stream] [--top 5]

One warm worker loads classify.ts. The tool may read only the images'
folders; everything else it needs comes through the host handlers in
squeezenet_host.py, which run ONNX Runtime on the CPU.
"""

from __future__ import annotations

import argparse
import json
import time
from pathlib import Path

import sugarbun

from squeezenet_host import SqueezeNetHost

HERE = Path(__file__).resolve().parent


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("images", nargs="+", type=Path)
    ap.add_argument("--top", type=int, default=5)
    ap.add_argument("--stream", action="store_true",
                    help="send each image as a host stream instead of host calls with bytes")
    ap.add_argument("--model", type=Path, default=HERE / "models" / "squeezenet1.1-7.onnx")
    ap.add_argument("--labels", type=Path, default=HERE / "models" / "synset.txt")
    ap.add_argument("--max-body-mb", type=int, default=4,
                    help="largest image the tool may read and pass in one host call")
    args = ap.parse_args()

    if not args.model.exists():
        ap.error(f"{args.model} is missing; run `uv run python fetch_model.py` first")
    host = SqueezeNetHost(args.model, args.labels)
    images = [p.resolve() for p in args.images]
    export = "classify_stream" if args.stream else "classify"

    with sugarbun.Worker.spawn(memory_mb=128, max_body_mb=args.max_body_mb) as worker:
        worker.load(HERE / "classify.ts", allow_read=sorted({str(p.parent) for p in images}))
        for image in images:
            started = time.perf_counter()
            result = worker.call(export, {"path": str(image), "top": args.top},
                                 host_call=host.host_call, host_stream=host.host_stream, timeout_s=30)
            ms = (time.perf_counter() - started) * 1000
            print(f"{image.name}  ({ms:.0f} ms, {export})")
            for row in result.value:
                print(f"  {row['probability']:7.2%}  {row['label']}")
            if result.stderr:
                print(json.dumps({"stderr": result.stderr}))


if __name__ == "__main__":
    main()
