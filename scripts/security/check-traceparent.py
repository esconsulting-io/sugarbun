#!/usr/bin/env python3
"""Run inside either locked Python example environment; never calls a model/API."""
from importlib.metadata import version
from opentelemetry.trace import INVALID_SPAN_CONTEXT
from opentelemetry.trace import get_current_span
from opentelemetry.trace.propagation.tracecontext import TraceContextTextMapPropagator

propagator = TraceContextTextMapPropagator()
valid = "00-12345678901234567890123456789012-1234567890123456-01"
if not get_current_span(propagator.extract({"traceparent": valid})).get_span_context().is_valid:
    raise SystemExit("valid traceparent was rejected")
# The advisory's whitespace/newline shape; fixed releases reject it before regex work.
malformed = valid + " " * 100_000 + "\nx"
context = get_current_span(propagator.extract({"traceparent": malformed})).get_span_context()
if context != INVALID_SPAN_CONTEXT:
    raise SystemExit("oversized malformed traceparent was accepted")
print(f"opentelemetry-api {version('opentelemetry-api')}: valid and oversized malformed carriers checked")
