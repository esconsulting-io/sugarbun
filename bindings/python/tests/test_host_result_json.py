import asyncio
import json

import pytest

import sugarbun


SOURCE = '''
export async function ask() {
  try { return {answer: await sugarbun.hostCall("ask", {})}; }
  catch (e) { return {error: e.message}; }
}
'''


@pytest.mark.parametrize("value", [float("nan"), float("inf"), float("-inf")])
def test_nonfinite_host_result_rejects_without_losing_worker(value):
    with sugarbun.Worker.spawn() as worker:
        worker.load_source(SOURCE)
        result = worker.call("ask", host_call=lambda *args: {"nested": [value]}, timeout_s=0.5)
        assert "JSON compliant" in result.value["error"]
        assert worker.alive
        assert worker.call("ask", host_call=lambda *args: 42.5).value == {"answer": 42.5}


@pytest.mark.parametrize("value", [float("nan"), float("inf"), float("-inf")])
def test_async_nonfinite_host_result_rejects_without_losing_worker(value):
    async def evaluate():
        async with await sugarbun.AsyncWorker.spawn() as worker:
            await worker.load_source(SOURCE)

            async def answer(*args):
                return {"nested": [value]}

            result = await worker.call("ask", host_call=answer, timeout_s=0.5)
            assert "JSON compliant" in result.value["error"]
            assert worker.alive
            assert (await worker.call("ask", host_call=lambda *args: 42.5)).value == {"answer": 42.5}

    asyncio.run(evaluate())


@pytest.mark.parametrize("value", [float("nan"), float("inf"), float("-inf")])
def test_host_answer_checks_nested_json_with_bytes(value):
    with pytest.raises(ValueError):
        sugarbun._host_result(1, sugarbun.HostAnswer({"nested": [value]}, b"data"))
    reply = json.loads(sugarbun._host_result(1, sugarbun.HostAnswer({"finite": 1.5}, b"data")))
    assert reply["value"] == {"finite": 1.5}
    assert reply["bytes"] == "ZGF0YQ=="
