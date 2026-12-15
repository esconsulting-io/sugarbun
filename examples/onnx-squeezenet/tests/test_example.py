"""Offline checks: a stand-in model with SqueezeNet's input and output.

The real weights come from fetch_model.py; these tests build a small
deterministic ONNX model with the same signature (float32[1, 3, 224, 224]
in, float32[1, 1000] out), so they need no download. When models/ holds the
real SqueezeNet, the last test runs it too.
"""

from __future__ import annotations

import io
from pathlib import Path

import numpy as np
import onnx
import pytest
from onnx import TensorProto, helper, numpy_helper
from PIL import Image

import sugarbun
from squeezenet_host import SqueezeNetHost

HERE = Path(__file__).resolve().parent.parent


def stand_in_model(path: Path) -> None:
    """GlobalAveragePool -> Flatten -> MatMul: each class scores the image's
    mean color differently, so different images rank differently."""
    w = np.random.default_rng(7).normal(size=(3, 1000)).astype(np.float32) * 4
    graph = helper.make_graph(
        [
            helper.make_node("GlobalAveragePool", ["data"], ["pooled"]),
            helper.make_node("Flatten", ["pooled"], ["flat"]),
            helper.make_node("MatMul", ["flat", "w"], ["scores"]),
        ],
        "stand_in",
        [helper.make_tensor_value_info("data", TensorProto.FLOAT, [1, 3, 224, 224])],
        [helper.make_tensor_value_info("scores", TensorProto.FLOAT, [1, 1000])],
        [numpy_helper.from_array(w, "w")],
    )
    model = helper.make_model(graph, opset_imports=[helper.make_opsetid("", 13)])
    model.ir_version = 8
    onnx.save(model, path)


@pytest.fixture(scope="module")
def files(tmp_path_factory):
    d = tmp_path_factory.mktemp("squeezenet")
    stand_in_model(d / "model.onnx")
    (d / "synset.txt").write_text("".join(f"n{i:08d} class {i}\n" for i in range(1000)))
    images = d / "images"
    images.mkdir()
    for name, color in [("red.png", (220, 30, 30)), ("sky.jpg", (60, 140, 230))]:
        img = Image.new("RGB", (640, 480), color)
        for x in range(0, 640, 40):  # some structure, so resize and crop matter
            img.paste((color[2], color[0], color[1]), (x, 0, x + 20, 480))
        img.save(images / name)
    return d


@pytest.fixture(scope="module")
def host(files):
    return SqueezeNetHost(files / "model.onnx", files / "synset.txt")


@pytest.fixture(scope="module")
def worker(files):
    with sugarbun.Worker.spawn(memory_mb=128, max_body_mb=4) as w:
        w.load(HERE / "classify.ts", allow_read=[str(files / "images")])
        yield w


def run(worker, host, export, path, top=5):
    return worker.call(export, {"path": str(path), "top": top}, host_call=host.host_call,
                       host_stream=host.host_stream, timeout_s=30).value


@pytest.mark.parametrize("image", ["red.png", "sky.jpg"])
def test_tool_matches_direct_inference(worker, host, files, image):
    path = files / "images" / image
    direct = host.classify(path.read_bytes(), 5)
    via_tensors = run(worker, host, "classify", path)
    via_stream = run(worker, host, "classify_stream", path)
    assert [r["id"] for r in via_tensors] == [r["id"] for r in direct]
    for a, b in zip(via_tensors, direct):
        assert a["label"] == b["label"]
        assert a["probability"] == pytest.approx(b["probability"], abs=1e-4)
    assert via_stream == direct


def test_different_images_rank_differently(worker, host, files):
    red = run(worker, host, "classify", files / "images" / "red.png", top=1)
    sky = run(worker, host, "classify", files / "images" / "sky.jpg", top=1)
    assert red[0]["id"] != sky[0]["id"]


