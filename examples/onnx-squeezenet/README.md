# Image classification with SqueezeNet

A sandboxed tool classifies images with [SqueezeNet 1.1](https://github.com/onnx/models/tree/main/validated/vision/classification/squeezenet)
from the ONNX Model Zoo. ONNX Runtime runs on the CPU in the Python host. The tool
never sees the model file or the inference library: it sends bytes and tensors
to the host and gets bytes and tensors back.

| File | What it is |
| --- | --- |
| [`classify.ts`](classify.ts) | The tool: two exports, `classify` and `classify_stream` |
| [`squeezenet_host.py`](squeezenet_host.py) | The host handlers: image decoding, `onnx.infer`, labels, and the stream |
| [`classify.py`](classify.py) | The command line: one warm worker, one call per image |
| [`fetch_model.py`](fetch_model.py) | Downloads the model and labels, pinned to one commit and checked by SHA-256 |
| [`tests/`](tests/test_example.py) | Offline tests against a stand-in model with SqueezeNet's input and output |

## Run it

Build the CLI and point `SUGARBUN_CLI` at it, then from this directory:

```bash
cargo build --release -p sugarbun-cli          # from the repository root
export SUGARBUN_CLI="$PWD/../../target/release/sugarbun"
uv sync
uv run python fetch_model.py                   # 5 MB model + 1000 labels
uv run python classify.py ~/Pictures/cat.jpg --top 3
uv run python classify.py ~/Pictures/cat.jpg --top 3 --stream
```

It needs Python 3.11 or newer. Current `onnxruntime` releases publish no wheels for
Intel Macs, so the example does not install there.

Each call prints the top classes with their probabilities. The worker may read
only the folders of the images you pass.

## How the tool talks to the host

`classify` makes three host calls:

```ts
const image = sugarbun.readBytes(path);
const decoded = await sugarbun.hostCallBytes("image.to_tensor", { size: 224 }, image);
const { value, bytes } = await sugarbun.hostCallBytes(
  "onnx.infer",
  { model: "squeezenet", shape: decoded.value.shape, dtype: "float32" },
  decoded.bytes,
);
const scores = new Float32Array(bytes.buffer, bytes.byteOffset, bytes.byteLength / 4);
```

1. `image.to_tensor`: the encoded image goes in as bytes. The host decodes it
   with Pillow, resizes and crops it to 224×224, and normalizes it the way the
   zoo's preprocessing does. A float32 tensor of shape `[1, 3, 224, 224]` comes
   back (602,112 bytes).
2. `onnx.infer`: the tensor goes in as raw float32 bytes and the model's 1,000
   scores come back the same way. This is the generic inference call. A tool
   that already has numbers, such as pose keypoints or audio features, builds a
   `Float32Array` and goes straight to this step.
3. `imagenet.labels`: a plain JSON host call that turns class ids into names.

The tool computes the softmax and the ranking itself.

`classify_stream` sends the encoded image over one `sugarbun.hostStream`
instead. The host decodes, infers and ranks, and its answer settles the
stream's `result`. A stream suits input that arrives in pieces or is larger
than one host call may carry. Its chunks are at most 64 KiB, and each side
waits when the other is four chunks behind.

## What the host enforces

The tool names a model by an id that the host allowlisted (`squeezenet`), never
by a path. `onnx.infer` accepts only float32 tensors whose shape matches the
model's input, with exactly that many bytes. Images must be JPEG or PNG, at
most 16 MiB, and at most 16 million pixels by their declared size, checked
before Pillow decodes any pixels. Unknown operations are refused. See
[`test_host_validates_every_operation`](tests/test_example.py) and the
image-decoding tests after it.

Inference and image decoding run in the trusted host process, outside the
worker's sandbox and its memory cap, on bytes the guest chose. Anything the
host parses for a guest is attack surface the sandbox no longer covers: an
image decoder bug becomes a bug in your host. That is why the host allows only
two decoders (Pillow would otherwise try every format it knows, and EPS runs
Ghostscript when it is installed) and refuses a picture by its declared size,
so a few hundred KiB cannot make the host allocate hundreds of MiB. Keep those
limits, set ONNX Runtime's thread count (`SqueezeNetHost(..., threads=1)`), and
treat model files as trusted input: only load models you chose. Where you can,
decode untrusted media in the guest or in a separate, limited process
instead.

## Limits

A host call carries JSON plus bytes up to `max_body_mb` (default 1 MiB;
`classify.py` uses 4). `sugarbun.readBytes` has the same cap, so raise
`--max-body-mb` for larger images. Streams are not limited by the body cap.

## Tests

The tests build a deterministic stand-in model with the same signature
(float32 `[1, 3, 224, 224]` in, `[1, 1000]` out), so they run offline. They
check that both tools give the same ranking as calling the host directly,
that the tool cannot read outside its grant, and that the host rejects bad
tensors. With `models/` downloaded, one more test runs the real SqueezeNet.

```bash
uv run pytest -q
```
