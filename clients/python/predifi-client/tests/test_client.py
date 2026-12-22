from __future__ import annotations

import asyncio
import json
from typing import Any, Callable, Dict, List

import httpx
import pytest

from predifi_client import (
    PredifiApiError,
    PredifiClient,
    PredifiNetworkError,
    PredifiPaginationError,
    PredifiResponseError,
    PredifiValidationError,
    PredifiVersionError,
)


def pool(pool_id: int) -> Dict[str, Any]:
    return {
        "pool_id": pool_id,
        "name": "Pool {}".format(pool_id),
        "category": "general",
        "total_stake": 0,
        "end_time": 1700000000,
        "created_at": "2026-01-01T00:00:00Z",
        "state": "open",
        "creator": "GABC",
        "unknown_future_field": {"ignored": True},
    }


def prediction(pred_id: int) -> Dict[str, Any]:
    return {
        "id": pred_id,
        "pool_id": 9,
        "user_address": "GUSER",
        "outcome": 1,
        "amount": 5,
        "created_at": "2026-01-01T00:00:00Z",
    }


def envelope(data: Any) -> Dict[str, Any]:
    return {"status": "success", "data": data}


def json_response(body: Any, status: int = 200, headers: Dict[str, str] = None) -> httpx.Response:  # type: ignore[assignment]
    return httpx.Response(status, json=body, headers=headers or {})


def run(coro: Any) -> Any:
    return asyncio.run(coro)


class Recorder:
    def __init__(self, handler: Callable[[httpx.Request], httpx.Response]) -> None:
        self.requests: List[httpx.Request] = []
        self._handler = handler

    def __call__(self, request: httpx.Request) -> httpx.Response:
        self.requests.append(request)
        return self._handler(request)


def make(handler: Callable[[httpx.Request], httpx.Response], **kwargs: Any):  # type: ignore[no-untyped-def]
    recorder = Recorder(handler)
    client = PredifiClient(
        kwargs.pop("base_url", "https://api.example.test"),
        transport=httpx.MockTransport(recorder),
        **kwargs,
    )
    return client, recorder


def test_pools_list_builds_versioned_url_and_unwraps_envelope() -> None:
    page = {"pools": [pool(1)], "total": 1, "limit": 2, "offset": 0, "status": "open", "sort_by": "end_time"}
    client, rec = make(lambda r: json_response(envelope(page)), base_url="https://api.example.test/root/")

    async def go() -> Any:
        async with client:
            return await client.pools.list(status="open", limit=2, offset=0, tags=["a", "b"], skipped=None)

    result = run(go())
    assert result.total == 1
    assert result.pools[0].name == "Pool 1"
    request = rec.requests[0]
    assert request.url.host == "api.example.test"
    assert request.url.path == "/root/api/v1/pools"
    assert dict(request.url.params) == {"status": "open", "limit": "2", "offset": "0", "tags": "a,b"}


def test_pools_get_returns_typed_odds_and_encodes_the_path_segment() -> None:
    body = dict(pool(5), odds=[{"outcome": 0, "stake": 10, "odds": 1.5}])
    client, rec = make(lambda r: json_response(envelope(body)))

    async def go() -> Any:
        async with client:
            return await client.pools.get("a/b c")

    result = run(go())
    assert result.pool_id == 5
    assert result.odds[0].odds == 1.5
    assert rec.requests[0].url.raw_path.decode().startswith("/api/v1/pools/a%2Fb%20c")


def test_pools_iterate_follows_offset_pagination_until_total() -> None:
    def handler(request: httpx.Request) -> httpx.Response:
        offset = int(request.url.params["offset"])
        pools = [pool(i) for i in range(offset + 1, min(offset + 2, 3) + 1)]
        return json_response(
            envelope({"pools": pools, "total": 3, "limit": 2, "offset": offset, "status": "open", "sort_by": "x"})
        )

    client, rec = make(handler)

    async def go() -> List[int]:
        async with client:
            return [p.pool_id async for p in client.pools.iterate(limit=2)]

    assert run(go()) == [1, 2, 3]
    assert [r.url.params["offset"] for r in rec.requests] == ["0", "2"]


