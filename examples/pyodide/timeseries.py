# The "Time series" section of "10 minutes to pandas":
# https://pandas.pydata.org/docs/user_guide/10min.html#time-series
# The random data is seeded, so every run prints the same tables.
import numpy as np
import pandas as pd
import tzdata  # noqa: F401  time zone data for tz_convert; importing it makes Pyodide load it

np.random.seed(0)

# Resample secondly data into 5-minute buckets.
rng = pd.date_range("1/1/2012", periods=100, freq="s")
ts = pd.Series(np.random.randint(0, 500, len(rng)), index=rng)
print(ts.resample("5Min").sum())

# Time zones: localize to UTC, then convert.
rng = pd.date_range("3/6/2012 00:00", periods=5, freq="D")
ts = pd.Series(np.random.randn(len(rng)), rng)
ts_utc = ts.tz_localize("UTC")
print(ts_utc)
print(ts_utc.tz_convert("US/Eastern"))

# Shift by a non-fixed duration: five business days.
print(rng + pd.offsets.BusinessDay(5))

# The value of the last expression is the run's "result".
{"pandas": pd.__version__, "rows": len(ts_utc)}
