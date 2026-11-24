# Python with Pyodide

A sugarbun tool that runs a Python program with [Pyodide](https://pyodide.org), CPython compiled to WebAssembly. `run.sh` reads the program from stdin, so any Python file can be piped in. `timeseries.py` is the [Time series](https://pandas.pydata.org/docs/user_guide/10min.html#time-series) section of "10 minutes to pandas".

```bash
examples/pyodide/run.sh < examples/pyodide/timeseries.py
```

stdout is one JSON object: what the program printed, and the value of its last expression.

```json
{"stdout":"2012-01-01    24153\nFreq: 5min, dtype: int32\n2012-03-06 00:00:00+00:00    0.248531\n...","result":{"pandas":"3.0.2","rows":5}}
```

Pipe it through `jq -r .stdout` for the program's own output:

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

Hello world works the same way:

```bash
echo 'print("hello from Python")' | examples/pyodide/run.sh
```

```json
{"stdout":"hello from Python","result":null}
```

## How it works

`pyodide.ts` is Pyodide's [bundler setup](https://pyodide.org/en/stable/usage/working-with-bundlers.html) with no changes for sugarbun beyond one shim:

- The `pyodide` npm package is bundled from `node_modules` like any other package, including its Emscripten module, `pyodide/pyodide.asm.mjs`, which goes to `loadPyodide` as `createPyodideModule` so Pyodide does not need a dynamic `import()` of a URL.
- `indexURL` is the jsDelivr directory for the installed Pyodide version. The interpreter's `.wasm`, the standard library, and the packages a program imports come from there. `import pandas` is enough: `loadPackagesFromImports` fetches pandas, numpy, and their dependencies, and Pyodide checks each one against the sha256 in its lockfile. `timeseries.py` imports `tzdata` for the same reason, since `tz_convert` needs time zone data and nothing imports it otherwise.
- `worker-shim.ts` gives Pyodide `self`, `WorkerGlobalScope`, and `location`. Pyodide picks its loader from the runtime it detects, and sugarbun is not one it knows. A module web worker is the closest match: that loader fetches everything. The shim lives in the example, not in sugarbun, because defining those globals for every tool would change how every package detects its runtime.

| Flag in `run.sh` | Why |
| --- | --- |
| `--allow-net=cdn.jsdelivr.net` | Everything Pyodide loads at run time comes from there |
| `--max-body-mb=32` | The `.wasm` is 9.6 MB; the default cap is 1 MiB |
| `--memory-mb=512` | `timeseries.py` peaks between 320 and 384 MiB |
| `--timeout-s=120` | A cold run of `timeseries.py` takes about 10 s, most of it downloading |

Arguments after `--` go to `sugarbun run`, for example a proxy's CA certificate:

```bash
examples/pyodide/run.sh -- --ca-cert=/path/to/proxy-ca.pem < examples/pyodide/timeseries.py
```

## Without run.sh

SugarBun never runs npm. Install the locked dependencies yourself, then pass the program as `{"code": "..."}` in `--args`. Commands run from the repository root with a built `sugarbun` on `PATH`; on Linux a run also needs a delegated cgroup (see [CONTRIBUTING.md](../../CONTRIBUTING.md)).

```bash
(cd examples/pyodide && npm ci --ignore-scripts)
sugarbun run examples/pyodide/pyodide.ts --allow-net=cdn.jsdelivr.net --max-body-mb=32 --memory-mb=512 --timeout-s=120 \
  --args "$(jq -Rs '{code: .}' < examples/pyodide/timeseries.py)"
```

## Expected warnings

Every run prints about 70 warnings on stderr. They come from code in Pyodide that runs only under Node or in a browser, and none of it runs here:

- `package "pyodide" imports node:fs dynamically` (and `node:path`, `node:vm`, ...). Pyodide loads Node modules this way on its Node path. In sugarbun each of those `import()` calls would reject.
- `unbound Node global "process" in a dependency` (and `setImmediate`, `__dirname`). Emscripten names them behind `ENVIRONMENT_IS_NODE` checks that a static check cannot see.
- `guarded use of ...`, the bundler's notes about direct `eval` in `pyodide.asm.mjs`, and one about the CommonJS `module` variable.

`2>/dev/null` hides them, along with Python's own stderr.

## Troubleshooting

- `the tool's promise never settled`, with `wasm instantiation failed!` and `response body is over the ... cap` above it: raise `--max-body-mb`.
- `the run hit its memory limit and was killed`: raise `--memory-mb`. Bigger packages (scipy, scikit-learn) need more.
- `ModuleNotFoundError` for a package Pyodide ships: import it in the program so `loadPackagesFromImports` sees it. Packages that are not in Pyodide's lockfile would need `micropip` and a grant for `pypi.org` and `files.pythonhosted.org`.
