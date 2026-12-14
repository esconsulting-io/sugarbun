"""The host side of the SqueezeNet example: ONNX Runtime on the CPU.

The sandboxed tool asks for narrow operations by name. Each handler checks
its payload before doing any work; the tool cannot pick a model file, an
execution provider, or a tensor larger than the model's input.

Everything here runs in the host, outside the sandbox and its memory cap, on
bytes the guest chose. Decoding an image is the riskiest step: it runs native
decoder code, and a small file can declare a huge picture. So the host accepts
only JPEG and PNG, and refuses an image by its declared size before decoding
any pixels.
"""

from __future__ import annotations

import io
from pathlib import Path
from typing import Any, Optional

import numpy as np
import onnxruntime as ort
from PIL import Image

import sugarbun

# ImageNet normalization, from the ONNX Model Zoo's SqueezeNet preprocessing.
MEAN = np.array([0.485, 0.456, 0.406], dtype=np.float32).reshape(3, 1, 1)
STD = np.array([0.229, 0.224, 0.225], dtype=np.float32).reshape(3, 1, 1)

#: The largest encoded image the host will decode.
MAX_IMAGE_BYTES = 16 * 1024 * 1024
#: The largest picture the host will decode, by its declared size: a 4000 x
#: 4000 photo. Checked before decoding, so a small file that declares a huge
#: picture (a decompression bomb) costs nothing. Pillow's own check only
#: raises at twice its limit and otherwise just warns.
MAX_IMAGE_PIXELS = 16_000_000
#: The only decoders the guest's bytes reach. Pillow would otherwise try every
#: format it knows, some of which hand the data to external programs (EPS
#: runs Ghostscript when it is installed).
IMAGE_FORMATS = ("JPEG", "PNG")


def load_labels(path: Path) -> list[str]:
    """ImageNet class names from the zoo's synset.txt ("n01440764 tench, ...")."""
    lines = path.read_text(encoding="utf-8").splitlines()
    labels = [line.split(" ", 1)[1] if " " in line else line for line in lines if line.strip()]
    if len(labels) != 1000:
        raise ValueError(f"{path} has {len(labels)} labels; SqueezeNet has 1000 classes")
    return labels


def to_tensor(image_bytes: bytes, size: int = 224) -> np.ndarray:
    """Decode, resize the short side to 256, center-crop 224, normalize.

    Returns float32 [1, 3, size, size], as the zoo's imagenet_preprocess.py.
    """
    if len(image_bytes) > MAX_IMAGE_BYTES:
        raise ValueError(f"the image is over {MAX_IMAGE_BYTES} bytes")
    try:
        img = Image.open(io.BytesIO(image_bytes), formats=IMAGE_FORMATS)
    except Image.UnidentifiedImageError:
        raise ValueError("the image must be a JPEG or PNG") from None
    with img:
        # Image.open reads only the header; no pixels are decoded yet.
        width, height = img.size
        if width * height > MAX_IMAGE_PIXELS:
            raise ValueError(f"the image is {width}x{height}; at most {MAX_IMAGE_PIXELS} pixels are decoded")
        img.draft("RGB", (size * 2, size * 2))  # cheap JPEG downscale while decoding
        img = img.convert("RGB")
        short = round(size * 256 / 224)
        ratio = short / min(img.size)
        img = img.resize((max(short, round(img.width * ratio)), max(short, round(img.height * ratio))),
                         Image.BILINEAR)
        left, top = (img.width - size) // 2, (img.height - size) // 2
        img = img.crop((left, top, left + size, top + size))
        chw = np.asarray(img, dtype=np.float32).transpose(2, 0, 1) / 255.0
    return ((chw - MEAN) / STD)[np.newaxis].astype(np.float32)


def softmax(x: np.ndarray) -> np.ndarray:
    e = np.exp(x - x.max())
    return e / e.sum()


