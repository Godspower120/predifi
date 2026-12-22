"""Low-level asynchronous HTTP transport shared by every typed resource."""

from __future__ import annotations

import json
import time
from typing import Any, Dict, Mapping, Optional
from urllib.parse import urlsplit, urlunsplit

import httpx

from .errors import (
    PredifiApiError,
    PredifiNetworkError,
    PredifiValidationError,
    PredifiVersionError,
    extract_api_error,
)
from .instrumentation import (
    ErrorInfo,
    Instrumentation,
    RequestInfo,
    ResponseInfo,
    emit,
    redact_path,
    redact_query_keys,
)


def normalize_base_url(value: str) -> str:
    try:
        parts = urlsplit(value)
    except ValueError as exc:
        raise PredifiValidationError("invalid base URL: {}".format(value), "base_url") from exc
    if parts.scheme not in ("http", "https") or not parts.netloc:
        raise PredifiValidationError("base_url must be an absolute http(s) URL", "base_url")
    if parts.query or parts.fragment:
        raise PredifiValidationError("base_url must not include a query or fragment", "base_url")
    return urlunsplit((parts.scheme, parts.netloc, parts.path.rstrip("/"), "", ""))


def build_query(params: Optional[Mapping[str, Any]]) -> Dict[str, str]:
    """Serialise query parameters the way the backend expects them."""
    out: Dict[str, str] = {}
    for key, value in (params or {}).items():
        if value is None:
            continue
        if isinstance(value, (list, tuple)):
            if value:
                out[key] = ",".join(str(item) for item in value)
        elif isinstance(value, bool):
            out[key] = "true" if value else "false"
        else:
            out[key] = str(value)
    return out


def _parse_json(text: str) -> Any:
    if not text.strip():
        return None
    try:
        return json.loads(text)
    except ValueError:
        return None


def _is_unsupported_version(parsed: Any) -> bool:
    if not isinstance(parsed, dict):
        return False
    source = parsed.get("error") if isinstance(parsed.get("error"), dict) else parsed
    return source.get("code") in ("UNSUPPORTED_API_VERSION", "API_VERSION_NOT_SUPPORTED")


class PredifiHttp:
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
        self.base_url = normalize_base_url(base_url)
        self.api_version = api_version
        #: Version reported by the most recent response, when the server sends one.
        self.last_api_version: Optional[str] = None
        self._headers = dict(headers or {})
        self._instrumentation = instrumentation
        self._client = httpx.AsyncClient(timeout=timeout, transport=transport)

    async def aclose(self) -> None:
        await self._client.aclose()

    def resolve_url(self, path: str, api_prefix: bool = True) -> str:
        clean = path.lstrip("/")
        prefix = "/api/v1/" if api_prefix else "/"
        return "{}{}{}".format(self.base_url, prefix, clean)

    async def get(
        self,
        path: str,
        *,
        params: Optional[Mapping[str, Any]] = None,
        api_prefix: bool = True,
    ) -> Any:
        url = self.resolve_url(path, api_prefix)
        headers = dict(self._headers)
        if self.api_version:
            headers["accept-version"] = self.api_version

        hooks = self._instrumentation
        clock = (hooks.clock if hooks and hooks.clock else None) or time.perf_counter
        base = dict(
            method="GET",
            route=redact_path(path, api_prefix),
            query_keys=redact_query_keys(params),
            attempt=1,
        )
        await emit(hooks.on_request if hooks else None, RequestInfo(**base))
        started = clock()

        try:
            try:
                response = await self._client.get(url, params=build_query(params), headers=headers)
            except httpx.HTTPError as exc:
                raise PredifiNetworkError("request to {} failed".format(url)) from exc

            await emit(
                hooks.on_response if hooks else None,
                ResponseInfo(
                    **base,
                    status=response.status_code,
                    ok=response.is_success,
                    duration_ms=(clock() - started) * 1000.0,
                ),
            )
            return self._interpret(response)
        except Exception as exc:
            api = exc if isinstance(exc, PredifiApiError) else None
            await emit(
                hooks.on_error if hooks else None,
                ErrorInfo(
                    **base,
                    duration_ms=(clock() - started) * 1000.0,
                    error_name=type(exc).__name__,
                    status=api.status if api else None,
                    error_code=api.code if api else None,
                    retryable=api.retryable if api else None,
                ),
            )
            raise

    def _interpret(self, response: httpx.Response) -> Any:
        version = response.headers.get("x-api-version") or response.headers.get(
            "x-predifi-api-version"
        )
        if version:
            self.last_api_version = version

        raw = response.text
        parsed = _parse_json(raw)
        headers = dict(response.headers)

        if not response.is_success:
            if response.status_code == 406 or _is_unsupported_version(parsed):
                raise PredifiVersionError(
                    "API version {} is not supported by {}".format(
                        self.api_version or "(unspecified)", self.base_url
                    ),
                    status=response.status_code,
                    requested=self.api_version,
                    body=parsed if parsed is not None else raw,
                    raw_body=raw,
                    headers=headers,
                )
            info = extract_api_error(parsed, raw, response.status_code)
            raise PredifiApiError(
                info["message"],
                status=response.status_code,
                code=info.get("code"),
                request_id=info.get("request_id"),
                retryable=info.get("retryable"),
                details=info.get("details"),
                body=parsed if parsed is not None else raw,
                raw_body=raw,
                headers=headers,
            )

        if isinstance(parsed, dict) and parsed.get("status") == "error":
            info = extract_api_error(parsed, raw, response.status_code)
            raise PredifiApiError(
                info["message"],
                status=response.status_code,
                code=info.get("code"),
                request_id=info.get("request_id"),
                retryable=info.get("retryable"),
                details=info.get("details"),
                body=parsed,
                raw_body=raw,
                headers=headers,
            )

        if isinstance(parsed, dict) and parsed.get("status") == "success" and "data" in parsed:
            return parsed["data"]
        return parsed
