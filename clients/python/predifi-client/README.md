# PrediFi Python client

`predifi-client` is an official **read-only, asynchronous** Python client for
PrediFi's public HTTP API: markets, prediction history and leaderboards, with
typed models. It mirrors `clients/typescript/predifi-client`.

It does **not** sign transactions, connect to wallets, or handle private keys.

Supported Python: 3.9, 3.10, 3.11, 3.12, 3.13 (tested in CI). Depends on `httpx`.

## Install

```bash
pip install ./clients/python/predifi-client
```

## Usage

```python
import asyncio
from predifi_client import PredifiClient, PredifiApiError

async def main() -> None:
    async with PredifiClient("http://localhost:3000", api_version="v1") as client:
        page = await client.pools.list(status="open", limit=20)
        async for pool in client.pools.iterate(status="open"):
            print(pool.pool_id, pool.name)

        board = await client.leaderboard(rank_by="volume", limit=10)
        history = await client.users.history("G...", limit=5)
        async for p in client.markets.predictions(1, page_size=50):
            print(p.user_address, p.amount)

asyncio.run(main())
```

| Call | Endpoint |
| --- | --- |
| `pools.list / get / iterate` | `GET /api/v1/pools[/{id}]` |
| `markets.predictions_page / predictions` | `GET /api/v1/markets/{id}/predictions` |
| `users.history` | `GET /api/v1/users/{address}/history` |
| `leaderboard`, `pool_leaderboard` | `GET /api/v1/leaderboard`, `/pools/{id}/leaderboard` |
| `health`, `stats`, `api_index` | `GET /api/v1/health`, `/stats`, `/` |

Responses are frozen dataclasses (`Pool`, `PoolList`, `PredictionHistory`,
`LeaderboardResponse`, ...). Unknown server fields are ignored; a missing or
mistyped documented field raises `PredifiResponseError`.

## Errors

All extend `PredifiError`: `PredifiValidationError` (bad base URL/options),
`PredifiNetworkError` (transport failure, original in `__cause__`),
`PredifiApiError` (`status`, `code`, `request_id`, `retryable`, `body`,
`raw_body`, `headers`), `PredifiVersionError` (406 / unsupported version),
`PredifiPaginationError` (repeated cursor / no progress), `PredifiResponseError`.

## Instrumentation (opt-in)

```python
from predifi_client import Instrumentation
hooks = Instrumentation(on_response=lambda e: print(e.route, e.status, e.duration_ms))
PredifiClient(url, instrumentation=hooks)
```

Events hold the method, a redacted route (`/api/v1/users/:param/history`),
query *names*, status, latency and error class/code. Tokens, signatures,
addresses, query values, bodies, hosts and error messages are never included.
Hooks may be sync or async; exceptions in hooks are swallowed. The client does
not retry, so there is no retry hook.

## Webhooks

`predifi_client.webhooks.verify_webhook` implements the consumer side of the
scheme in `sdk/webhook-conformance/README.md`, including replay rejection.
See `examples/webhook_consumer.py`.

## Development

```bash
pip install -e '.[test]'
pytest
```