def test_the_tool_reads_only_granted_folders(worker, host, files):
    with pytest.raises(sugarbun.GuestError, match="PermissionDenied|not granted|denied"):
        run(worker, host, "classify", files / "model.onnx")


def test_host_validates_every_operation(host):
    good = np.zeros((1, 3, 224, 224), np.float32).tobytes()
    ok = host.host_call("onnx.infer", {"model": "squeezenet", "shape": [1, 3, 224, 224], "dtype": "float32"}, good)
    assert ok.value == {"shape": [1, 1000], "dtype": "float32"} and len(ok.data) == 4000
    bad = [
        ("onnx.infer", {"model": "/etc/passwd", "shape": [1, 3, 224, 224], "dtype": "float32"}, good, "unknown model"),
        ("onnx.infer", {"model": "squeezenet", "shape": [1, 3, 224, 224], "dtype": "float32"}, good[:-4], "bytes"),
        ("onnx.infer", {"model": "squeezenet", "shape": [1, 3, 64, 64], "dtype": "float32"}, good, "does not match"),
        ("onnx.infer", {"model": "squeezenet", "shape": [1, 3, 224, 224], "dtype": "float64"}, good, "float32"),
        ("onnx.infer", {"model": "squeezenet", "shape": [1, 3, 224, 224], "dtype": "float32", "x": 1}, good, "takes"),
        ("image.to_tensor", {"size": 4096}, b"x", "takes"),
        ("imagenet.labels", {"ids": [1000]}, None, "class ids"),
        ("fs.read", {}, None, "denied"),
    ]
    for name, payload, data, needle in bad:
        with pytest.raises(Exception, match=needle):
            host.host_call(name, payload, data)


def test_garbage_image_bytes_reject_the_guest_promise(worker, host, files):
    junk = files / "images" / "junk.png"
    junk.write_bytes(b"not an image")
    with pytest.raises(sugarbun.GuestError, match="must be a JPEG or PNG"):
        run(worker, host, "classify", junk)
    # The worker survives a rejected host call.
    assert run(worker, host, "classify", files / "images" / "red.png", top=1)



def encoded(img: Image.Image, fmt: str) -> bytes:
    buf = io.BytesIO()
    img.save(buf, fmt)
    return buf.getvalue()


def test_host_decodes_only_jpeg_and_png(host):
    small = Image.new("RGB", (32, 32), (10, 200, 10))
    assert host.host_call("image.to_tensor", {"size": 224}, encoded(small, "PNG")).data
    assert host.host_call("image.to_tensor", {"size": 224}, encoded(small, "JPEG")).data
    for fmt in ["GIF", "BMP", "TIFF"]:
        with pytest.raises(ValueError, match="must be a JPEG or PNG"):
            host.host_call("image.to_tensor", {"size": 224}, encoded(small, fmt))


def test_host_refuses_a_huge_picture_before_decoding_it(host):
    # A few hundred KiB on the wire that would decode to 80 M pixels.
    bomb = encoded(Image.new("L", (8944, 8944)), "PNG")
    assert len(bomb) < 1 << 20
    with pytest.raises(ValueError, match="at most 16000000 pixels"):
        host.host_call("image.to_tensor", {"size": 224}, bomb)


REAL = HERE / "models" / "squeezenet1.1-7.onnx"


@pytest.mark.skipif(not REAL.exists(), reason="run fetch_model.py for the real SqueezeNet")
def test_real_squeezenet(files):
    real = SqueezeNetHost(REAL, HERE / "models" / "synset.txt")
    path = files / "images" / "sky.jpg"
    with sugarbun.Worker.spawn(memory_mb=128, max_body_mb=4) as w:
        w.load(HERE / "classify.ts", allow_read=[str(path.parent)])
        out = run(w, real, "classify", path)
    assert len(out) == 5 and 0 < sum(r["probability"] for r in out) <= 1.0001
    assert out == sorted(out, key=lambda r: -r["probability"])
    assert [r["id"] for r in out] == [r["id"] for r in real.classify(path.read_bytes(), 5)]
