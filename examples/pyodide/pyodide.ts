// Run a Python program in Pyodide (CPython compiled to WebAssembly) inside
// sugarbun. The program arrives as `args.code`; run.sh reads it from stdin.
//
// Pyodide is not bundled. Its two JavaScript files are fetched from the
// Pyodide CDN, checked against the SHA-256 hashes below, and evaluated. The
// interpreter's .wasm, the standard library, and packages such as pandas come
// from the same directory, so the only grant is --allow-net=cdn.jsdelivr.net.
// Pyodide checks each package wheel against the sha256 in its own lockfile.

const PYODIDE_VERSION = "314.0.7";
const INDEX_URL = `https://cdn.jsdelivr.net/pyodide/v${PYODIDE_VERSION}/full/`;

/** sha256 of each file in the `pyodide@314.0.7` npm package; the CDN serves the same bytes. */
const SHA256: Record<string, string> = {
  "pyodide.js": "3141b814715a72e59b51b1b18b9ceae5bf19f7c852417e431bb0a34feadf825c",
  "pyodide.asm.mjs": "f7cdc8ece80678ceb712f8e65ebe6d3a83203a180c399865f49612a051693635",
};

type Args = {
  /** The Python program. The value of its last expression is the result. */
  code: string;
  /** Extra Pyodide packages to load. Imports in `code` load on their own. */
  packages?: string[];
};

async function fetchVerified(name: string): Promise<string> {
  const url = INDEX_URL + name;
  const res = await fetch(url);
  if (!res.ok) throw new Error(`${url}: HTTP ${res.status}`);
  const bytes = new Uint8Array(await res.arrayBuffer());
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes));
  const hex = Array.from(digest, (b) => b.toString(16).padStart(2, "0")).join("");
  if (hex !== SHA256[name]) throw new Error(`${url}: sha256 ${hex}, expected ${SHA256[name]}`);
  return new TextDecoder().decode(bytes);
}

/**
 * Pyodide picks its loader from the runtime it detects. SugarBun is not Node,
 * not a browser page, and not a JS shell, so present it as a module web
 * worker: that is the path that loads everything with `fetch`.
 */
function looksLikeAWebWorker() {
  const g = globalThis as any;
  g.WorkerGlobalScope ??= class WorkerGlobalScope {
    static [Symbol.hasInstance](o: unknown) {
      return o === globalThis;
    }
  };
  g.self ??= globalThis;
  g.location ??= new URL(INDEX_URL);
}

/**
 * SugarBun's TextDecoder is UTF-8 only. Emscripten also asks for "utf-16le"
 * (for Python's wide strings), so the module gets this one in its scope.
 */
function TextDecoderWithUtf16(label = "utf-8", options?: TextDecoderOptions) {
  if (label.toLowerCase() !== "utf-16le") return new TextDecoder(label, options);
  return {
    encoding: "utf-16le",
    decode(input: ArrayBufferView) {
      const units = new Uint16Array(input.buffer, input.byteOffset, input.byteLength >> 1);
      let s = "";
      for (let i = 0; i < units.length; i += 8192) {
        s += String.fromCharCode(...units.subarray(i, i + 8192));
      }
      return s;
    },
  };
}

/**
 * In sugarbun, WebAssembly.compile and WebAssembly.instantiate return promises
 * that never settle; the synchronous Module and Instance constructors work.
 * Pyodide's scripts get this WebAssembly, whose async methods use them.
 */
const SyncWebAssembly = Object.create(WebAssembly, {
  compile: { value: async (bytes: BufferSource) => new WebAssembly.Module(bytes) },
  compileStreaming: {
    value: async (res: Response | Promise<Response>) =>
      new WebAssembly.Module(await (await res).arrayBuffer()),
  },
  instantiate: {
    value: async (source: BufferSource | WebAssembly.Module, imports?: WebAssembly.Imports) => {
      if (source instanceof WebAssembly.Module) return new WebAssembly.Instance(source, imports);
      const module = new WebAssembly.Module(source);
      return { module, instance: new WebAssembly.Instance(module, imports) };
    },
  },
  instantiateStreaming: {
    value: async (res: Response | Promise<Response>, imports?: WebAssembly.Imports) => {
      const module = new WebAssembly.Module(await (await res).arrayBuffer());
      return { module, instance: new WebAssembly.Instance(module, imports) };
    },
  },
});

/** SugarBun has no `performance`; Emscripten's clock reads performance.now(). */
const timeOrigin = Date.now();
const performanceNow = { timeOrigin, now: () => Date.now() - timeOrigin };

async function loadPyodideFromCdn(options: Record<string, unknown>) {
  looksLikeAWebWorker();
  const [loader, asm] = await Promise.all([
    fetchVerified("pyodide.js"),
    fetchVerified("pyodide.asm.mjs"),
  ]);
  // pyodide.js is a classic script that defines `var loadPyodide`.
  const loadPyodide = new Function("WebAssembly", `${loader}\nreturn loadPyodide.loadPyodide;`)(
    SyncWebAssembly,
  );
  // pyodide.asm.mjs is an ES module with one default export. Pyodide would
  // load it with import(); hand its factory over as createPyodideModule.
  const createPyodideModule = new Function(
    "WebAssembly",
    "TextDecoder",
    "performance",
    asm
      .replaceAll("import.meta.url", JSON.stringify(INDEX_URL + "pyodide.asm.mjs"))
      .replace(/export default _createPyodideModule;\s*$/, "return _createPyodideModule;"),
  )(SyncWebAssembly, TextDecoderWithUtf16, performanceNow);
  return loadPyodide({ indexURL: INDEX_URL, createPyodideModule, ...options });
}

export default async function (args: Args) {
  if (typeof args?.code !== "string") {
    throw new Error('pass the Python program as {"code": "..."}');
  }
  const stdout: string[] = [];
  const pyodide = await loadPyodideFromCdn({
    stdout: (line: string) => stdout.push(line),
    stderr: (line: string) => console.error(line),
  });
  const progress = { messageCallback: (m: string) => console.error(m) };
  if (args.packages?.length) await pyodide.loadPackage(args.packages, progress);
  await pyodide.loadPackagesFromImports(args.code, progress);

  const value = await pyodide.runPythonAsync(args.code);
  const result = value?.toJs ? value.toJs({ dict_converter: Object.fromEntries }) : value;
  value?.destroy?.();
  return { stdout: stdout.join("\n"), result: result ?? null };
}