class SqueezeNetHost:
    """Answers the tool's host calls and streams for one model."""

    def __init__(self, model_path: Path, labels_path: Path, threads: int = 1):
        opts = ort.SessionOptions()
        opts.intra_op_num_threads = threads
        opts.inter_op_num_threads = 1
        session = ort.InferenceSession(str(model_path), opts, providers=["CPUExecutionProvider"])
        # Model ids the tool may name. Paths never cross the boundary.
        self.sessions = {"squeezenet": session}
        self.labels = load_labels(labels_path)

    # -- the operations ---------------------------------------------------

    def infer(self, model: str, shape: list, data: bytes) -> np.ndarray:
        session = self.sessions.get(model)
        if session is None:
            raise PermissionError(f"unknown model {model!r}")
        spec = session.get_inputs()[0]
        if spec.type != "tensor(float)":
            raise TypeError(f"model input is {spec.type}, not float32")
        if not isinstance(shape, list) or len(shape) != len(spec.shape):
            raise ValueError(f"shape must have {len(spec.shape)} dimensions, like {spec.shape}")
        for want, got in zip(spec.shape, shape):
            if not isinstance(got, int) or isinstance(got, bool) or got < 1:
                raise ValueError("shape must be positive whole numbers")
            # Symbolic dimensions (batch) may vary up to a small bound.
            if isinstance(want, int) and got != want:
                raise ValueError(f"shape {shape} does not match the model input {spec.shape}")
            if not isinstance(want, int) and got > 8:
                raise ValueError("at most 8 items per batch")
        expected = int(np.prod(shape)) * 4
        if len(data) != expected:
            raise ValueError(f"a float32 tensor of shape {shape} is {expected} bytes, got {len(data)}")
        x = np.frombuffer(data, dtype=np.float32).reshape(shape)
        out = session.run(None, {spec.name: x})[0]
        return np.asarray(out, dtype=np.float32)

    def classify(self, image_bytes: bytes, top: int) -> list[dict]:
        scores = self.infer("squeezenet", [1, 3, 224, 224], to_tensor(image_bytes).tobytes())
        p = softmax(scores.reshape(-1).astype(np.float64))
        ids = np.argsort(-p)[:top]
        return [{"label": self.labels[i], "id": int(i), "probability": round(float(p[i]), 4)} for i in ids]

    # -- sugarbun handlers ------------------------------------------------

    def host_call(self, name: str, payload: Any, data: Optional[bytes] = None) -> Any:
        if name == "image.to_tensor":
            if data is None or payload != {"size": 224}:
                raise ValueError('image.to_tensor takes {"size": 224} and the image as bytes')
            t = to_tensor(data)
            return sugarbun.HostAnswer({"shape": list(t.shape), "dtype": "float32"}, t.tobytes())
        if name == "onnx.infer":
            if data is None or not isinstance(payload, dict) or set(payload) != {"model", "shape", "dtype"}:
                raise ValueError('onnx.infer takes {"model", "shape", "dtype"} and the tensor as bytes')
            if payload["dtype"] != "float32":
                raise TypeError("only float32 tensors are accepted")
            out = self.infer(payload["model"], payload["shape"], data)
            return sugarbun.HostAnswer({"shape": list(out.shape), "dtype": "float32"}, out.tobytes())
        if name == "imagenet.labels":
            ids = payload.get("ids") if isinstance(payload, dict) else None
            if (not isinstance(ids, list) or len(ids) > 20
                    or not all(isinstance(i, int) and 0 <= i < len(self.labels) for i in ids)):
                raise ValueError("imagenet.labels takes up to 20 class ids from 0 to 999")
            return [self.labels[i] for i in ids]
        raise PermissionError(f"operation {name!r} denied")

    def host_stream(self, name: str, payload: Any, stream: sugarbun.HostStream) -> Any:
        if name != "squeezenet.classify":
            raise PermissionError(f"stream {name!r} denied")
        top = payload.get("top") if isinstance(payload, dict) else None
        if not isinstance(top, int) or not 1 <= top <= 20:
            raise ValueError("top must be a whole number from 1 to 20")
        image = bytearray()
        for chunk in stream:
            image += chunk
            if len(image) > MAX_IMAGE_BYTES:
                raise ValueError(f"the image is over {MAX_IMAGE_BYTES} bytes")
        return self.classify(bytes(image), top)
