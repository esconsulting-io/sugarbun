// Pyodide chooses how to load itself from the runtime it detects, once, when
// its module is evaluated. SugarBun is not Node, not a browser page, and not
// a JavaScript shell, so Pyodide would stop with "Cannot determine runtime
// environment". Of the runtimes it knows, a module web worker is the one
// whose loader suits sugarbun: everything comes in with fetch. Import this
// file before "pyodide".
const g = globalThis as Record<string, unknown>;

class WorkerGlobalScope {
  // Pyodide checks `self instanceof WorkerGlobalScope`.
  static [Symbol.hasInstance](o: unknown) {
    return o === globalThis;
  }
}

g.WorkerGlobalScope ??= WorkerGlobalScope;
g.self ??= globalThis;
// Pyodide resolves its file URLs against `location`. They are absolute here
// (indexURL is the CDN), so the base only has to be a valid URL.
g.location ??= new URL("https://cdn.jsdelivr.net/");