def test_pools_iterate_stops_on_an_empty_page() -> None:
    client, rec = make(
        lambda r: json_response(
            envelope({"pools": [], "total": 99, "limit": 2, "offset": 0, "status": "open", "sort_by": "x"})
        )
    )

    async def go() -> List[Any]:
        async with client:
            return [p async for p in client.pools.iterate(limit=2)]

    assert run(go()) == []
    assert len(rec.requests) == 1


def test_market_predictions_follow_cursors() -> None:
    pages = {
        None: {"market_id": 9, "predictions": [prediction(1), prediction(2)], "limit": 2, "next_cursor": "c1"},
        "c1": {"market_id": 9, "predictions": [prediction(3)], "limit": 2, "next_cursor": None},
    }
    client, rec = make(lambda r: json_response(envelope(pages[r.url.params.get("after")])))

    async def go() -> List[int]:
        async with client:
            return [p.id async for p in client.markets.predictions(9, page_size=2)]

    assert run(go()) == [1, 2, 3]
    assert rec.requests[0].url.path == "/api/v1/markets/9/predictions"
    assert "after" not in rec.requests[0].url.params
    assert rec.requests[1].url.params["after"] == "c1"


def test_market_predictions_repeated_cursor_raises() -> None:
    page = {"market_id": 9, "predictions": [prediction(1)], "limit": 1, "next_cursor": "same"}
    client, _ = make(lambda r: json_response(envelope(page)))

    async def go() -> None:
        async with client:
            async for _ in client.markets.predictions(9):
                pass

    with pytest.raises(PredifiPaginationError) as info:
        run(go())
    assert info.value.cursor == "same"


def test_user_history_is_typed() -> None:
    body = {
        "address": "GUSER",
        "predictions": [
            {"pool_id": 1, "pool_name": "P", "outcome": 1, "amount": 2.5, "created_at": "t", "pool_result": None}
        ],
        "limit": 5,
        "offset": 0,
    }
    client, rec = make(lambda r: json_response(envelope(body)))

    async def go() -> Any:
        async with client:
            return await client.users.history("GUSER", limit=5)

    history = run(go())
    assert history.predictions[0].amount == 2.5
    assert history.predictions[0].pool_result is None
    assert rec.requests[0].url.path == "/api/v1/users/GUSER/history"
    assert dict(rec.requests[0].url.params) == {"limit": "5"}


def test_leaderboards_are_typed() -> None:
    body = {
        "leaderboard": [{"user_address": "GA", "rank": 1, "total_volume": 10, "win_rate": 0.5}],
        "rank_by": "volume",
        "limit": 5,
        "offset": 0,
        "period": None,
    }
    client, rec = make(lambda r: json_response(envelope(body)))

    async def go() -> Any:
        async with client:
            overall = await client.leaderboard(rank_by="volume", limit=5)
            per_pool = await client.pool_leaderboard(7, period="weekly")
            return overall, per_pool

    overall, per_pool = run(go())
    assert overall.leaderboard[0].rank == 1
    assert overall.leaderboard[0].win_rate == 0.5
    assert overall.leaderboard[0].prediction_count is None
    assert rec.requests[0].url.path == "/api/v1/leaderboard"
    assert rec.requests[1].url.path == "/api/v1/pools/7/leaderboard"
    assert rec.requests[1].url.params["period"] == "weekly"
    assert per_pool.rank_by == "volume"


def test_health_stats_and_api_index() -> None:
    def handler(request: httpx.Request) -> httpx.Response:
        if request.url.path == "/api/v1/health":
            return json_response(envelope({"status": "ok", "version": "1"}))
        if request.url.path == "/api/v1/stats":
            return json_response(envelope({"total_value_locked": 1.5, "total_bets": 2, "total_pools": 3}))
        return json_response(
            envelope({"name": "predifi", "version": "v1", "status": "current", "versions": [{"version": "v1", "status": "current"}]})
        )

    client, _ = make(handler)

    async def go() -> Any:
        async with client:
            return await client.health(), await client.stats(), await client.api_index()

    health, stats, index = run(go())
    assert health.status == "ok"
    assert stats.total_pools == 3
    assert index.versions[0].version == "v1"


