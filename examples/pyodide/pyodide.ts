// Run a Python program with Pyodide (CPython compiled to WebAssembly).
//
//   examples/pyodide/run.sh < examples/pyodide/timeseries.py
//
// The Pyodide JavaScript is bundled from node_modules like any package.
// What it loads at run time, the interpreter's .wasm, the standard library,
// and packages such as pandas, comes from the Pyodide CDN for this exact
// version, which is the setup Pyodide's bundler guide recommends. So the run
// needs --allow-net=cdn.jsdelivr.net and nothing else. Pyodide checks each
// package against the sha256 in its lockfile.
import "./worker-shim.ts";
import { loadPyodide, version } from "pyodide";
import createPyodideModule from "pyodide/pyodide.asm.mjs";

type Args = {
  /** The Python program. The value of its last expression is the result. */
  code: string;
};

export default async function ({ code }: Args) {
  if (typeof code !== "string") throw new TypeError('pass the program as {"code": "..."}');

  const stdout: string[] = [];
  const pyodide = await loadPyodide({
    indexURL: `https://cdn.jsdelivr.net/pyodide/v${version}/full/`,
    // Pyodide would load its Emscripten module with import(url); hand over
    // the bundled one instead.
    createPyodideModule,
    stdout: (line: string) => stdout.push(line),
    stderr: (line: string) => console.error(line),
  });

  // `import pandas` is enough: Pyodide fetches the packages a program imports.
  await pyodide.loadPackagesFromImports(code, {
    messageCallback: (message: string) => console.error(message),
  });

  const value = await pyodide.runPythonAsync(code);
  const result = value?.toJs ? value.toJs({ dict_converter: Object.fromEntries }) : value;
  value?.destroy?.();
  return { stdout: stdout.join("\n"), result: result ?? null };
}
