"""Read-only asynchronous client for the PrediFi HTTP API."""

from __future__ import annotations

from typing import Any, AsyncIterator, Mapping, Optional, Set
from urllib.parse import quote

import httpx

from ._http import PredifiHttp
from .errors import PredifiPaginationError
from .instrumentation import Instrumentation
from .models import (
    ApiIndex,
    HealthResponse,
    LeaderboardResponse,
    MarketPrediction,
    MarketPredictionsPage,
    Pool,
    PoolList,
    PoolWithOdds,
    PredictionHistory,
    ProtocolStats,
)


def _segment(value: Any) -> str:
    return quote(str(value), safe="")


class PoolsResource:
    """Public markets."""

    def __init__(self, http: PredifiHttp) -> None:
        self._http = http

    async def list(self, **query: Any) -> PoolList:
        """Fetch one page of markets. Keyword arguments become query parameters."""
        return PoolList.from_dict(await self._http.get("pools", params=query))

    async def get(self, pool_id: Any) -> PoolWithOdds:
        """Fetch one market together with its outcome odds."""
        return PoolWithOdds.from_dict(await self._http.get("pools/{}".format(_segment(pool_id))))

    async def iterate(self, *, limit: int = 50, offset: int = 0, **query: Any) -> AsyncIterator[Pool]:
        """Walk offset pagination until ``total`` is reached or a short page is seen."""
        while True:
            page = await self.list(limit=limit, offset=offset, **query)
            if not page.pools:
                return
            for pool in page.pools:
                yield pool

            next_offset = offset + len(page.pools)
            if len(page.pools) < limit or next_offset >= page.total:
                return
            if next_offset <= offset:
                raise PredifiPaginationError("offset pagination did not advance", str(offset))
            offset = next_offset


class MarketsResource:
    """Per-market prediction history."""

    def __init__(self, http: PredifiHttp) -> None:
        self._http = http

    async def predictions_page(
        self, market_id: Any, *, after: Optional[str] = None, limit: Optional[int] = None
    ) -> MarketPredictionsPage:
        data = await self._http.get(
            "markets/{}/predictions".format(_segment(market_id)),
            params={"after": after, "limit": limit},
        )
        return MarketPredictionsPage.from_dict(data)

    async def predictions(
        self, market_id: Any, *, page_size: int = 20
    ) -> AsyncIterator[MarketPrediction]:
        """Follow ``next_cursor``; a repeated cursor raises instead of looping."""
        seen: Set[str] = set()
        after: Optional[str] = None
        while True:
            page = await self.predictions_page(market_id, after=after, limit=page_size)
            for prediction in page.predictions:
                yield prediction
            if not page.next_cursor:
                return
            if page.next_cursor in seen:
                raise PredifiPaginationError(
                    "market predictions pagination repeated cursor {}".format(page.next_cursor),
                    page.next_cursor,
                )
            seen.add(page.next_cursor)
            after = page.next_cursor


class UsersResource:
    """Public per-address history."""

    def __init__(self, http: PredifiHttp) -> None:
        self._http = http

    async def history(
        self, address: str, *, limit: Optional[int] = None, offset: Optional[int] = None
    ) -> PredictionHistory:
        data = await self._http.get(
            "users/{}/history".format(_segment(address)),
            params={"limit": limit, "offset": offset},
        )
        return PredictionHistory.from_dict(data)


class PredifiClient:
    """Read-only client. It never signs transactions or handles wallet keys.

    Use it as an async context manager so the underlying connection pool is
    closed::

        async with PredifiClient("http://localhost:3000") as client:
            page = await client.pools.list(status="open", limit=20)
    """

    def __init__(
        self,
        base_url: str,
        *,
        api_version: Optional[str] = None,
        headers: Optional[Mapping[str, str]] = None,
        timeout: Optional[float] = 30.0,
        transport: Optional[httpx.AsyncBaseTransport] = None,
        instrumentation: Optional[Instrumentation] = None,
    ) -> None:
        self._http = PredifiHttp(
            base_url,
            api_version=api_version,
            headers=headers,
            timeout=timeout,
            transport=transport,
            instrumentation=instrumentation,
        )
        self.base_url = self._http.base_url
        self.pools = PoolsResource(self._http)
        self.markets = MarketsResource(self._http)
        self.users = UsersResource(self._http)

    async def __aenter__(self) -> "PredifiClient":
        return self

    async def __aexit__(self, *exc_info: Any) -> None:
        await self.aclose()

    async def aclose(self) -> None:
        await self._http.aclose()

    @property
    def api_version(self) -> Optional[str]:
        return self._http.api_version

    @property
    def last_api_version(self) -> Optional[str]:
        """API version advertised by the most recent response."""
        return self._http.last_api_version

    async def api_index(self) -> ApiIndex:
        return ApiIndex.from_dict(await self._http.get(""))

    async def health(self) -> HealthResponse:
        return HealthResponse.from_dict(await self._http.get("health"))

    async def stats(self, **query: Any) -> ProtocolStats:
        return ProtocolStats.from_dict(await self._http.get("stats", params=query))

    async def leaderboard(
        self,
        *,
        rank_by: Optional[str] = None,
        period: Optional[str] = None,
        limit: Optional[int] = None,
        offset: Optional[int] = None,
    ) -> LeaderboardResponse:
        """Fetch the protocol leaderboard."""
        data = await self._http.get(
            "leaderboard",
            params={"rank_by": rank_by, "period": period, "limit": limit, "offset": offset},
        )
        return LeaderboardResponse.from_dict(data)

    async def pool_leaderboard(
        self,
        pool_id: Any,
        *,
        rank_by: Optional[str] = None,
        period: Optional[str] = None,
        limit: Optional[int] = None,
        offset: Optional[int] = None,
    ) -> LeaderboardResponse:
        """Fetch a per-market leaderboard."""
        data = await self._http.get(
            "pools/{}/leaderboard".format(_segment(pool_id)),
            params={"rank_by": rank_by, "period": period, "limit": limit, "offset": offset},
        )
        return LeaderboardResponse.from_dict(data)