def test_api_errors_preserve_status_code_body_and_headers() -> None:
    body = {"status": "error", "error": {"code": "POOL_NOT_FOUND", "message": "no pool", "request_id": "r-1", "retryable": False}}
    client, _ = make(lambda r: json_response(body, status=404, headers={"x-request-id": "r-1"}))

    async def go() -> None:
        async with client:
            await client.pools.get(5)

    with pytest.raises(PredifiApiError) as info:
        run(go())
    error = info.value
    assert (error.status, error.code, error.request_id, error.retryable) == (404, "POOL_NOT_FOUND", "r-1", False)
    assert str(error) == "no pool"
    assert error.body == body
    assert error.headers is not None and error.headers["x-request-id"] == "r-1"


def test_non_json_error_bodies_are_kept_verbatim() -> None:
    client, _ = make(lambda r: httpx.Response(502, text="upstream exploded"))

    async def go() -> None:
        async with client:
            await client.health()

    with pytest.raises(PredifiApiError) as info:
        run(go())
    assert info.value.status == 502
    assert info.value.raw_body == "upstream exploded"
    assert str(info.value) == "upstream exploded"


def test_error_envelope_with_http_200_is_an_error() -> None:
    client, _ = make(lambda r: json_response({"status": "error", "error": {"code": "X", "message": "nope"}}))

    async def go() -> None:
        async with client:
            await client.health()

    with pytest.raises(PredifiApiError) as info:
        run(go())
    assert info.value.code == "X"


def test_version_negotiation_header_and_errors() -> None:
    client, rec = make(
        lambda r: json_response(envelope({"status": "ok"}), headers={"x-api-version": "v1"}),
        api_version="v1",
    )

    async def ok() -> Any:
        async with client:
            await client.health()
            return client.last_api_version

    assert run(ok()) == "v1"
    assert rec.requests[0].headers["accept-version"] == "v1"

    rejecting, _ = make(lambda r: json_response({"error": {"code": "UNSUPPORTED_API_VERSION"}}, status=400), api_version="v9")

    async def bad() -> None:
        async with rejecting:
            await rejecting.health()

    with pytest.raises(PredifiVersionError) as info:
        run(bad())
    assert info.value.requested == "v9"

    not_acceptable, _ = make(lambda r: httpx.Response(406, text="no"), api_version="v9")

    async def nope() -> None:
        async with not_acceptable:
            await not_acceptable.health()

    with pytest.raises(PredifiVersionError):
        run(nope())


def test_transport_failures_become_network_errors() -> None:
    def boom(request: httpx.Request) -> httpx.Response:
        raise httpx.ConnectError("refused", request=request)

    client, _ = make(boom)

    async def go() -> None:
        async with client:
            await client.health()

    with pytest.raises(PredifiNetworkError) as info:
        run(go())
    assert isinstance(info.value.__cause__, httpx.ConnectError)


def test_malformed_success_payloads_raise_response_errors() -> None:
    client, _ = make(lambda r: json_response(envelope({"pools": "nope"})))

    async def go() -> None:
        async with client:
            await client.pools.list()

    with pytest.raises(PredifiResponseError):
        run(go())

    wrong_type = dict(pool(1), pool_id=True)  # bool must not pass as int
    client2, _ = make(lambda r: json_response(envelope(dict(wrong_type, odds=[]))))

    async def go2() -> None:
        async with client2:
            await client2.pools.get(1)

    with pytest.raises(PredifiResponseError):
        run(go2())


@pytest.mark.parametrize(
    "value",
    ["not a url", "ftp://example.test", "https://example.test/?q=1", "https://example.test/#frag", "/relative"],
)
def test_invalid_base_urls_are_rejected(value: str) -> None:
    with pytest.raises(PredifiValidationError):
        PredifiClient(value)


def test_client_is_read_only_and_has_no_wallet_surface() -> None:
    client, _ = make(lambda r: json_response(envelope({})))
    public = {name for name in dir(client) if not name.startswith("_")}
    assert not {n for n in public if any(w in n for w in ("sign", "wallet", "secret", "key", "post", "submit"))}
    run(client.aclose())
