"""Opt-in, privacy-safe request instrumentation.

Events describe *what kind* of request happened and how it went, never its
contents. They deliberately omit header values (tokens, signatures), query and
body values, the host, raw error messages and every dynamic path segment
(addresses, ids, hashes) -- those collapse to ``:param``.

This client does not retry, so there is no retry hook; every event carries
``attempt == 1``.
"""

from __future__ import annotations

import inspect
import re
from dataclasses import dataclass
from typing import Any, Awaitable, Callable, Mapping, Optional, Tuple, Union

_LITERAL_SEGMENT = re.compile(r"[a-z][a-z0-9_-]{0,23}")
_HEX_BLOB = re.compile(r"[a-f0-9]{16,}")
_QUERY_KEY = re.compile(r"[A-Za-z][A-Za-z0-9_.-]{0,31}")


@dataclass(frozen=True)
class RequestInfo:
    method: str
    #: Redacted route template, e.g. ``/api/v1/users/:param/history``.
    route: str
    #: Query parameter names only; values are never exposed.
    query_keys: Tuple[str, ...]
    attempt: int = 1


@dataclass(frozen=True)
class ResponseInfo(RequestInfo):
    status: int = 0
    ok: bool = False
    duration_ms: float = 0.0


@dataclass(frozen=True)
class ErrorInfo(RequestInfo):
    duration_ms: float = 0.0
    #: Class name of the raised error, e.g. ``PredifiApiError``.
    error_name: str = ""
    status: Optional[int] = None
    #: Server-published error code, when present.
    error_code: Optional[str] = None
    retryable: Optional[bool] = None


Hook = Callable[[Any], Union[None, Awaitable[None]]]


@dataclass
class Instrumentation:
    """Callbacks may be plain functions or coroutine functions."""

    on_request: Optional[Callable[[RequestInfo], Union[None, Awaitable[None]]]] = None
    on_response: Optional[Callable[[ResponseInfo], Union[None, Awaitable[None]]]] = None
    on_error: Optional[Callable[[ErrorInfo], Union[None, Awaitable[None]]]] = None
    #: Monotonic clock in seconds; defaults to ``time.perf_counter``.
    clock: Optional[Callable[[], float]] = None


def redact_path(path: str, api_prefix: bool = True) -> str:
    """Collapse every dynamic path segment to ``:param``.

    Only short lowercase route words survive (``pools``, ``leaderboard``,
    ``v1``). Stellar addresses and seeds, numeric ids, JWTs and hex digests all
    fail that test and are replaced.
    """
    segments = []
    for segment in path.split("?")[0].split("/"):
        if segment == "":
            continue
        keep = _LITERAL_SEGMENT.fullmatch(segment) and not _HEX_BLOB.fullmatch(segment)
        segments.append(segment if keep else ":param")
    prefix = ["api", "v1"] if api_prefix else []
    return "/" + "/".join(prefix + segments)


def redact_query_keys(query: Optional[Mapping[str, Any]]) -> Tuple[str, ...]:
    if not query:
        return ()
    keys = [
        key if _QUERY_KEY.fullmatch(key) else "?"
        for key, value in query.items()
        if value is not None
    ]
    return tuple(sorted(keys))


async def emit(hook: Optional[Hook], info: Any) -> None:
    """Invoke a hook so that a failing hook can never affect a request."""
    if hook is None:
        return
    try:
        result = hook(info)
        if inspect.isawaitable(result):
            await result
    except Exception:  # instrumentation is best-effort by contract
        pass
