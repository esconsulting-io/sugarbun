import asyncio
import json

import pytest

import sugarbun


CAP = 1 << 20
SOURCE = '''
export async function size() {
  try {
    const value = await sugarbun.hostCall("answer", {});
    return typeof value === "string" ? value.length : value.text.length;
  } catch (e) { return {error: e.message}; }
}
export async function bytes() {
  try {
    const answer = await sugarbun.hostCallBytes("answer", {});
    return {text: answer.value.text.length, bytes: answer.bytes.length};
  } catch (e) { return {error: e.message}; }
}
'''


def case(name):
    if name == "ascii":
        return "size", "a" * (CAP - 2), CAP - 2
    if name == "unicode":
        return "size", "\u00e9" * 300_000, 300_000
    if name == "nested_unicode":
        return "size", {"text": "\u00e9" * 300_000}, 300_000
    if name in ("bytes_ascii", "bytes_unicode", "over_body_bytes"):
        value = {"text": "\u00e9" * 300_000 if name == "bytes_unicode" else "control"}
        size = len(json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode())
        count = CAP - size + (name == "over_body_bytes")
        expected = "the host's answer is" if name == "over_body_bytes" else {
            "text": len(value["text"]), "bytes": count,
        }
        return "bytes", sugarbun.HostAnswer(value, b"x" * count), expected
    if name == "over_body":
        return "size", "a" * (CAP - 1), "the host's answer is"
    assert name == "over_wire"
    return "size", "a" * (CAP * 2), "host answer exceeds max_body_mb budget"


CASES = ["ascii", "unicode", "nested_unicode", "bytes_ascii", "bytes_unicode",
         "over_body", "over_body_bytes", "over_wire"]


def check_result(actual, expected):
    if isinstance(expected, str):
        assert expected in actual["error"]
    else:
        assert actual == expected


@pytest.mark.parametrize("name", CASES)
def test_host_result_body_budget_excludes_wire_encoding(name):
    export, answer, expected = case(name)
    with sugarbun.Worker.spawn(max_body_mb=1) as worker:
        worker.load_source(SOURCE)
        result = worker.call(export, host_call=lambda *args: answer)
        check_result(result.value, expected)
        assert worker.alive
        assert worker.call("size", host_call=lambda *args: "healthy").value == 7


@pytest.mark.parametrize("name", CASES)
def test_async_host_result_body_budget_excludes_wire_encoding(name):
    export, answer, expected = case(name)

    async def evaluate():
        async with await sugarbun.AsyncWorker.spawn(max_body_mb=1) as worker:
            await worker.load_source(SOURCE)

            async def respond(*args):
                return answer

            result = await worker.call(export, host_call=respond)
            check_result(result.value, expected)
            assert worker.alive
            assert (await worker.call("size", host_call=lambda *args: "healthy")).value == 7

    asyncio.run(evaluate())
