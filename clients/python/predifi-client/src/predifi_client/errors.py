"""Exceptions raised by the PrediFi client. Mirrors the TypeScript and Rust clients."""

from __future__ import annotations

from typing import Any, Dict, List, Mapping, Optional


class PredifiError(Exception):
    """Base class for every error raised by this package."""


class PredifiValidationError(PredifiError):
    """A caller supplied value (base URL, pagination options, ...) is invalid."""

    def __init__(self, message: str, field: Optional[str] = None) -> None:
        super().__init__(message)
        self.field = field


class PredifiNetworkError(PredifiError):
    """The request never produced an HTTP response (DNS, TLS, timeout, ...)."""


class PredifiPaginationError(PredifiError):
    """The server returned a cursor/offset sequence that cannot make progress."""

    def __init__(self, message: str, cursor: Optional[str] = None) -> None:
        super().__init__(message)
        self.cursor = cursor


class PredifiResponseError(PredifiError):
    """A successful response did not have the documented shape."""


class PredifiApiError(PredifiError):
    """A non-success HTTP response, or a success envelope carrying an ``error``.

    The parsed body, raw text and headers are kept so callers never lose detail.
    """

    def __init__(
        self,
        message: str,
        *,
        status: Optional[int] = None,
        code: Optional[str] = None,
        request_id: Optional[str] = None,
        retryable: Optional[bool] = None,
        details: Any = None,
        body: Any = None,
        raw_body: str = "",
        headers: Optional[Mapping[str, str]] = None,
    ) -> None:
        super().__init__(message)
        self.status = status
        self.code = code
        self.request_id = request_id
        self.retryable = retryable
        self.details = details
        self.body = body
        self.raw_body = raw_body
        self.headers = headers


class PredifiVersionError(PredifiApiError):
    """The server rejected or has retired the negotiated API version."""

    def __init__(
        self,
        message: str,
        *,
        requested: Optional[str] = None,
        supported: Optional[List[str]] = None,
        **kwargs: Any,
    ) -> None:
        super().__init__(message, **kwargs)
        self.requested = requested
        self.supported = supported


def extract_api_error(payload: Any, raw_body: str, status: int) -> Dict[str, Any]:
    """Normalise the error shapes the backend publishes.

    Handles a top-level ``error`` object, a bare error object, a JSON string and
    a non-JSON body.
    """
    if isinstance(payload, str) and payload.strip():
        return {"message": payload}

    if isinstance(payload, dict):
        nested = payload.get("error")
        source = nested if isinstance(nested, dict) else payload
        message = source.get("message")
        if not isinstance(message, str):
            message = payload.get("message")
        if not isinstance(message, str):
            message = raw_body if raw_body.strip() else "HTTP {}".format(status)

        request_id = source.get("request_id")
        if not isinstance(request_id, str):
            request_id = source.get("requestId")
        retryable = source.get("retryable")
        code = source.get("code")
        return {
            "message": message,
            "code": code if isinstance(code, str) else None,
            "request_id": request_id if isinstance(request_id, str) else None,
            "retryable": retryable if isinstance(retryable, bool) else None,
            "details": source.get("details"),
        }

    return {"message": raw_body if raw_body.strip() else "HTTP {}".format(status)}
