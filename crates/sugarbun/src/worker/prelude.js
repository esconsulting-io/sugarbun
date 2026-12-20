// sugarbun worker prelude. Evaluated once per worker before the tool.
// Receives the Rust host object and returns the entry points the worker
// calls. The host object is not reachable from guest code afterwards.
(function (host) {
  "use strict";

  const G = globalThis;
  const define = (obj, name, value) =>
    Object.defineProperty(obj, name, { value, writable: true, configurable: true, enumerable: false });

  // ---------------------------------------------------------------- errors

  class DOMException extends Error {
    constructor(message = "", name = "Error") {
      super(message);
      define(this, "name", String(name));
    }
  }

  const NATIVE = { TypeError, RangeError, SyntaxError };
  const DOM_NAMES = new Set([
    "NotSupportedError", "OperationError", "DataError", "InvalidAccessError",
    "QuotaExceededError", "TypeMismatchError", "SyntaxError",
    "InvalidCharacterError", "DataCloneError", "AbortError", "TimeoutError",
  ]);

  // The GLib backend throws plain Error objects carrying a name. Give them
  // their real constructor so `instanceof` works the same on both backends.
  function retype(e) {
    if (!(e instanceof Error) || Object.getPrototypeOf(e) !== Error.prototype) return e;
    if (e.name.startsWith("DOM:")) return new DOMException(e.message, e.name.slice(4));
    const C = NATIVE[e.name];
    if (C) return new C(e.message);
    if (DOM_NAMES.has(e.name)) return new DOMException(e.message, e.name);
    return e;
  }

  const H = {};
  for (const k of Object.keys(host)) {
    const f = host[k];
    H[k] = function (...args) {
      try {
        return f(...args);
      } catch (e) {
        throw retype(e);
      }
    };
  }

  const domError = (name, message) => new DOMException(message, name);

  // ---------------------------------------------------------------- bytes

  function toU8(x, what = "argument") {
    if (x instanceof ArrayBuffer) return new Uint8Array(x).slice();
    if (ArrayBuffer.isView(x)) return new Uint8Array(x.buffer, x.byteOffset, x.byteLength).slice();
    throw new TypeError(`${what} is not an ArrayBuffer or ArrayBufferView`);
  }

  const toArrayBuffer = (u8) => (u8.byteOffset === 0 && u8.byteLength === u8.buffer.byteLength
    ? u8.buffer
    : u8.buffer.slice(u8.byteOffset, u8.byteOffset + u8.byteLength));

  // ---------------------------------------------------------------- console

  function inspect(v, depth, seen) {
    const t = typeof v;
    if (t === "string") return depth === 0 ? v : JSON.stringify(v);
    if (t === "number" || t === "boolean" || v === undefined || v === null) return String(v);
    if (t === "bigint") return `${v}n`;
    if (t === "symbol") return v.toString();
    if (t === "function") return `[Function${v.name ? ": " + v.name : " (anonymous)"}]`;
    if (v instanceof Error) return v.stack ? `${v.name}: ${v.message}\n${v.stack}` : `${v.name}: ${v.message}`;
    if (seen.has(v)) return "[Circular]";
    if (depth > 3) return Array.isArray(v) ? "[Array]" : "[Object]";
    seen.add(v);
    try {
      if (ArrayBuffer.isView(v) && !(v instanceof DataView)) {
        const items = Array.from(v.slice(0, 64), (x) => String(x));
        if (v.length > 64) items.push(`... ${v.length - 64} more`);
        return `${v.constructor.name}(${v.length}) [ ${items.join(", ")} ]`;
      }
      if (Array.isArray(v)) return `[ ${v.map((x) => inspect(x, depth + 1, seen)).join(", ")} ]`;
      if (v instanceof Map) {
        return `Map(${v.size}) { ${Array.from(v, ([k, x]) => `${inspect(k, depth + 1, seen)} => ${inspect(x, depth + 1, seen)}`).join(", ")} }`;
      }
      if (v instanceof Set) return `Set(${v.size}) { ${Array.from(v, (x) => inspect(x, depth + 1, seen)).join(", ")} }`;
      if (v instanceof Date) return v.toISOString();
      if (v instanceof URL) return `URL { ${v.href} }`;
      const keys = Object.keys(v);
      const name = v.constructor && v.constructor !== Object && v.constructor.name ? v.constructor.name + " " : "";
      if (keys.length === 0) return `${name}{}`;
      return `${name}{ ${keys.map((k) => `${/^[A-Za-z_$][\w$]*$/.test(k) ? k : JSON.stringify(k)}: ${inspect(v[k], depth + 1, seen)}`).join(", ")} }`;
    } finally {
      seen.delete(v);
    }
  }

  const format = (args) => args.map((a) => inspect(a, 0, new Set())).join(" ");
  const write = (s) => H.stderr(s + "\n");
  const counts = new Map();
  const console = {
    log: (...a) => write(format(a)),
    info: (...a) => write(format(a)),
    debug: (...a) => write(format(a)),
    warn: (...a) => write(format(a)),
    error: (...a) => write(format(a)),
    trace: (...a) => write(format(["Trace:", ...a]) + "\n" + (new Error().stack || "")),
    dir: (v) => write(inspect(v, 1, new Set())),
    assert: (cond, ...a) => { if (!cond) write(format(["Assertion failed:", ...a])); },
    count: (label = "default") => { const n = (counts.get(label) || 0) + 1; counts.set(label, n); write(`${label}: ${n}`); },
  };
  define(G, "console", console);

  // ---------------------------------------------------------------- text

  if (typeof G.TextEncoder !== "function") {
    class TextEncoder {
      get encoding() { return "utf-8"; }
      encode(input = "") { return H.utf8Encode(String(input)); }
      encodeInto(input, dest) {
        const s = String(input);
        let read = 0, written = 0;
        for (const ch of s) {
          const b = H.utf8Encode(ch);
          if (written + b.length > dest.length) break;
          dest.set(b, written);
          written += b.length;
          read += ch.length;
        }
        return { read, written };
      }
    }
    define(G, "TextEncoder", TextEncoder);
  }

  // Where a streamed chunk can be cut without splitting a UTF-8 sequence.
  function utf8Boundary(u8) {
    const n = u8.length;
    for (let i = n - 1; i >= 0 && i >= n - 3; i--) {
      const b = u8[i];
      if ((b & 0xc0) === 0x80) continue;
      const need = b >= 0xf0 ? 4 : b >= 0xe0 ? 3 : b >= 0xc0 ? 2 : 1;
      return n - i < need ? i : n;
    }
    return n;
  }

  const concatBytes = (list) => {
    let n = 0;
    for (const c of list) n += c.length;
    const out = new Uint8Array(n);
    let o = 0;
    for (const c of list) { out.set(c, o); o += c.length; }
    return out;
  };

  if (typeof G.TextDecoder !== "function") {
    // The WHATWG labels for the encodings sugarbun decodes: UTF-8, both
    // UTF-16s, and windows-1252, which is what "latin1", "ascii", and
    // "iso-8859-1" mean in the Encoding spec. Emscripten and Pyodide decode
    // Python's strings with "utf-16le" and "latin1".
    const ENCODINGS = new Map([
      ...["ansi_x3.4-1968", "ascii", "cp1252", "cp819", "csisolatin1", "ibm819", "iso-8859-1", "iso-ir-100",
        "iso8859-1", "iso88591", "iso_8859-1", "iso_8859-1:1987", "l1", "latin1", "us-ascii", "windows-1252",
        "x-cp1252"].map((l) => [l, "windows-1252"]),
      ...["unicode-1-1-utf-8", "unicode11utf8", "unicode20utf8", "utf-8", "utf8", "x-unicode20utf8"]
        .map((l) => [l, "utf-8"]),
      ...["csunicode", "iso-10646-ucs-2", "ucs-2", "unicode", "unicodefeff", "utf-16", "utf-16le"]
        .map((l) => [l, "utf-16le"]),
      ...["unicodefffe", "utf-16be"].map((l) => [l, "utf-16be"]),
    ]);
    // windows-1252 bytes 0x80-0x9F; every other byte is its own code point.
    const CP1252_HIGH = [
      0x20ac, 0x81, 0x201a, 0x192, 0x201e, 0x2026, 0x2020, 0x2021, 0x2c6, 0x2030, 0x160, 0x2039, 0x152, 0x8d, 0x17d, 0x8f,
      0x90, 0x2018, 0x2019, 0x201c, 0x201d, 0x2022, 0x2013, 0x2014, 0x2dc, 0x2122, 0x161, 0x203a, 0x153, 0x9d, 0x17e, 0x178,
    ];
    function cp1252Decode(u8) {
      const units = new Uint16Array(u8.length);
      for (let i = 0; i < u8.length; i++) {
        const b = u8[i];
        units[i] = b >= 0x80 && b < 0xa0 ? CP1252_HIGH[b - 0x80] : b;
      }
      let s = "";
      for (let i = 0; i < units.length; i += 8192) s += String.fromCharCode.apply(null, units.subarray(i, i + 8192));
      return s;
    }
    const BOMS = {
      "utf-8": [0xef, 0xbb, 0xbf],
      "utf-16le": [0xff, 0xfe],
      "utf-16be": [0xfe, 0xff],
    };
    const isHighSurrogate = (u) => u >= 0xd800 && u <= 0xdbff;

    // UTF-16 code units to a string. Unpaired surrogates become U+FFFD, or
    // throw with `fatal`, as the Encoding spec says.
    function utf16Decode(u8, bigEndian, fatal, trailingByte) {
      const n = u8.length >> 1;
      const units = new Uint16Array(n);
      for (let i = 0, j = 0; i < n; i++, j += 2) {
        units[i] = bigEndian ? (u8[j] << 8) | u8[j + 1] : u8[j] | (u8[j + 1] << 8);
      }
      let s = "";
      for (let i = 0; i < n; i += 8192) s += String.fromCharCode.apply(null, units.subarray(i, i + 8192));
      if (fatal && (trailingByte || !s.isWellFormed())) throw new TypeError("TextDecoder: the encoded data is not valid UTF-16");
      return s.toWellFormed() + (trailingByte ? "�" : "");
    }

    class TextDecoder {
      #encoding; #fatal; #ignoreBOM; #pending = null; #bomSeen = false;
      constructor(label = "utf-8", options = {}) {
        const encoding = ENCODINGS.get(String(label).trim().toLowerCase());
        if (encoding === undefined) {
          throw new RangeError(`TextDecoder: ${JSON.stringify(String(label))} is not supported; use utf-8, utf-16le, utf-16be, or windows-1252`);
        }
        this.#encoding = encoding;
        this.#fatal = !!(options && options.fatal);
        this.#ignoreBOM = !!(options && options.ignoreBOM);
      }
      get encoding() { return this.#encoding; }
      get fatal() { return this.#fatal; }
      get ignoreBOM() { return this.#ignoreBOM; }
      decode(input = undefined, options = {}) {
        const stream = !!(options && options.stream);
        let u8 = input === undefined ? new Uint8Array(0) : toU8(input, "TextDecoder.decode input");
        if (this.#pending) {
          u8 = concatBytes([this.#pending, u8]);
          this.#pending = null;
        }
        // A single-byte encoding has no BOM, no invalid bytes, and nothing
        // to carry over between streamed chunks.
        if (this.#encoding === "windows-1252") return cp1252Decode(u8);
        if (!this.#ignoreBOM && !this.#bomSeen && u8.length > 0) {
          const BOM = BOMS[this.#encoding];
          const prefix = u8.length < BOM.length && u8.every((b, i) => b === BOM[i]);
          if (prefix && stream) {
            this.#pending = u8;
            return "";
          }
          if (u8.length >= BOM.length && BOM.every((b, i) => u8[i] === b)) u8 = u8.slice(BOM.length);
          this.#bomSeen = true;
        }
        if (!stream) this.#bomSeen = false;
        if (this.#encoding === "utf-8") {
          if (stream) {
            const cut = utf8Boundary(u8);
            if (cut < u8.length) {
              this.#pending = u8.slice(cut);
              u8 = u8.slice(0, cut);
            }
          }
          return u8.length ? H.utf8Decode(u8, this.#fatal) : "";
        }
        const bigEndian = this.#encoding === "utf-16be";
        let cut = u8.length & ~1;
        if (stream && cut >= 2) {
          const last = bigEndian ? (u8[cut - 2] << 8) | u8[cut - 1] : u8[cut - 2] | (u8[cut - 1] << 8);
          if (isHighSurrogate(last)) cut -= 2;
        }
        if (stream && cut < u8.length) {
          this.#pending = u8.slice(cut);
          u8 = u8.slice(0, cut);
        }
        return utf16Decode(u8, bigEndian, this.#fatal, !stream && (u8.length & 1) === 1);
      }
    }
    define(G, "TextDecoder", TextDecoder);
  }

  const utf8 = (s) => H.utf8Encode(String(s));
  const fromUtf8 = (u8) => H.utf8Decode(u8, false);

  // ---------------------------------------------------------------- timers

  // Timers run on the worker's job pump. They are bounded by the run
  // deadline: the parent kills the worker when it passes. A throw in a
  // callback fails the run.
  const timers = new Map();
  let nextTimer = 1;
  function addTimer(fn, ms, args, repeat) {
    if (typeof fn !== "function") throw new TypeError("timers take a function; strings are not evaluated");
    const id = nextTimer++;
    let delay = Number(ms);
    if (!(delay > 0)) delay = 0;
    if (repeat && delay < 1) delay = 1;
    timers.set(id, { fn, args, interval: repeat ? delay : null });
    H.timerSchedule(id, delay);
    return id;
  }
  function clearTimer(id) {
    id = Number(id);
    if (timers.delete(id)) H.timerCancel(id);
  }
  function fireTimer(id) {
    const t = timers.get(id);
    if (!t) return;
    if (t.interval !== null) H.timerSchedule(id, t.interval);
    else timers.delete(id);
    try {
      t.fn.apply(undefined, t.args);
    } catch (e) {
      H.fail(...errorParts(e));
    }
  }
  define(G, "setTimeout", (fn, ms, ...args) => addTimer(fn, ms, args, false));
  define(G, "setInterval", (fn, ms, ...args) => addTimer(fn, ms, args, true));
  define(G, "clearTimeout", clearTimer);
  define(G, "clearInterval", clearTimer);
  define(G, "queueMicrotask", (fn) => {
    if (typeof fn !== "function") throw new TypeError("queueMicrotask needs a function");
    Promise.resolve().then(() => {
      try {
        fn();
      } catch (e) {
        H.fail(...errorParts(e));
      }
    });
  });

  // ---------------------------------------------------------------- performance

  // A monotonic clock from the host, in milliseconds since this context was
  // made, at 100-microsecond resolution. No marks, measures, or entries.
  const timeOrigin = Date.now();
  const performance = {
    get timeOrigin() { return timeOrigin; },
    now: () => H.nowMs(),
    toJSON: () => ({ timeOrigin }),
  };
  define(G, "performance", performance);

  // ---------------------------------------------------------------- WebAssembly

  // JavaScriptCore hands the result of an asynchronous WebAssembly compile
  // back through its run loop, which a sugarbun worker does not run, so the
  // engine's WebAssembly.compile and WebAssembly.instantiate promises would
  // never settle. These versions compile with the synchronous constructors
  // and return promises, as the spec's do. A worker runs one tool, so there
  // is no other work for an asynchronous compile to overlap with.
  if (typeof G.WebAssembly === "object" && G.WebAssembly !== null) {
    const WA = G.WebAssembly;
    const { Module, Instance } = WA;
    const compileNow = (bytes) => new Module(bytes);
    const instantiateNow = (source, imports) => {
      if (source instanceof Module) return new Instance(source, imports);
      const module = new Module(source);
      return { module, instance: new Instance(module, imports) };
    };
    const responseBytes = async (source) => {
      const res = await source;
      if (!(res instanceof Response)) throw new TypeError("WebAssembly streaming needs a Response or a promise of one");
      if (!res.ok) throw new TypeError(`WebAssembly streaming: the response status is ${res.status}`);
      return res.arrayBuffer();
    };
    define(WA, "compile", async function compile(bytes) { return compileNow(bytes); });
    define(WA, "instantiate", async function instantiate(source, imports) { return instantiateNow(source, imports); });
    define(WA, "compileStreaming", async function compileStreaming(source) {
      return compileNow(await responseBytes(source));
    });
    define(WA, "instantiateStreaming", async function instantiateStreaming(source, imports) {
      return instantiateNow(await responseBytes(source), imports);
    });
  }

  // ---------------------------------------------------------------- base64

  define(G, "btoa", (data) => {
    const s = String(data);
    const u8 = new Uint8Array(s.length);
    for (let i = 0; i < s.length; i++) {
      const c = s.charCodeAt(i);
      if (c > 255) throw domError("InvalidCharacterError", "btoa: the string contains characters outside of the Latin1 range");
      u8[i] = c;
    }
    return H.b64encode(u8, false);
  });
  define(G, "atob", (data) => H.atob(String(data)));

  // ---------------------------------------------------------------- abort

  const SIGNAL_TOKEN = Symbol("AbortSignal");
  const ABORT = Symbol("abort");

  class AbortSignal {
    #aborted = false;
    #reason = undefined;
    #listeners = [];
    constructor(token) {
      if (token !== SIGNAL_TOKEN) throw new TypeError("Illegal constructor");
      this.onabort = null;
    }
    get aborted() { return this.#aborted; }
    get reason() { return this.#reason; }
    throwIfAborted() { if (this.#aborted) throw this.#reason; }
    addEventListener(type, listener, options) {
      if (type !== "abort" || !listener) return;
      if (this.#listeners.some((l) => l.listener === listener)) return;
      this.#listeners.push({ listener, once: !!(options && typeof options === "object" && options.once) });
    }
    removeEventListener(type, listener) {
      if (type === "abort") this.#listeners = this.#listeners.filter((l) => l.listener !== listener);
    }
    [ABORT](reason) {
      if (this.#aborted) return;
      this.#aborted = true;
      this.#reason = reason === undefined ? domError("AbortError", "This operation was aborted") : reason;
      const event = { type: "abort", target: this, currentTarget: this };
      const listeners = this.#listeners;
      this.#listeners = listeners.filter((l) => !l.once);
      const call = (f) => {
        try {
          if (typeof f === "function") f.call(this, event);
          else if (f && typeof f.handleEvent === "function") f.handleEvent(event);
        } catch (e) {
          H.fail(...errorParts(e));
        }
      };
      call(this.onabort);
      for (const l of listeners) call(l.listener);
    }
    static abort(reason) {
      const s = new AbortSignal(SIGNAL_TOKEN);
      s[ABORT](reason);
      return s;
    }
    static timeout(ms) {
      const s = new AbortSignal(SIGNAL_TOKEN);
      setTimeout(() => s[ABORT](domError("TimeoutError", "The operation timed out.")), ms);
      return s;
    }
    static any(signals) {
      const s = new AbortSignal(SIGNAL_TOKEN);
      const list = Array.from(signals);
      const done = list.find((x) => x.aborted);
      if (done) {
        s[ABORT](done.reason);
        return s;
      }
      for (const x of list) x.addEventListener("abort", () => s[ABORT](x.reason), { once: true });
      return s;
    }
  }

  class AbortController {
    #signal = new AbortSignal(SIGNAL_TOKEN);
    get signal() { return this.#signal; }
    abort(reason) { this.#signal[ABORT](reason); }
  }

  define(G, "AbortSignal", AbortSignal);
  define(G, "AbortController", AbortController);

  // ---------------------------------------------------------------- URL

  const formEncode = (s) => encodeURIComponent(s)
    .replace(/[!'()~]/g, (c) => "%" + c.charCodeAt(0).toString(16).toUpperCase())
    .replace(/%20/g, "+");
  const formDecode = (s) => {
    const t = s.replace(/\+/g, " ");
    try { return decodeURIComponent(t); } catch { return t; }
  };

  const paramsUrl = new WeakMap();

  // Pair iterators read the owner's current list at each position. Unlike a
  // generator, reaching the end does not prevent a later append being read.
  const ITERATOR_PROTOTYPE = Object.getPrototypeOf(Object.getPrototypeOf([][Symbol.iterator]()));
  function livePairIterator(getPairs, kind = "entries") {
    let index = 0;
    const iterator = Object.create(ITERATOR_PROTOTYPE);
    define(iterator, "next", function next() {
      const pairs = getPairs();
      if (index >= pairs.length) return { value: undefined, done: true };
      const [key, value] = pairs[index++];
      return { value: kind === "keys" ? key : kind === "values" ? value : [key, value], done: false };
    });
    return iterator;
  }

  if (typeof G.URLSearchParams !== "function") {
    class URLSearchParams {
      #list = [];
      constructor(init = "") {
        if (init instanceof URLSearchParams) {
          this.#list = init.#list.map(([k, v]) => [k, v]);
        } else if (typeof init === "string" || init === undefined || init === null) {
          this.#parse(init == null ? "" : init);
        } else if (typeof init === "object" && typeof init[Symbol.iterator] === "function") {
          for (const pair of init) {
            const p = Array.from(pair);
            if (p.length !== 2) throw new TypeError("URLSearchParams: each pair needs exactly two items");
            this.#list.push([String(p[0]), String(p[1])]);
          }
        } else if (typeof init === "object") {
          for (const k of Object.keys(init)) this.#list.push([k, String(init[k])]);
        } else {
          this.#parse(String(init));
        }
      }
      #parse(s) {
        this.#list = [];
        if (s.startsWith("?")) s = s.slice(1);
        for (const part of s.split("&")) {
          if (!part) continue;
          const i = part.indexOf("=");
          const k = i < 0 ? part : part.slice(0, i);
          const v = i < 0 ? "" : part.slice(i + 1);
          this.#list.push([formDecode(k), formDecode(v)]);
        }
      }
      #update() {
        const u = paramsUrl.get(this);
        if (u) urlSetSearchFromParams(u, this.toString());
      }
      _reset(s) { this.#parse(s); }
      get size() { return this.#list.length; }
      append(k, v) { this.#list.push([String(k), String(v)]); this.#update(); }
      delete(k, v) {
        k = String(k);
        this.#list = this.#list.filter(([a, b]) => !(a === k && (v === undefined || b === String(v))));
        this.#update();
      }
      get(k) { k = String(k); const e = this.#list.find(([a]) => a === k); return e ? e[1] : null; }
      getAll(k) { k = String(k); return this.#list.filter(([a]) => a === k).map(([, b]) => b); }
      has(k, v) { k = String(k); return this.#list.some(([a, b]) => a === k && (v === undefined || b === String(v))); }
      set(k, v) {
        k = String(k); v = String(v);
        const i = this.#list.findIndex(([a]) => a === k);
        if (i < 0) this.#list.push([k, v]);
        else { this.#list[i] = [k, v]; this.#list = this.#list.filter(([a], j) => j <= i || a !== k); }
        this.#update();
      }
      sort() { this.#list.sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)); this.#update(); }
      forEach(cb, thisArg) { for (const [k, v] of livePairIterator(() => this.#list)) cb.call(thisArg, v, k, this); }
      entries() { return livePairIterator(() => this.#list); }
      keys() { return livePairIterator(() => this.#list, "keys"); }
      values() { return livePairIterator(() => this.#list, "values"); }
      [Symbol.iterator]() { return this.entries(); }
      toString() { return this.#list.map(([k, v]) => `${formEncode(k)}=${formEncode(v)}`).join("&"); }
    }
    define(G, "URLSearchParams", URLSearchParams);
  }

  let urlSetSearchFromParams = () => {};

  if (typeof G.URL !== "function") {
    class URL {
      #c; #params = null;
      constructor(input, base) {
        this.#c = JSON.parse(H.urlParse(String(input), base === undefined ? undefined : String(base)));
      }
      static canParse(input, base) {
        try { new URL(input, base); return true; } catch { return false; }
      }
      static parse(input, base) {
        try { return new URL(input, base); } catch { return null; }
      }
      #set(component, value) {
        this.#c = JSON.parse(H.urlSet(this.#c.href, component, String(value)));
        if (this.#params) this.#params._reset(this.#c.search);
      }
      get href() { return this.#c.href; }
      set href(v) {
        this.#c = JSON.parse(H.urlParse(String(v), undefined));
        if (this.#params) this.#params._reset(this.#c.search);
      }
      get origin() { return this.#c.origin; }
      get protocol() { return this.#c.protocol; }
      set protocol(v) { this.#set("protocol", v); }
      get username() { return this.#c.username; }
      set username(v) { this.#set("username", v); }
      get password() { return this.#c.password; }
      set password(v) { this.#set("password", v); }
      get host() { return this.#c.host; }
      set host(v) { this.#set("host", v); }
      get hostname() { return this.#c.hostname; }
      set hostname(v) { this.#set("hostname", v); }
      get port() { return this.#c.port; }
      set port(v) { this.#set("port", v); }
      get pathname() { return this.#c.pathname; }
      set pathname(v) { this.#set("pathname", v); }
      get search() { return this.#c.search; }
      set search(v) { this.#set("search", v); }
      get hash() { return this.#c.hash; }
      set hash(v) { this.#set("hash", v); }
      get searchParams() {
        if (!this.#params) {
          this.#params = new G.URLSearchParams(this.#c.search);
          paramsUrl.set(this.#params, this);
        }
        return this.#params;
      }
      _setSearchFromParams(s) {
        this.#c = JSON.parse(H.urlSet(this.#c.href, "search", s));
      }
      toString() { return this.href; }
      toJSON() { return this.href; }
    }
    urlSetSearchFromParams = (u, s) => u._setSearchFromParams(s);
    define(G, "URL", URL);
  }

  // ---------------------------------------------------------------- fetch

  const TOKEN = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/;

  class Headers {
    #m = new Map();
    #pairsCache = null;
    constructor(init) {
      if (init == null) return;
      if (init instanceof Headers) {
        init.forEach((v, k) => this.append(k, v));
      } else if (typeof init === "object" && typeof init[Symbol.iterator] === "function") {
        for (const pair of init) {
          const p = Array.from(pair);
          if (p.length !== 2) throw new TypeError("Headers: each pair needs exactly two items");
          this.append(p[0], p[1]);
        }
      } else if (typeof init === "object") {
        for (const k of Object.keys(init)) this.append(k, init[k]);
      } else {
        throw new TypeError("Headers: init must be an object or a list of pairs");
      }
    }
    #name(k) {
      k = String(k);
      if (!TOKEN.test(k)) throw new TypeError(`Headers: invalid header name ${JSON.stringify(k)}`);
      return k.toLowerCase();
    }
    #value(v) {
      v = String(v).replace(/^[\t\n\r ]+|[\t\n\r ]+$/g, "");
      if (/[\0\r\n]/.test(v)) throw new TypeError("Headers: invalid header value");
      return v;
    }
    append(k, v) {
      const n = this.#name(k);
      const list = this.#m.get(n);
      if (list) list.push(this.#value(v));
      else this.#m.set(n, [this.#value(v)]);
      this.#pairsCache = null;
    }
    set(k, v) { this.#m.set(this.#name(k), [this.#value(v)]); this.#pairsCache = null; }
    get(k) { const l = this.#m.get(this.#name(k)); return l ? l.join(", ") : null; }
    getSetCookie() { return (this.#m.get("set-cookie") || []).slice(); }
    has(k) { return this.#m.has(this.#name(k)); }
    delete(k) { this.#m.delete(this.#name(k)); this.#pairsCache = null; }
    forEach(cb, thisArg) { for (const [k, v] of this.entries()) cb.call(thisArg, v, k, this); }
    #pairs() {
      if (this.#pairsCache === null) {
        const pairs = [];
        for (const k of Array.from(this.#m.keys()).sort()) {
          if (k === "set-cookie") for (const v of this.#m.get(k)) pairs.push([k, v]);
          else pairs.push([k, this.#m.get(k).join(", ")]);
        }
        this.#pairsCache = pairs;
      }
      return this.#pairsCache;
    }
    entries() { return livePairIterator(() => this.#pairs()); }
    keys() { return livePairIterator(() => this.#pairs(), "keys"); }
    values() { return livePairIterator(() => this.#pairs(), "values"); }
    [Symbol.iterator]() { return this.entries(); }
  }

  // ---------------------------------------------------------------- streams

  // ReadableStream, WritableStream, and TransformStream come from
  // web-streams-polyfill, evaluated the first time any of these globals is
  // touched. A tool that never uses streams does not pay to parse it.
  const POLYFILL_NAMES = [
    "ReadableStream", "ReadableStreamDefaultReader", "ReadableStreamBYOBReader", "ReadableStreamBYOBRequest",
    "ReadableStreamDefaultController", "ReadableByteStreamController", "WritableStream",
    "WritableStreamDefaultWriter", "WritableStreamDefaultController", "TransformStream",
    "TransformStreamDefaultController", "ByteLengthQueuingStrategy", "CountQueuingStrategy",
  ];
  const STREAM_NAMES = [...POLYFILL_NAMES, "TextEncoderStream", "TextDecoderStream"];
  const lazyGetters = new Map();
  let WS = null;

  function textStreams(TransformStream) {
    class TextEncoderStream {
      #t;
      constructor() {
        let high = "";
        this.#t = new TransformStream({
          transform(chunk, c) {
            let s = high + String(chunk);
            high = "";
            const last = s.charCodeAt(s.length - 1);
            if (last >= 0xd800 && last <= 0xdbff) {
              high = s.slice(-1);
              s = s.slice(0, -1);
            }
            if (s) c.enqueue(utf8(s));
          },
          flush(c) {
            if (high) c.enqueue(new Uint8Array([0xef, 0xbf, 0xbd]));
          },
        });
      }
      get encoding() { return "utf-8"; }
      get readable() { return this.#t.readable; }
      get writable() { return this.#t.writable; }
    }
    class TextDecoderStream {
      #t; #d;
      constructor(label = "utf-8", options = {}) {
        const d = new G.TextDecoder(label, options);
        this.#d = d;
        this.#t = new TransformStream({
          transform(chunk, c) {
            const s = d.decode(toU8(chunk, "TextDecoderStream chunk"), { stream: true });
            if (s) c.enqueue(s);
          },
          flush(c) {
            const s = d.decode();
            if (s) c.enqueue(s);
          },
        });
      }
      get encoding() { return this.#d.encoding; }
      get fatal() { return this.#d.fatal; }
      get ignoreBOM() { return this.#d.ignoreBOM; }
      get readable() { return this.#t.readable; }
      get writable() { return this.#t.writable; }
    }
    return { TextEncoderStream, TextDecoderStream };
  }

  function webStreams() {
    if (WS) return WS;
    const p = H.loadStreams();
    const ws = {};
    for (const n of POLYFILL_NAMES) ws[n] = p[n];
    Object.assign(ws, textStreams(ws.TransformStream));
    WS = ws;
    for (const n of STREAM_NAMES) {
      const d = Object.getOwnPropertyDescriptor(G, n);
      if (d && d.get === lazyGetters.get(n)) define(G, n, ws[n]);
    }
    return WS;
  }

  for (const n of STREAM_NAMES) {
    const get = function () { return webStreams()[n]; };
    lazyGetters.set(n, get);
    Object.defineProperty(G, n, {
      get, set(v) { define(G, n, v); }, configurable: true, enumerable: false,
    });
  }

  const isStream = (x) => x !== null && typeof x === "object" &&
    ((WS !== null && x instanceof WS.ReadableStream) ||
      (typeof x.getReader === "function" && typeof x.pipeTo === "function"));

  function chunkBytes(value) {
    if (value instanceof ArrayBuffer || ArrayBuffer.isView(value)) return toU8(value);
    throw new TypeError("body stream chunks must be Uint8Array, ArrayBuffer, or another ArrayBufferView");
  }

  // One chunk, then close. Nothing is pulled until someone reads.
  function bytesStream(u8) {
    let sent = false;
    return new (webStreams().ReadableStream)({
      pull(c) {
        if (!sent && u8.length) c.enqueue(u8.slice());
        sent = true;
        c.close();
      },
    }, { highWaterMark: 0 });
  }

  // ---------------------------------------------------------------- Blob, File, FormData

  const blobBytes = new WeakMap();

  class Blob {
    #type;
    constructor(parts = [], options = {}) {
      if (parts === null || typeof parts !== "object" || typeof parts[Symbol.iterator] !== "function") {
        throw new TypeError("Blob: parts must be an iterable");
      }
      const list = [];
      for (const p of parts) {
        if (p instanceof Blob) list.push(blobBytes.get(p));
        else if (p instanceof ArrayBuffer || ArrayBuffer.isView(p)) list.push(toU8(p));
        else list.push(utf8(String(p)));
      }
      blobBytes.set(this, concatBytes(list));
      const t = options && options.type !== undefined ? String(options.type) : "";
      this.#type = /^[\x20-\x7e]*$/.test(t) ? t.toLowerCase() : "";
    }
    get size() { return blobBytes.get(this).length; }
    get type() { return this.#type; }
    slice(start = 0, end = undefined, contentType = "") {
      const b = blobBytes.get(this);
      const n = b.length;
      const rel = (x) => {
        x = Math.trunc(Number(x)) || 0;
        return x < 0 ? Math.max(n + x, 0) : Math.min(x, n);
      };
      const s = rel(start);
      const e = end === undefined ? n : rel(end);
      const out = new Blob([], { type: contentType });
      blobBytes.set(out, b.slice(s, Math.max(s, e)));
      return out;
    }
    async arrayBuffer() { return toArrayBuffer(blobBytes.get(this).slice()); }
    async bytes() { return blobBytes.get(this).slice(); }
    async text() { return fromUtf8(blobBytes.get(this)); }
    stream() { return bytesStream(blobBytes.get(this)); }
    get [Symbol.toStringTag]() { return "Blob"; }
  }

  class File extends Blob {
    #name; #lastModified;
    constructor(bits, name, options = {}) {
      if (arguments.length < 2) throw new TypeError("File: needs bits and a name");
      super(bits, options);
      this.#name = String(name);
      const lm = options && options.lastModified !== undefined ? Number(options.lastModified) : Date.now();
      this.#lastModified = Number.isFinite(lm) ? Math.trunc(lm) : 0;
    }
    get name() { return this.#name; }
    get lastModified() { return this.#lastModified; }
    get [Symbol.toStringTag]() { return "File"; }
  }

  function formValue(value, filename) {
    if (!(value instanceof Blob)) return String(value);
    if (value instanceof File && filename === undefined) return value;
    const name = filename !== undefined ? String(filename) : value instanceof File ? value.name : "blob";
    return new File([value], name, {
      type: value.type, lastModified: value instanceof File ? value.lastModified : undefined,
    });
  }

  class FormData {
    #list = [];
    constructor(form) {
      if (form !== undefined) throw new TypeError("FormData: there are no form elements to read from");
    }
    append(name, value, filename) { this.#list.push([String(name), formValue(value, filename)]); }
    set(name, value, filename) {
      name = String(name);
      const entry = [name, formValue(value, filename)];
      const i = this.#list.findIndex(([n]) => n === name);
      if (i < 0) this.#list.push(entry);
      else this.#list = this.#list.filter(([n], j) => j < i || n !== name).toSpliced(i, 0, entry);
    }
    get(name) { name = String(name); const e = this.#list.find(([n]) => n === name); return e ? e[1] : null; }
    getAll(name) { name = String(name); return this.#list.filter(([n]) => n === name).map(([, v]) => v); }
    has(name) { name = String(name); return this.#list.some(([n]) => n === name); }
    delete(name) { name = String(name); this.#list = this.#list.filter(([n]) => n !== name); }
    forEach(cb, thisArg) { for (const [k, v] of livePairIterator(() => this.#list)) cb.call(thisArg, v, k, this); }
    entries() { return livePairIterator(() => this.#list); }
    keys() { return livePairIterator(() => this.#list, "keys"); }
    values() { return livePairIterator(() => this.#list, "values"); }
    [Symbol.iterator]() { return this.entries(); }
    get [Symbol.toStringTag]() { return "FormData"; }
  }

  function encodeMultipart(fd) {
    const boundary = "----sugarbunFormBoundary" + H.randomUUID().replace(/-/g, "");
    const esc = (s) => s.replace(/\r/g, "%0D").replace(/\n/g, "%0A").replace(/"/g, "%22");
    const parts = [];
    for (const [name, value] of fd) {
      const head = `--${boundary}\r\nContent-Disposition: form-data; name="${esc(name)}"`;
      if (typeof value === "string") {
        parts.push(utf8(`${head}\r\n\r\n${value.replace(/\r\n|\r|\n/g, "\r\n")}\r\n`));
      } else {
        parts.push(utf8(`${head}; filename="${esc(value.name)}"\r\nContent-Type: ${value.type || "application/octet-stream"}\r\n\r\n`));
        parts.push(blobBytes.get(value), utf8("\r\n"));
      }
    }
    parts.push(utf8(`--${boundary}--\r\n`));
    return { bytes: concatBytes(parts), type: `multipart/form-data; boundary=${boundary}` };
  }

  function latin1(u8) {
    let s = "";
    for (let i = 0; i < u8.length; i += 8192) s += String.fromCharCode.apply(null, u8.subarray(i, i + 8192));
    return s;
  }
  const latin1ToText = (s) => fromUtf8(Uint8Array.from(s, (c) => c.charCodeAt(0)));

  function parseFormData(u8, type) {
    type = String(type || "");
    const fd = new FormData();
    if (/^application\/x-www-form-urlencoded/i.test(type)) {
      for (const [k, v] of new G.URLSearchParams(fromUtf8(u8))) fd.append(k, v);
      return fd;
    }
    const m = /^multipart\/form-data/i.test(type) && /;\s*boundary=(?:"([^"]+)"|([^;\s]+))/i.exec(type);
    if (!m) throw new TypeError("formData: the content type is not multipart/form-data or application/x-www-form-urlencoded");
    const bad = () => new TypeError("formData: malformed multipart body");
    const boundary = "--" + (m[1] || m[2]);
    const bin = latin1(u8);
    let pos = bin.indexOf(boundary);
    if (pos < 0) throw bad();
    for (;;) {
      pos += boundary.length;
      if (bin.startsWith("--", pos)) break;
      if (bin.startsWith("\r\n", pos)) pos += 2;
      const headEnd = bin.indexOf("\r\n\r\n", pos);
      if (headEnd < 0) throw bad();
      const head = bin.slice(pos, headEnd);
      const next = bin.indexOf("\r\n" + boundary, headEnd + 4);
      if (next < 0) throw bad();
      const content = u8.slice(headEnd + 4, next);
      const disp = (/^content-disposition:[^\r\n]*/im.exec(head) || [""])[0];
      const name = /;\s*name="([^"]*)"/i.exec(disp);
      if (!name) throw bad();
      const filename = /;\s*filename="([^"]*)"/i.exec(disp);
      const ctype = /^content-type:\s*([^\r\n]*)/im.exec(head);
      if (filename) {
        fd.append(latin1ToText(name[1]), new File([content], latin1ToText(filename[1]), { type: ctype ? ctype[1].trim() : "" }));
      } else {
        fd.append(latin1ToText(name[1]), fromUtf8(content));
      }
      pos = next + 2;
    }
    return fd;
  }

  define(G, "Blob", Blob);
  define(G, "File", File);
  define(G, "FormData", FormData);

  // ---------------------------------------------------------------- bodies

  function bodyToBytes(body) {
    if (body == null) return { bytes: null, type: null };
    if (typeof body === "string") return { bytes: utf8(body), type: "text/plain;charset=UTF-8" };
    if (body instanceof G.URLSearchParams) {
      return { bytes: utf8(body.toString()), type: "application/x-www-form-urlencoded;charset=UTF-8" };
    }
    if (body instanceof ArrayBuffer || ArrayBuffer.isView(body)) return { bytes: toU8(body), type: null };
    if (body instanceof Blob) return { bytes: blobBytes.get(body).slice(), type: body.type || null };
    if (body instanceof FormData) return encodeMultipart(body);
    throw new TypeError("body must be a string, ArrayBuffer, typed array, DataView, Blob, FormData, URLSearchParams, or ReadableStream");
  }

  // The body of a Request or Response: buffered bytes, or a guest
  // ReadableStream. `stream` is what `.body` returns, made on first access.
  function makeBody(init) {
    const st = { bytes: null, source: null, type: null, used: false, taken: false, stream: null };
    if (init == null) return st;
    if (isStream(init)) {
      if (init.locked) throw new TypeError("body stream is locked");
      st.source = init;
      return st;
    }
    const b = bodyToBytes(init);
    st.bytes = b.bytes;
    st.type = b.type;
    return st;
  }

  function bodyStream(st) {
    if (st.stream) return st.stream;
    if (st.bytes === null && st.source === null) return null;
    let reader = null;
    const source = st.source;
    st.stream = new (webStreams().ReadableStream)({
      pull(c) {
        st.used = true;
        if (source) {
          reader = reader || source.getReader();
          return reader.read().then(({ done, value }) => {
            if (done) c.close();
            else c.enqueue(chunkBytes(value));
          });
        }
        if (!st.taken && st.bytes.length) c.enqueue(st.bytes.slice());
        st.taken = true;
        c.close();
      },
      cancel(reason) {
        st.used = true;
        if (source) return reader ? reader.cancel(reason) : source.cancel(reason);
      },
    }, { highWaterMark: 0 });
    return st.stream;
  }

  async function consumeBody(st, what, cap = Infinity) {
    if (st.used) throw new TypeError(`${what}: body already used`);
    if (st.stream && st.stream.locked) throw new TypeError(`${what}: body stream is locked`);
    if (!st.source) {
      st.used = true;
      st.taken = true;
      return st.bytes ? st.bytes.slice() : new Uint8Array(0);
    }
    const reader = bodyStream(st).getReader();
    const chunks = [];
    let total = 0;
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      total += value.length;
      if (total > cap) {
        reader.cancel().catch(() => {});
        throw new TypeError(`${what}: request body is over the ${cap}-byte cap (--max-body-mb)`);
      }
      chunks.push(value);
    }
    return concatBytes(chunks);
  }

  function teeBody(st) {
    if (st.used || (st.stream && st.stream.locked)) throw new TypeError("body already used");
    if (!st.source) return makeBody(st.bytes ? st.bytes.slice() : null);
    const [a, b] = bodyStream(st).tee();
    Object.assign(st, makeBody(a));
    return makeBody(b);
  }

  // Body methods shared by Request and Response.
  const bodyMixin = (C, what, state, contentType) => {
    const ds = Object.getOwnPropertyDescriptors({
      get body() { return bodyStream(state(this)); },
      get bodyUsed() { return state(this).used; },
      async arrayBuffer() { return toArrayBuffer(await consumeBody(state(this), what)); },
      async bytes() { return consumeBody(state(this), what); },
      async text() {
        let u8 = await consumeBody(state(this), what);
        if (u8.length >= 3 && u8[0] === 0xef && u8[1] === 0xbb && u8[2] === 0xbf) u8 = u8.slice(3);
        return fromUtf8(u8);
      },
      async json() { return JSON.parse(await this.text()); },
      async blob() { return new Blob([await consumeBody(state(this), what)], { type: contentType(this) || "" }); },
      async formData() { return parseFormData(await consumeBody(state(this), what), contentType(this)); },
    });
    for (const d of Object.values(ds)) d.enumerable = false;
    Object.defineProperties(C.prototype, ds);
  };

  const INTERNAL = Symbol("sugarbun.internal");
  const NULL_BODY_STATUS = [101, 103, 204, 205, 304];

  class Response {
    #b; #status; #statusText; #headers; #url = ""; #redirected = false; #type = "default";
    constructor(body = null, init = {}) {
      init = init || {};
      this.#status = init.status === undefined ? 200 : Number(init.status);
      if (!Number.isInteger(this.#status) || this.#status < 200 || this.#status > 599) {
        if (!init[INTERNAL]) throw new RangeError("Response: status must be between 200 and 599");
      }
      if (body != null && NULL_BODY_STATUS.includes(this.#status)) {
        if (!init[INTERNAL]) throw new TypeError(`Response: a ${this.#status} response cannot have a body`);
        body = null;
      }
      this.#b = init[INTERNAL] && init[INTERNAL].body ? init[INTERNAL].body : makeBody(body);
      this.#statusText = init.statusText === undefined ? "" : String(init.statusText);
      this.#headers = new Headers(init.headers);
      if (this.#b.type && !this.#headers.has("content-type")) this.#headers.set("content-type", this.#b.type);
      if (init[INTERNAL] && init[INTERNAL].url !== undefined) {
        this.#url = init[INTERNAL].url;
        this.#redirected = init[INTERNAL].redirected;
        this.#type = "basic";
      }
    }
    static json(data, init = {}) {
      const h = new Headers(init && init.headers);
      if (!h.has("content-type")) h.set("content-type", "application/json");
      return new Response(JSON.stringify(data), { ...init, headers: h });
    }
    static _body(r) { return r.#b; }
    get status() { return this.#status; }
    get statusText() { return this.#statusText; }
    get ok() { return this.#status >= 200 && this.#status <= 299; }
    get headers() { return this.#headers; }
    get url() { return this.#url; }
    get redirected() { return this.#redirected; }
    get type() { return this.#type; }
    clone() {
      const body = teeBody(this.#b);
      return new Response(null, {
        status: this.#status, statusText: this.#statusText, headers: this.#headers,
        [INTERNAL]: this.#type === "basic"
          ? { url: this.#url, redirected: this.#redirected, body }
          : { body },
      });
    }
  }
  bodyMixin(Response, "Response", (r) => Response._body(r), (r) => r.headers.get("content-type"));

  class Request {
    #url; #method; #headers; #b; #signal = null;
    constructor(input, init = {}) {
      init = init || {};
      if (input instanceof Request) {
        this.#url = input.url; this.#method = input.method;
        this.#headers = new Headers(input.headers);
        this.#b = Request._body(input);
        this.#signal = input._signal();
      } else {
        this.#url = new G.URL(input instanceof G.URL ? input.href : String(input)).href;
        this.#method = "GET"; this.#headers = new Headers(); this.#b = makeBody(null);
      }
      if (init.method !== undefined) this.#method = String(init.method).toUpperCase();
      if (init.headers !== undefined) this.#headers = new Headers(init.headers);
      if (init.signal != null) {
        if (!(init.signal instanceof AbortSignal)) throw new TypeError("signal must be an AbortSignal");
        this.#signal = init.signal;
      }
      if (init.body != null) {
        this.#b = makeBody(init.body);
        if (this.#b.type && !this.#headers.has("content-type")) this.#headers.set("content-type", this.#b.type);
      }
      const hasBody = this.#b.bytes !== null || this.#b.source !== null;
      if (hasBody && (this.#method === "GET" || this.#method === "HEAD")) {
        throw new TypeError("Request with GET/HEAD method cannot have a body");
      }
    }
    static _body(r) { return r.#b; }
    get url() { return this.#url; }
    get method() { return this.#method; }
    get headers() { return this.#headers; }
    get signal() { return this.#signal || new AbortSignal(SIGNAL_TOKEN); }
    _signal() { return this.#signal; }
    clone() {
      const r = new Request(this, { body: null });
      r.#b = teeBody(this.#b);
      return r;
    }
  }
  bodyMixin(Request, "Request", (r) => Request._body(r), (r) => r.headers.get("content-type"));

  const pending = new Map();
  const asTypeError = (e) => (e instanceof TypeError ? e : new TypeError(e && e.message ? e.message : String(e)));

  function fetch(input, init) {
    return new Promise((resolve, reject) => {
      let req;
      try {
        req = new Request(input, init);
      } catch (e) {
        reject(asTypeError(e));
        return;
      }
      const signal = req._signal();
      if (signal && signal.aborted) {
        reject(signal.reason);
        return;
      }
      // A stream body is read to the end here, under the cap, then sent whole.
      consumeBody(Request._body(req), "fetch", H.maxBody()).then((bytes) => {
        if (signal && signal.aborted) {
          reject(signal.reason);
          return;
        }
        const headers = [];
        req.headers.forEach((v, k) => headers.push([k, v]));
        const id = H.fetchSend(JSON.stringify({ method: req.method, url: req.url, headers }), bytes);
        const entry = { resolve, reject, signal, onAbort: null };
        if (signal) {
          // Aborting stops the request in the parent, not just the promise.
          entry.onAbort = () => {
            if (!pending.delete(id)) return;
            H.fetchAbort(id);
            reject(signal.reason);
          };
          signal.addEventListener("abort", entry.onAbort, { once: true });
        }
        pending.set(id, entry);
      }).catch((e) => reject(asTypeError(e)));
    });
  }

  define(G, "Headers", Headers);
  define(G, "Response", Response);
  define(G, "Request", Request);
  define(G, "fetch", fetch);

  function settleFetch(id, ok, metaJson, body, message) {
    const p = pending.get(id);
    if (!p) return;
    pending.delete(id);
    if (p.onAbort) p.signal.removeEventListener("abort", p.onAbort);
    if (!ok) {
      p.reject(new TypeError(`fetch failed: ${message}`));
      return;
    }
    const m = JSON.parse(metaJson);
    p.resolve(new Response(body, {
      status: m.status, statusText: m.status_text, headers: m.headers,
      [INTERNAL]: { url: m.url, redirected: m.redirected },
    }));
  }

  // ---------------------------------------------------------------- crypto

  const keyData = new WeakMap();
  const KEY_TOKEN = Symbol("CryptoKey");

  class CryptoKey {
    #type; #extractable; #algorithm; #usages;
    constructor(token, type, extractable, algorithm, usages, data) {
      if (token !== KEY_TOKEN) throw new TypeError("Illegal constructor");
      this.#type = type;
      this.#extractable = extractable;
      this.#algorithm = Object.freeze(algorithm);
      this.#usages = Object.freeze(usages.slice());
      keyData.set(this, data);
    }
    get type() { return this.#type; }
    get extractable() { return this.#extractable; }
    get algorithm() { return this.#algorithm; }
    get usages() { return this.#usages; }
  }

  const ALGS = ["SHA-256", "SHA-384", "SHA-512", "HMAC", "AES-GCM", "ECDSA"];

  function normalize(alg) {
    const obj = typeof alg === "string" ? { name: alg } : alg;
    if (!obj || typeof obj !== "object" || obj.name === undefined) {
      throw new TypeError("algorithm must be a string or an object with a name");
    }
    const name = ALGS.find((a) => a.toUpperCase() === String(obj.name).toUpperCase());
    if (!name) throw domError("NotSupportedError", `algorithm ${JSON.stringify(String(obj.name))} is not supported`);
    return { ...obj, name };
  }

  function hashName(h) {
    if (h === undefined) throw new TypeError("algorithm needs a hash");
    const n = normalize(h).name;
    if (!n.startsWith("SHA-")) throw domError("NotSupportedError", `${n} is not a hash`);
    return n;
  }

  function checkUsages(usages, allowed, what) {
    const list = Array.from(usages || [], String);
    for (const u of list) {
      if (!allowed.includes(u)) throw domError("SyntaxError", `usage ${JSON.stringify(u)} is not valid for ${what}`);
    }
    return list;
  }

  function requireUsage(key, usage, algName) {
    if (!(key instanceof CryptoKey)) throw new TypeError("key is not a CryptoKey");
    if (key.algorithm.name !== algName) throw domError("InvalidAccessError", `key is for ${key.algorithm.name}, not ${algName}`);
    if (!key.usages.includes(usage)) throw domError("InvalidAccessError", `key does not allow ${usage}`);
  }

  const b64u = (u8) => H.b64encode(u8, true);
  const unb64u = (s) => H.b64decode(String(s), true);
  const SECRET_USAGES = { HMAC: ["sign", "verify"], "AES-GCM": ["encrypt", "decrypt", "wrapKey", "unwrapKey"] };
  const jwkAlg = (alg) => alg.name === "HMAC"
    ? "HS" + alg.hash.name.slice(4)
    : `A${alg.length}GCM`;

  function secretKey(alg, bytes, extractable, usages) {
    if (alg.name === "HMAC") {
      const hash = hashName(alg.hash);
      const length = alg.length === undefined ? bytes.length * 8 : Number(alg.length);
      if (length !== bytes.length * 8) throw domError("DataError", "HMAC length does not match the key");
      if (bytes.length === 0) throw domError("DataError", "HMAC key is empty");
      return new CryptoKey(KEY_TOKEN, "secret", !!extractable, { name: "HMAC", hash: { name: hash }, length },
        checkUsages(usages, SECRET_USAGES.HMAC, "HMAC"), bytes);
    }
    if (bytes.length !== 16 && bytes.length !== 32) {
      throw bytes.length === 24
        ? domError("NotSupportedError", "AES-192 is not supported")
        : domError("DataError", "AES key must be 128 or 256 bits");
    }
    return new CryptoKey(KEY_TOKEN, "secret", !!extractable, { name: "AES-GCM", length: bytes.length * 8 },
      checkUsages(usages, SECRET_USAGES["AES-GCM"], "AES-GCM"), bytes);
  }

  function ecKey(type, extractable, usages, data) {
    const allowed = type === "public" ? ["verify"] : ["sign"];
    return new CryptoKey(KEY_TOKEN, type, !!extractable, { name: "ECDSA", namedCurve: "P-256" },
      checkUsages(usages, allowed, `an ECDSA ${type} key`), data);
  }

  function checkCurve(alg) {
    if (alg.namedCurve !== "P-256") throw domError("NotSupportedError", "only the P-256 curve is supported");
  }

  class SubtleCrypto {
    constructor(token) {
      if (token !== KEY_TOKEN) throw new TypeError("Illegal constructor");
    }

    async digest(algorithm, data) {
      const name = normalize(algorithm).name;
      if (!name.startsWith("SHA-")) throw domError("NotSupportedError", `${name} is not a digest`);
      return toArrayBuffer(H.digest(name, toU8(data, "data")));
    }

    async generateKey(algorithm, extractable, usages) {
      const alg = normalize(algorithm);
      if (alg.name === "HMAC") {
        const hash = hashName(alg.hash);
        const bits = alg.length === undefined ? H.hashBlockLen(hash) * 8 : Number(alg.length);
        if (!bits || bits % 8) throw domError("OperationError", "HMAC length must be a positive multiple of 8");
        const k = secretKey({ ...alg, length: bits }, H.randomBytes(bits / 8), extractable, usages);
        if (k.usages.length === 0) throw domError("SyntaxError", "usages must not be empty");
        return k;
      }
      if (alg.name === "AES-GCM") {
        const bits = Number(alg.length);
        if (bits === 192) throw domError("NotSupportedError", "AES-192 is not supported");
        if (bits !== 128 && bits !== 256) throw domError("OperationError", "AES length must be 128 or 256");
        const k = secretKey(alg, H.randomBytes(bits / 8), extractable, usages);
        if (k.usages.length === 0) throw domError("SyntaxError", "usages must not be empty");
        return k;
      }
      if (alg.name === "ECDSA") {
        checkCurve(alg);
        const list = checkUsages(usages, ["sign", "verify"], "ECDSA");
        const both = H.ecdsaGenerate();
        const priv = both.slice(0, 32);
        const pub = both.slice(32);
        const privateKey = ecKey("private", extractable, list.filter((u) => u === "sign"), priv);
        if (privateKey.usages.length === 0) throw domError("SyntaxError", "an ECDSA key pair needs the sign usage");
        return { publicKey: ecKey("public", true, list.filter((u) => u === "verify"), pub), privateKey };
      }
      throw domError("NotSupportedError", `generateKey does not support ${alg.name}`);
    }

    async importKey(format, keyDataIn, algorithm, extractable, usages) {
      const alg = normalize(algorithm);
      format = String(format);
      if (alg.name === "HMAC" || alg.name === "AES-GCM") {
        let bytes;
        if (format === "raw") bytes = toU8(keyDataIn, "keyData");
        else if (format === "jwk") {
          if (!keyDataIn || keyDataIn.kty !== "oct" || typeof keyDataIn.k !== "string") {
            throw domError("DataError", "expected an oct JWK with k");
          }
          bytes = unb64u(keyDataIn.k);
        } else throw domError("NotSupportedError", `${alg.name} keys import from raw or jwk, not ${format}`);
        return secretKey(alg, bytes, extractable, usages);
      }
      if (alg.name === "ECDSA") {
        checkCurve(alg);
        if (format === "raw") return ecKey("public", extractable, usages, H.ecNormalizePublic(toU8(keyDataIn, "keyData")));
        if (format === "spki") return ecKey("public", extractable, usages, H.ecFromDer("spki", toU8(keyDataIn, "keyData")));
        if (format === "pkcs8") return ecKey("private", extractable, usages, H.ecFromDer("pkcs8", toU8(keyDataIn, "keyData")));
        if (format === "jwk") {
          const j = keyDataIn;
          if (!j || j.kty !== "EC" || j.crv !== "P-256") throw domError("DataError", "expected an EC P-256 JWK");
          if (j.d !== undefined) return ecKey("private", extractable, usages, unb64u(j.d));
          const x = unb64u(j.x), y = unb64u(j.y);
          const pub = new Uint8Array(65);
          pub[0] = 4; pub.set(x, 1); pub.set(y, 33);
          return ecKey("public", extractable, usages, H.ecNormalizePublic(pub));
        }
        throw domError("NotSupportedError", `ECDSA keys import from raw, spki, pkcs8, or jwk, not ${format}`);
      }
      throw domError("NotSupportedError", `importKey does not support ${alg.name}`);
    }

    async exportKey(format, key) {
      if (!(key instanceof CryptoKey)) throw new TypeError("key is not a CryptoKey");
      if (!key.extractable) throw domError("InvalidAccessError", "key is not extractable");
      const data = keyData.get(key);
      format = String(format);
      if (key.type === "secret") {
        if (format === "raw") return toArrayBuffer(data.slice());
        if (format === "jwk") {
          return { kty: "oct", k: b64u(data), alg: jwkAlg(key.algorithm), ext: true, key_ops: key.usages.slice() };
        }
        throw domError("NotSupportedError", `secret keys export to raw or jwk, not ${format}`);
      }
      const pub = key.type === "public" ? data : H.ecPublic(data);
      if (format === "jwk") {
        const j = { kty: "EC", crv: "P-256", x: b64u(pub.slice(1, 33)), y: b64u(pub.slice(33, 65)), ext: true, key_ops: key.usages.slice() };
        if (key.type === "private") j.d = b64u(data);
        return j;
      }
      if (key.type === "public" && format === "raw") return toArrayBuffer(pub.slice());
      if (key.type === "public" && format === "spki") return toArrayBuffer(H.ecToDer("spki", pub));
      if (key.type === "private" && format === "pkcs8") return toArrayBuffer(H.ecToDer("pkcs8", data));
      throw domError("InvalidAccessError", `cannot export an ECDSA ${key.type} key as ${format}`);
    }

    async sign(algorithm, key, data) {
      const alg = normalize(algorithm);
      requireUsage(key, "sign", alg.name);
      if (alg.name === "HMAC") return toArrayBuffer(H.hmacSign(key.algorithm.hash.name, keyData.get(key), toU8(data, "data")));
      if (alg.name === "ECDSA") return toArrayBuffer(H.ecdsaSign(hashName(alg.hash), keyData.get(key), toU8(data, "data")));
      throw domError("NotSupportedError", `sign does not support ${alg.name}`);
    }

    async verify(algorithm, key, signature, data) {
      const alg = normalize(algorithm);
      requireUsage(key, "verify", alg.name);
      if (alg.name === "HMAC") {
        return H.hmacVerify(key.algorithm.hash.name, keyData.get(key), toU8(signature, "signature"), toU8(data, "data"));
      }
      if (alg.name === "ECDSA") {
        return H.ecdsaVerify(hashName(alg.hash), keyData.get(key), toU8(signature, "signature"), toU8(data, "data"));
      }
      throw domError("NotSupportedError", `verify does not support ${alg.name}`);
    }

    async encrypt(algorithm, key, data) { return this.#aes(true, algorithm, key, data); }
    async decrypt(algorithm, key, data) { return this.#aes(false, algorithm, key, data); }

    #aes(encrypt, algorithm, key, data) {
      const alg = normalize(algorithm);
      if (alg.name !== "AES-GCM") throw domError("NotSupportedError", `${encrypt ? "encrypt" : "decrypt"} does not support ${alg.name}`);
      requireUsage(key, encrypt ? "encrypt" : "decrypt", "AES-GCM");
      if (alg.iv === undefined) throw new TypeError("AES-GCM needs an iv");
      const aad = alg.additionalData === undefined ? new Uint8Array(0) : toU8(alg.additionalData, "additionalData");
      const tag = alg.tagLength === undefined ? 128 : Number(alg.tagLength);
      return toArrayBuffer(H.aesGcm(encrypt, keyData.get(key), toU8(alg.iv, "iv"), toU8(data, "data"), aad, tag));
    }
  }

  const INTEGER_ARRAYS = [Int8Array, Uint8Array, Uint8ClampedArray, Int16Array, Uint16Array, Int32Array, Uint32Array,
    typeof BigInt64Array === "function" ? BigInt64Array : null,
    typeof BigUint64Array === "function" ? BigUint64Array : null].filter(Boolean);

  const subtle = new SubtleCrypto(KEY_TOKEN);
  const crypto = {
    get subtle() { return subtle; },
    getRandomValues(array) {
      if (!INTEGER_ARRAYS.some((C) => array instanceof C)) {
        throw domError("TypeMismatchError", "getRandomValues needs an integer typed array");
      }
      if (array.byteLength > 65536) {
        throw domError("QuotaExceededError", `getRandomValues is capped at 65536 bytes, got ${array.byteLength}`);
      }
      new Uint8Array(array.buffer, array.byteOffset, array.byteLength).set(H.randomBytes(array.byteLength));
      return array;
    },
    randomUUID() { return H.randomUUID(); },
  };
  define(G, "crypto", crypto);
  define(G, "CryptoKey", CryptoKey);
  define(G, "SubtleCrypto", SubtleCrypto);
  define(G, "DOMException", DOMException);

  // ---------------------------------------------------------------- structuredClone

  const PLATFORM = [Headers, Request, Response, AbortSignal, AbortController, G.URL, G.URLSearchParams,
    G.TextEncoder, G.TextDecoder, SubtleCrypto, CryptoKey, FormData, Promise, WeakMap, WeakSet,
    typeof WeakRef === "function" ? WeakRef : null].filter(Boolean);
  const isPlatform = (v) => PLATFORM.some((C) => v instanceof C) ||
    (WS !== null && STREAM_NAMES.some((n) => v instanceof WS[n]));
  const ERRORS = { EvalError, RangeError, ReferenceError, SyntaxError, TypeError, URIError };

  function structuredClone(value, options) {
    const memo = new Map();
    const fail = (what) => domError("DataCloneError", `${what} could not be cloned`);
    const clone = (v) => {
      if (typeof v === "symbol") throw fail("a Symbol");
      if (typeof v === "function") throw fail(v.name ? `function ${v.name}` : "a function");
      if (v === null || typeof v !== "object") return v;
      if (memo.has(v)) return memo.get(v);
      const keep = (out) => { memo.set(v, out); return out; };
      if (v instanceof File) return keep(new File([v], v.name, { type: v.type, lastModified: v.lastModified }));
      if (v instanceof Blob) return keep(new Blob([v], { type: v.type }));
      if (isPlatform(v)) throw fail(v.constructor && v.constructor.name || "an object");
      if (Array.isArray(v)) {
        const out = keep(new Array(v.length));
        for (const k of Object.keys(v)) out[k] = clone(v[k]);
        return out;
      }
      if (v instanceof Date) return keep(new Date(v.getTime()));
      if (v instanceof RegExp) return keep(new RegExp(v.source, v.flags));
      if (v instanceof ArrayBuffer) return keep(v.slice(0));
      if (ArrayBuffer.isView(v)) {
        const buf = clone(v.buffer);
        return keep(v instanceof DataView
          ? new DataView(buf, v.byteOffset, v.byteLength)
          : new v.constructor(buf, v.byteOffset, v.length));
      }
      if (v instanceof Map) {
        const out = keep(new Map());
        for (const [k, x] of v) out.set(clone(k), clone(x));
        return out;
      }
      if (v instanceof Set) {
        const out = keep(new Set());
        for (const x of v) out.add(clone(x));
        return out;
      }
      if (v instanceof Error) {
        const C = ERRORS[v.name] || Error;
        const out = keep(new C(String(v.message)));
        if ("cause" in v) out.cause = clone(v.cause);
        if (typeof v.stack === "string") define(out, "stack", v.stack);
        return out;
      }
      if (v instanceof Boolean || v instanceof Number || v instanceof String) return keep(Object(v.valueOf()));
      const out = keep({});
      for (const k of Object.keys(v)) out[k] = clone(v[k]);
      return out;
    };
    return clone(value);
  }
  define(G, "structuredClone", structuredClone);

  // ---------------------------------------------------------------- sugarbun

  // Host calls: a named request with a JSON payload (and optionally one
  // binary attachment), answered by the embedder's callback. What the names
  // mean is the embedder's business.
  const STREAM_CHUNK = 64 * 1024;
  const STREAM_WINDOW = 4;
  const hostPending = new Map();

  function hostJson(payload) {
    const json = JSON.stringify(payload === undefined ? null : payload);
    if (json === undefined) throw new TypeError("the host call payload has no JSON form");
    return json;
  }

  function hostRequest(name, payload, bytes, wantBytes) {
    let id;
    try {
      const json = hostJson(payload);
      const u8 = bytes === undefined || bytes === null ? undefined : toU8(bytes, "bytes");
      id = H.hostSend(String(name), json, u8);
    } catch (e) {
      return Promise.reject(e);
    }
    return new Promise((resolve, reject) => hostPending.set(id, { resolve, reject, wantBytes }));
  }

  // Resolves to the host's JSON answer. A host that answers with bytes
  // rejects it: use hostCallBytes to receive them.
  const hostCall = (name, payload = null, bytes = undefined) =>
    hostRequest(name, payload, bytes, false);
  // Resolves to { value, bytes }; bytes is empty when the host sent none.
  const hostCallBytes = (name, payload = null, bytes = undefined) =>
    hostRequest(name, payload, bytes, true);

  function settleHost(id, ok, text, bytes) {
    const p = hostPending.get(id);
    if (!p) return;
    hostPending.delete(id);
    if (p.stream) p.stream.finish(ok, text);
    if (!ok) {
      p.reject(new Error(text));
      return;
    }
    let value;
    try {
      value = JSON.parse(text);
    } catch (e) {
      p.reject(new TypeError("the host answered with invalid JSON"));
      return;
    }
    if (p.wantBytes) {
      p.resolve({ value, bytes: bytes === undefined ? new Uint8Array(0) : bytes });
    } else if (bytes !== undefined) {
      p.reject(new TypeError("the host answered with bytes; use sugarbun.hostCallBytes to receive them"));
    } else {
      p.resolve(value);
    }
  }

  // A host stream: bytes flow both ways in chunks of at most STREAM_CHUNK,
  // each direction limited to STREAM_WINDOW unacknowledged chunks, and the
  // host's final JSON answer settles `result`. The answer also ends the
  // readable side and fails further writes. Cancelling the readable side or
  // aborting the writable side aborts the whole stream on the host, so both
  // directions end here too: neither side may look open while the host has
  // stopped listening.
  function hostStream(name, payload = null) {
    const json = hostJson(payload);
    const S = webStreams();
    const id = H.streamOpen(String(name), json);

    let credit = STREAM_WINDOW;
    let creditWaiters = [];
    let finished = false;
    let failure = null;
    const inbox = [];
    let pullWaiter = null;
    let aborted = null;
    const ended = () => aborted || failure || new TypeError("the host already answered this stream");

    // readable.cancel() and writer.abort() both land here.
    function abortStream() {
      if (finished || aborted) return;
      aborted = new TypeError("the stream was aborted; cancelling the readable side or aborting the writable side ends both");
      H.streamAbort(id);
      inbox.length = 0;
      const waiters = creditWaiters;
      creditWaiters = [];
      for (const w of waiters) w.reject(aborted);
      if (pullWaiter) {
        const w = pullWaiter;
        pullWaiter = null;
        w(null);
      }
    }

    let resolveResult, rejectResult;
    const result = new Promise((resolve, reject) => {
      resolveResult = resolve;
      rejectResult = reject;
    });

    const control = {
      credit(n) {
        credit += n;
        while (credit > 0 && creditWaiters.length > 0) {
          credit--;
          creditWaiters.shift().resolve();
        }
      },
      chunk(u8) {
        if (aborted) return; // sent before the host saw the abort
        if (pullWaiter) {
          const w = pullWaiter;
          pullWaiter = null;
          w(u8);
        } else {
          inbox.push(u8);
        }
      },
      finish(ok, text) {
        finished = true;
        if (!ok) failure = new Error(text);
        const waiters = creditWaiters;
        creditWaiters = [];
        for (const w of waiters) w.reject(ended());
        if (pullWaiter) {
          const w = pullWaiter;
          pullWaiter = null;
          w(null);
        }
      },
    };

    function takeCredit() {
      if (finished || aborted) return Promise.reject(ended());
      if (credit > 0) {
        credit--;
        return Promise.resolve();
      }
      return new Promise((resolve, reject) => creditWaiters.push({ resolve, reject }));
    }

    const writable = new S.WritableStream({
      async write(chunk) {
        const u8 = typeof chunk === "string" ? utf8(chunk) : toU8(chunk, "chunk");
        for (let off = 0; off < u8.length; off += STREAM_CHUNK) {
          await takeCredit();
          if (finished || aborted) throw ended();
          H.streamChunk(id, u8.slice(off, off + STREAM_CHUNK));
        }
      },
      close() {
        if (aborted) throw aborted;
        if (!finished) H.streamEnd(id);
      },
      abort() {
        abortStream();
      },
    });

    // highWaterMark 0: a chunk leaves the inbox only when the guest reads,
    // and only then is its credit returned to the host.
    const readable = new S.ReadableStream({
      pull(controller) {
        const deliver = (u8) => {
          if (u8 === null) {
            if (aborted || failure) controller.error(aborted || failure);
            else controller.close();
            return;
          }
          controller.enqueue(u8);
          if (!finished && !aborted) H.streamCredit(id, 1);
        };
        if (aborted) return deliver(null);
        if (inbox.length > 0) return deliver(inbox.shift());
        if (finished) return deliver(null);
        return new Promise((resolve) => {
          pullWaiter = (u8) => {
            deliver(u8);
            resolve();
          };
        });
      },
      cancel() {
        abortStream();
      },
    }, { highWaterMark: 0 });

    hostPending.set(id, { resolve: resolveResult, reject: rejectResult, wantBytes: false, stream: control });
    return Object.freeze({ writable, readable, result });
  }

  function streamChunk(id, u8) {
    const p = hostPending.get(id);
    if (p && p.stream) p.stream.chunk(u8);
  }

  function streamCredit(id, n) {
    const p = hostPending.get(id);
    if (p && p.stream) p.stream.credit(n);
  }

  function writeMode(opts) {
    if (opts === undefined || opts === null) return "create";
    if (typeof opts !== "object") throw new TypeError("options must be an object");
    const mode = opts.mode === undefined ? "create" : opts.mode;
    if (mode !== "create" && mode !== "overwrite") {
      throw new TypeError('mode must be "create" or "overwrite"');
    }
    return mode;
  }

  function flag(opts, name) {
    if (opts === undefined || opts === null) return false;
    if (typeof opts !== "object") throw new TypeError("options must be an object");
    return Boolean(opts[name]);
  }

  const sugarbun = Object.freeze({
    env: Object.freeze({ get: (name) => H.envGet(String(name)) }),
    readText: (path) => H.readText(String(path)),
    readBytes: (path) => H.readBytes(String(path)),
    writeText: (path, text, opts) => {
      H.writeFile(String(path), utf8(text), writeMode(opts));
    },
    writeBytes: (path, data, opts) => {
      H.writeFile(String(path), toU8(data, "data"), writeMode(opts));
    },
    mkdir: (path, opts) => {
      H.mkdir(String(path), flag(opts, "recursive"));
    },
    appendText: (path, text) => {
      H.appendFile(String(path), utf8(text));
    },
    appendBytes: (path, data) => {
      H.appendFile(String(path), toU8(data, "data"));
    },
    insertLines: (path, line, text) => {
      if (typeof line !== "number" || !Number.isInteger(line) || line < 1) {
        throw new RangeError("line must be a whole number of at least 1");
      }
      return { lines: H.insertLines(String(path), line, String(text)) };
    },
    remove: (path, opts) => {
      H.remove(String(path), flag(opts, "recursive"));
    },
    rename: (from, to, opts) => {
      H.rename(String(from), String(to), flag(opts, "overwrite"));
    },
    hostCall,
    hostCallBytes,
    hostStream,
  });
  define(G, "sugarbun", sugarbun);

  // ---------------------------------------------------------------- result

  function encodeResult(v) {
    const t = typeof v;
    if (v === undefined) return "null";
    if (t === "function" || t === "bigint" || t === "symbol") {
      throw new TypeError(`the tool returned a ${t}, which is not JSON`);
    }
    const s = JSON.stringify(v);
    if (s === undefined) throw new TypeError("the tool's return value has no JSON form");
    return s;
  }

  function errorParts(e) {
    if (e !== null && typeof e === "object" && "message" in e) {
      return [String(e.name || "Error"), String(e.message), String(e.stack || "")];
    }
    return ["Uncaught", inspect(e, 1, new Set()), ""];
  }

  function report(promise) {
    Promise.resolve(promise)
      .then(encodeResult)
      .then((json) => H.done(json), (e) => H.fail(...errorParts(e)));
  }

  let loadedEntry;

  return {
    // Without `exportName`, call the default export with the one --args
    // value. With it, `argsJson` is {"names": [...], "args": {...}}: named
    // arguments go to positional parameters by name, and an omitted one is
    // undefined so its default applies.
    start(argsJson, exportName) {
      if (G.__sugarbun_entry !== undefined) {
        loadedEntry = G.__sugarbun_entry;
        delete G.__sugarbun_entry;
      }
      const entry = loadedEntry;
      report((async () => {
        const mod = await entry;
        if (exportName === undefined) {
          const fn = mod && mod.default;
          if (typeof fn !== "function") throw new TypeError("the module's default export is not a function");
          return argsJson === undefined ? await fn() : await fn(JSON.parse(argsJson));
        }
        const has = (o, k) => o !== null && typeof o === "object" && Object.prototype.hasOwnProperty.call(o, k);
        const fn = has(mod, exportName) ? mod[exportName] : undefined;
        if (typeof fn !== "function") {
          throw new TypeError(`the module has no exported function ${JSON.stringify(exportName)}`);
        }
        const call = JSON.parse(argsJson);
        const named = call.args || {};
        return await fn(...call.names.map((n) => (has(named, n) ? named[n] : undefined)));
      })());
    },
    reset() {
      timers.clear();
      const stale = new Error("the previous call ended");
      const staleFetches = [...pending.values()];
      pending.clear();
      for (const p of staleFetches) {
        if (p.onAbort) p.signal.removeEventListener("abort", p.onAbort);
        p.reject(stale);
      }
      const staleHost = [...hostPending.values()];
      hostPending.clear();
      for (const p of staleHost) {
        if (p.stream) p.stream.finish(false, stale.message);
        p.reject(stale);
      }
    },
    finishEval(value) {
      report(value);
    },
    fail(e) {
      H.fail(...errorParts(e));
    },
    settleFetch,
    settleHost,
    streamChunk,
    streamCredit,
    fireTimer,
  };
})
