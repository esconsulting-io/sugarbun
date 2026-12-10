"""Download SqueezeNet 1.1 and the ImageNet labels from the ONNX Model Zoo.

Both files are pinned to one commit of github.com/onnx/models and checked
against their SHA-256 before they are kept. Run once:

    uv run python fetch_model.py
"""

from __future__ import annotations

import hashlib
import sys
import urllib.request
from pathlib import Path

COMMIT = "c5cae0f1942c8d7727372c7b1f6b485aa39e4421"
BASE = f"https://github.com/onnx/models/raw/{COMMIT}/validated/vision/classification"

FILES = {
    # Apache-2.0, from the ONNX Model Zoo. Opset 7, input float32[1, 3, 224, 224].
    "squeezenet1.1-7.onnx": (
        f"{BASE}/squeezenet/model/squeezenet1.1-7.onnx",
        "1eeff551a67ae8d565ca33b572fc4b66e3ef357b0eb2863bb9ff47a918cc4088",
    ),
    "synset.txt": (
        f"{BASE}/synset.txt",
        "acf75ef0abe89694b19056e0796401068b459c457baa30335f240c7692857355",
    ),
}

MODELS = Path(__file__).resolve().parent / "models"


def fetch(name: str, url: str, sha256: str) -> Path:
    dest = MODELS / name
    if dest.exists() and hashlib.sha256(dest.read_bytes()).hexdigest() == sha256:
        print(f"{name}: already present")
        return dest
    print(f"{name}: downloading {url}")
    with urllib.request.urlopen(url, timeout=60) as r:
        data = r.read()
    got = hashlib.sha256(data).hexdigest()
    if got != sha256:
        sys.exit(f"{name}: SHA-256 mismatch (expected {sha256}, got {got}); not saved")
    MODELS.mkdir(exist_ok=True)
    tmp = dest.with_suffix(dest.suffix + ".part")
    tmp.write_bytes(data)
    tmp.replace(dest)
    print(f"{name}: {len(data)} bytes, SHA-256 verified")
    return dest


def main() -> None:
    for name, (url, sha256) in FILES.items():
        fetch(name, url, sha256)


if __name__ == "__main__":
    main()
