// Image classification with SqueezeNet 1.1, run by the host's ONNX Runtime.
//
// The sandboxed tool never sees the model file or the inference library.
// It holds bytes and tensors, and asks the host for three narrow
// operations, all of which the host validates:
//
//   image.to_tensor   encoded image bytes in, a normalized float32 tensor out
//   onnx.infer        a float32 tensor in, the model's output tensor out
//   imagenet.labels   class ids in, class names out (plain JSON)
//
// `classify_stream` does the same job as one host stream: the tool sends
// the encoded image in chunks and the host answers with the ranking.

/** Softmax over raw scores, computed in a numerically stable way. */
function softmax(scores: Float32Array): Float64Array {
  let max = -Infinity;
  for (const s of scores) max = Math.max(max, s);
  const out = new Float64Array(scores.length);
  let sum = 0;
  for (let i = 0; i < scores.length; i++) {
    out[i] = Math.exp(scores[i] - max);
    sum += out[i];
  }
  for (let i = 0; i < out.length; i++) out[i] /= sum;
  return out;
}

function topK(probabilities: Float64Array, k: number): { id: number; p: number }[] {
  return Array.from(probabilities, (p, id) => ({ id, p }))
    .sort((a, b) => b.p - a.p)
    .slice(0, k);
}

function checkTop(top: number): number {
  if (!Number.isInteger(top) || top < 1 || top > 20) {
    throw new RangeError("top must be a whole number from 1 to 20");
  }
  return top;
}

/**
 * Classify an image with SqueezeNet 1.1. The image is decoded and
 * normalized by the host, the tensor goes through the host's generic
 * `onnx.infer`, and the scores are ranked here.
 * @param path An image file the caller granted with allow_read
 * @param top How many classes to return (1 to 20)
 */
export async function classify(path: string, top: number = 5) {
  checkTop(top);
  const image = sugarbun.readBytes(path);

  // Encoded image in, float32 tensor out. A tool that already has its
  // input as numbers (pose keypoints, audio features) skips this step and
  // builds its Float32Array itself.
  const decoded = await sugarbun.hostCallBytes("image.to_tensor", { size: 224 }, image);

  // Tensor in, tensor out. The model is named by an id the host
  // allowlisted, never by a path.
  const { value: out, bytes } = await sugarbun.hostCallBytes(
    "onnx.infer",
    { model: "squeezenet", shape: decoded.value.shape, dtype: "float32" },
    decoded.bytes,
  );
  if (out.dtype !== "float32") throw new TypeError(`unexpected output type ${out.dtype}`);
  const scores = new Float32Array(bytes.buffer, bytes.byteOffset, bytes.byteLength / 4);

  const ranked = topK(softmax(scores), top);
  const labels: string[] = await sugarbun.hostCall("imagenet.labels", {
    ids: ranked.map((r) => r.id),
  });
  return ranked.map((r, i) => ({
    label: labels[i],
    id: r.id,
    probability: Math.round(r.p * 1e4) / 1e4,
  }));
}

/**
 * Classify an image by streaming its encoded bytes to the host, which
 * decodes it, runs SqueezeNet, and answers with the ranking. A stream
 * suits input that arrives in pieces or is larger than one host call may
 * carry.
 * @param path An image file the caller granted with allow_read
 * @param top How many classes to return (1 to 20)
 */
export async function classify_stream(path: string, top: number = 5) {
  checkTop(top);
  const stream = sugarbun.hostStream("squeezenet.classify", { top });
  const writer = stream.writable.getWriter();
  // write() splits this into 64 KiB chunks and waits whenever the host has
  // not caught up, so neither side holds more than a few chunks.
  await writer.write(sugarbun.readBytes(path));
  await writer.close();
  return await stream.result;
}
