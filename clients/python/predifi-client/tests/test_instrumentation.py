from __future__ import annotations

import asyncio
import json
from typing import Any, List

import httpx
import pytest

from predifi_client import Instrumentation, PredifiApiError, PredifiClient, redact_path, redact_query_keys

ADDRESS = "GBRPYHIL2CI3FNQ4BXLFMNDLFJUNPU2HY3ZMFSHONUCEOASW7QC7OX2H"
SEED = "SAV76USXIJOBMEQXPANUOQM6F5LIOTLPDIDVRJBFFE2MDJXG24TAPUU7"
TOKEN = "tok-super-secret"

HISTORY = {"status": "success", "data": {"address": ADDRESS, "predictions": [], "limit": 1, "offset": 0}}


def collector() -> Any:
    events: List[Any] = []
    return events, Instrumentation(
        on_request=events.append, on_response=events.append, on_error=events.append
    )


def test_redact_path_collapses_dynamic_segments() -> None:
    assert redact_path("pools") == "/api/v1/pools"
    assert redact_path("pools/42/leaderboard") == "/api/v1/pools/:param/leaderboard"
    assert redact_path("users/{}/history".format(ADDRESS)) == "/api/v1/users/:param/history"
    assert redact_path("referrals/{}".format(SEED)) == "/api/v1/referrals/:param"
    assert redact_path("x/" + "ab12" * 16) == "/api/v1/x/:param"
    assert redact_path("health", api_prefix=False) == "/health"
    assert redact_path("pools?secret=1") == "/api/v1/pools"


def test_redact_query_keys_returns_sorted_names_only() -> None:
    assert redact_query_keys({"status": "open", "limit": 5, "skip": None, "address": ADDRESS}) == (
        "address",
        "limit",
        "status",
    )
    assert redact_query_keys({ADDRESS + " bad key": 1}) == ("?",)
    assert redact_query_keys(None) == ()


def test_success_emits_request_then_response_with_latency() -> None:
    events, hooks = collector()
    ticks = iter(range(0, 1000))
    hooks.clock = lambda: next(ticks) * 0.025
    client = PredifiClient(
        "https://api.example.test",
        transport=httpx.MockTransport(lambda r: httpx.Response(200, json=HISTORY)),
        instrumentation=hooks,
    )

    async def go() -> None:
        async with client:
            await client.users.history(ADDRESS, limit=1)

    asyncio.run(go())
    request, response = events
    assert request.route == "/api/v1/users/:param/history"
    assert request.query_keys == ("limit",)
    assert request.attempt == 1
    assert response.status == 200 and response.ok
    assert response.duration_ms == pytest.approx(25.0)


def test_no_sensitive_value_reaches_any_event() -> None:
    events, hooks = collector()

    def handler(request: httpx.Request) -> httpx.Response:
        if "/pools/" in request.url.path:
            body = {"status": "error", "error": {"code": "NOPE", "message": "no {} {}".format(ADDRESS, TOKEN)}}
            return httpx.Response(404, json=body)
        return httpx.Response(200, json=HISTORY)

    client = PredifiClient(
        "https://secret-host.internal/prefix",
        headers={"authorization": "Bearer " + TOKEN, "x-api-key": "key-" + TOKEN},
        transport=httpx.MockTransport(handler),
        instrumentation=hooks,
    )

    async def go() -> None:
        async with client:
            await client.users.history(ADDRESS, limit=3, offset=9)
            with pytest.raises(PredifiApiError):
                await client.pools.get(ADDRESS)

    asyncio.run(go())
    dump = json.dumps([e.__dict__ for e in events], default=str)
    for secret in (TOKEN, ADDRESS, SEED, "secret-host", "prefix", "x-api-key", "Bearer", "no G"):
        assert secret not in dump, "leaked " + secret
    assert "/api/v1/users/:param/history" in dump


def test_api_errors_emit_on_error_with_class_status_and_code_only() -> None:
    events, hooks = collector()
    body = {"status": "error", "error": {"code": "POOL_NOT_FOUND", "message": "no pool GABC", "retryable": False}}
    client = PredifiClient(
        "https://api.example.test",
        transport=httpx.MockTransport(lambda r: httpx.Response(404, json=body)),
        instrumentation=hooks,
    )

    async def go() -> None:
        async with client:
            with pytest.raises(PredifiApiError):
                await client.pools.get(5)

    asyncio.run(go())
    error = events[-1]
    assert error.error_name == "PredifiApiError"
    assert (error.status, error.error_code, error.retryable) == (404, "POOL_NOT_FOUND", False)
    assert error.route == "/api/v1/pools/:param"
    assert "GABC" not in json.dumps(error.__dict__, default=str)


def test_network_failure_emits_a_single_error_without_transport_details() -> None:
    events, hooks = collector()

    def boom(request: httpx.Request) -> httpx.Response:
        raise httpx.ConnectError("connect ECONNREFUSED 10.0.0.9", request=request)

    client = PredifiClient("https://api.example.test", transport=httpx.MockTransport(boom), instrumentation=hooks)

    async def go() -> None:
        async with client:
            with pytest.raises(Exception):
                await client.health()

    asyncio.run(go())
    errors = [e for e in events if hasattr(e, "error_name")]
    assert len(errors) == 1
    assert errors[0].error_name == "PredifiNetworkError"
    assert "10.0.0.9" not in json.dumps([e.__dict__ for e in events], default=str)


def test_failing_sync_and_async_hooks_never_break_requests() -> None:
    async def async_bug(info: Any) -> None:
        raise RuntimeError("async hook bug")

    def sync_bug(info: Any) -> None:
        raise RuntimeError("hook bug")

    client = PredifiClient(
        "https://api.example.test",
        transport=httpx.MockTransport(lambda r: httpx.Response(200, json={"status": "success", "data": {"status": "ok"}})),
        instrumentation=Instrumentation(on_request=sync_bug, on_response=async_bug),
    )

    async def go() -> Any:
        async with client:
            return await client.health()

    assert asyncio.run(go()).status == "ok"
