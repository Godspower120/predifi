"""Read-only tour of the PrediFi API: markets, history and the leaderboard."""

from __future__ import annotations

import asyncio

from predifi_client import Instrumentation, PredifiApiError, PredifiClient


def log_response(info) -> None:  # type: ignore[no-untyped-def]
    # Events carry route templates, status and latency only -- never tokens,
    # addresses, query values or bodies.
    print("{} {} -> {} in {:.1f}ms".format(info.method, info.route, info.status, info.duration_ms))


async def main() -> None:
    async with PredifiClient(
        "http://localhost:3000",
        api_version="v1",
        instrumentation=Instrumentation(on_response=log_response),
    ) as client:
        page = await client.pools.list(status="open", limit=10)
        print(page.total, "open markets")

        async for pool in client.pools.iterate(status="open", limit=10):
            print(pool.pool_id, pool.name)
            break

        board = await client.leaderboard(rank_by="volume", limit=5)
        for entry in board.leaderboard:
            print(entry.rank, entry.user_address, entry.total_volume)

        if page.pools:
            first = page.pools[0]
            async for prediction in client.markets.predictions(first.pool_id, page_size=50):
                print(prediction.user_address, prediction.amount)
                history = await client.users.history(prediction.user_address, limit=5)
                print(len(history.predictions), "predictions in history")
                break

        try:
            await client.pools.get(0)
        except PredifiApiError as error:
            print(error.status, error.code, error)


if __name__ == "__main__":
    asyncio.run(main())
