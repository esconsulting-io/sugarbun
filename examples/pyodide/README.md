# Python with Pyodide

Run a Python program in sugarbun using [Pyodide](https://pyodide.org) (CPython compiled to WebAssembly). `timeseries.py` is the [Time series](https://pandas.pydata.org/docs/user_guide/10min.html#time-series) section of "10 minutes to pandas".

## Quick start

```bash
cd examples/pyodide
npm ci --ignore-scripts
sugarbun run pyodide.ts \
  --allow-net=cdn.jsdelivr.net \
  --max-body-mb=32 \
  --memory-mb=512 \
  --timeout-s=120 \
  --args "$(jq -Rs '{code: .}' < timeseries.py)"
```

Or use `run.sh`, which installs dependencies if needed and reads the Python script from stdin:

```bash
cd examples/pyodide
./run.sh < timeseries.py
```

Hello world works the same way:

```bash
echo 'print("hello from Python")' | ./run.sh
```

```json
{"stdout":"hello from Python","result":null}
```

## Output

stdout is a single JSON object containing what the program printed (`stdout`) and the value of its last expression (`result`):

```json
{"stdout":"2012-01-01    24153\nFreq: 5min, dtype: int32\n2012-03-06 00:00:00+00:00    0.248531\n...","result":{"pandas":"3.0.2","rows":5}}
```

Pipe it through `jq -r .stdout` for the program's printed output:

```
2012-01-01    24153
Freq: 5min, dtype: int32
2012-03-06 00:00:00+00:00    0.248531
2012-03-07 00:00:00+00:00   -0.031245
2012-03-08 00:00:00+00:00   -0.139474
2012-03-09 00:00:00+00:00   -0.190656
2012-03-10 00:00:00+00:00    0.448638
Freq: D, dtype: float64
2012-03-05 19:00:00-05:00    0.248531
2012-03-06 19:00:00-05:00   -0.031245
2012-03-07 19:00:00-05:00   -0.139474
2012-03-08 19:00:00-05:00   -0.190656
2012-03-09 19:00:00-05:00    0.448638
dtype: float64
DatetimeIndex(['2012-03-13', '2012-03-14', '2012-03-15', '2012-03-16',
               '2012-03-16'],
              dtype='datetime64[us]', freq=None)
```

## Fast repeat runs (stateful warm worker)

A one-shot `sugarbun run` boots CPython and imports `pandas` from scratch every time. For repeated Python invocations in a session, run a stateful warm worker with `sugarbun serve --stateful`. It keeps the JavaScript context and loaded module alive across calls, so `pyodide.ts` reuses the initialized Pyodide runtime and already-loaded packages (`pandas`, `numpy`, `tzdata`, etc.):

```bash
cd examples/pyodide
npm ci --ignore-scripts
cat <<'EOF' | sugarbun serve --stateful --memory-mb=512 --max-body-mb=32
{"op":"load","path":"pyodide.ts","toolkit":false,"allow_net":["cdn.jsdelivr.net"]}
{"op":"call","args":{"code":"import pandas as pd\nprint(pd.__version__)\n{\"rows\": len(pd.date_range('2026-01-01', periods=5))}"},"timeout_s":120}
{"op":"call","args":{"code":"import pandas as pd\nprint('warm!')\n{\"rows\": len(pd.date_range('2026-01-01', periods=10))}"},"timeout_s":30}
{"op":"close"}
EOF
```

- The first call downloads and compiles Pyodide + `pandas` (tens of seconds on a cold run).
- Subsequent calls reuse the live CPython/WASM instance and complete in tens of milliseconds (for example, `timeseries.py` drops from ~58 s on the first call to ~67 ms on the second).
- Each call runs in a fresh Python `globals` dict (`pyodide.toPy({})`), so top-level variables do not collide across calls while `sys.modules` stays warm.
- Grants (`allow_net`, `allow_env`, `allow_read`), `timeout_s`, and stderr capture still apply per call. Because the worker's in-memory filesystem and imported module state persist for the worker's lifetime, use one stateful worker per session and respawn between untrusted callers.

## How it works

`pyodide.ts` uses Pyodide's [bundler setup](https://pyodide.org/en/stable/usage/working-with-bundlers.html) with one small shim (`worker-shim.ts`):

- `pyodide` and its Emscripten module (`pyodide/pyodide.asm.mjs`) are bundled from `node_modules`.
- `getPyodide()` caches the `loadPyodide(...)` promise at module scope so a stateful warm worker boots CPython once and reuses it across calls.
- At runtime, Pyodide fetches its `.wasm`, the Python standard library, and any imported packages (such as `pandas`, `numpy`, and `tzdata`) from jsDelivr, verifying each against its lockfile sha256.
- `worker-shim.ts` defines `self`, `WorkerGlobalScope`, and `location` so Pyodide selects its module web worker loader.

| Flag | Why |
| --- | --- |
| `--allow-net=cdn.jsdelivr.net` | Pyodide fetches its `.wasm` and packages from jsDelivr |
| `--max-body-mb=32` | The `.wasm` is 9.6 MB; the default cap is 1 MiB |
| `--memory-mb=512` | `timeseries.py` peaks between 320 and 384 MiB |
| `--timeout-s=120` | Cold runs spend ~10–60 s downloading and compiling packages |

## Expected warnings

Each run prints warnings on stderr from Node/browser code paths inside Pyodide that are never executed in sugarbun (dynamic `node:*` imports, unbound Node globals like `process`/`Buffer`/`setImmediate`, and bundler notes about `eval` and `module`). Add `2>/dev/null` to hide them (along with Python's stderr).

## Troubleshooting

- `response body is over the ... cap` / `wasm instantiation failed!`: raise `--max-body-mb`.
- `the run hit its memory limit and was killed`: raise `--memory-mb` (larger packages like `scipy` or `scikit-learn` need more).
- `ModuleNotFoundError`: import the package in your Python code so `loadPackagesFromImports` fetches it. Packages outside Pyodide's lockfile require `micropip` and grants for `pypi.org` and `files.pythonhosted.org`.
