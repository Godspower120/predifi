"""Consumer-side verification for PrediFi webhook deliveries.

Scheme (version ``v1``, see ``sdk/webhook-conformance/README.md``)::

    X-Predifi-Signature: t=<unix seconds>,v1=<hex>[,v1=<hex>...]
    v1 = HMAC-SHA256(secret, "<t>." + <raw request body bytes>)

Verification order is fixed so every SDK reports the same error for the same
input: header shape, timestamp skew, signature, envelope shape, replay.
"""

from __future__ import annotations

import hashlib
import hmac
import json
import re
import time
from dataclasses import dataclass
from typing import Any, Callable, Dict, List, Optional, Sequence, Tuple, Union

from .errors import PredifiError, PredifiValidationError

SIGNATURE_HEADER = "x-predifi-signature"
DEFAULT_TOLERANCE_SECONDS = 300
MAX_SIGNATURES = 8

_HEX_SIG = re.compile(r"[0-9a-fA-F]{64}")
_DIGITS = re.compile(r"[0-9]{1,15}")

Secret = Union[str, bytes]
Body = Union[str, bytes]


class PredifiWebhookError(PredifiError):
    """A delivery failed verification. ``code`` is stable across SDKs.

    Codes: ``missing_signature``, ``malformed_signature_header``,
    ``timestamp_out_of_tolerance``, ``signature_mismatch``,
    ``malformed_envelope``, ``replayed_delivery``.
    """

    def __init__(self, code: str, message: str) -> None:
        super().__init__(message)
        self.code = code


@dataclass(frozen=True)
class WebhookEnvelope:
    #: Unique per delivery; the replay-protection key.
    id: str
    type: str
    created_at: str
    data: Dict[str, Any]


class MemoryReplayGuard:
    """Process-local replay guard. Use a shared store behind several workers.

    Any object with ``claim(id, expires_at) -> bool`` (and optionally
    ``release(id)``) can replace it, e.g. one backed by Redis ``SET NX EX``.
    """

    def __init__(self, clock: Optional[Callable[[], float]] = None) -> None:
        self._clock = clock or time.time
        self._seen: Dict[str, float] = {}

    def claim(self, event_id: str, expires_at: float) -> bool:
        """Record ``event_id``; return ``False`` if it was already recorded."""
        now = self._clock()
        for key in [k for k, expiry in self._seen.items() if expiry <= now]:
            del self._seen[key]
        if event_id in self._seen:
            return False
        self._seen[event_id] = expires_at
        return True

    def release(self, event_id: str) -> None:
        """Forget ``event_id`` so the sender's retry is not seen as a replay."""
        self._seen.pop(event_id, None)

    def __len__(self) -> int:
        return len(self._seen)


def _as_bytes(value: Union[str, bytes]) -> bytes:
    return value.encode("utf-8") if isinstance(value, str) else bytes(value)


def _compute(secret: Secret, timestamp: int, body: bytes) -> str:
    mac = hmac.new(_as_bytes(secret), "{}.".format(timestamp).encode("ascii"), hashlib.sha256)
    mac.update(body)
    return mac.hexdigest()


def sign_webhook(secret: Secret, timestamp: int, raw_body: Body) -> str:
    """Build an ``X-Predifi-Signature`` value. For senders and consumer tests."""
    return "t={},v1={}".format(timestamp, _compute(secret, timestamp, _as_bytes(raw_body)))


def parse_signature_header(header: Optional[str]) -> Tuple[int, List[str]]:
    if header is None or not header.strip():
        raise PredifiWebhookError("missing_signature", "signature header is missing")

    timestamp: Optional[int] = None
    signatures: List[str] = []
    for part in header.split(","):
        eq = part.find("=")
        if eq <= 0:
            raise PredifiWebhookError("malformed_signature_header", "header entry is not key=value")
        key = part[:eq].strip()
        value = part[eq + 1 :].strip()
        if key == "t":
            if timestamp is not None or not _DIGITS.fullmatch(value):
                raise PredifiWebhookError(
                    "malformed_signature_header", "t must appear once as digits"
                )
            timestamp = int(value)
        elif key == "v1":
            if not _HEX_SIG.fullmatch(value):
                raise PredifiWebhookError(
                    "malformed_signature_header", "v1 must be 64 hex characters"
                )
            signatures.append(value.lower())
        # Unknown keys (future schemes) are ignored on purpose.

    if timestamp is None:
        raise PredifiWebhookError("malformed_signature_header", "header has no t= timestamp")
    if not 1 <= len(signatures) <= MAX_SIGNATURES:
        raise PredifiWebhookError(
            "malformed_signature_header",
            "header must carry between 1 and {} v1 signatures".format(MAX_SIGNATURES),
        )
    return timestamp, signatures


def _reject_constant(name: str) -> Any:
    raise ValueError("non-standard JSON constant {}".format(name))


def _parse_envelope(body: bytes) -> WebhookEnvelope:
    try:
        value = json.loads(body.decode("utf-8"), parse_constant=_reject_constant)
    except (UnicodeDecodeError, ValueError):
        raise PredifiWebhookError("malformed_envelope", "body is not valid UTF-8 JSON") from None
    if not isinstance(value, dict):
        raise PredifiWebhookError("malformed_envelope", "envelope must be a JSON object")

    event_id = value.get("id")
    if not isinstance(event_id, str) or event_id == "" or len(event_id) > 255:
        raise PredifiWebhookError("malformed_envelope", "id must be a non-empty string")
    event_type = value.get("type")
    if not isinstance(event_type, str) or event_type == "":
        raise PredifiWebhookError("malformed_envelope", "type must be a non-empty string")
    created_at = value.get("created_at")
    if not isinstance(created_at, str) or created_at == "":
        raise PredifiWebhookError("malformed_envelope", "created_at must be a non-empty string")
    data = value.get("data")
    if not isinstance(data, dict):
        raise PredifiWebhookError("malformed_envelope", "data must be a JSON object")
    return WebhookEnvelope(id=event_id, type=event_type, created_at=created_at, data=data)


def verify_webhook(
    raw_body: Body,
    signature_header: Optional[str],
    secrets: Sequence[Secret],
    *,
    now: Optional[float] = None,
    tolerance_seconds: float = DEFAULT_TOLERANCE_SECONDS,
    replay_guard: Optional[Any] = None,
) -> WebhookEnvelope:
    """Verify a delivery and return its envelope, or raise ``PredifiWebhookError``.

    ``raw_body`` must be the exact bytes received, never a re-serialised parse.
    List every secret still allowed to verify (new first) to support rotation.
    Only a delivery that passes every check reaches ``replay_guard``, so
    unauthenticated traffic can never fill it.
    """
    if len(secrets) == 0:
        raise PredifiValidationError("at least one webhook secret is required", "secrets")
    if tolerance_seconds < 0:
        raise PredifiValidationError("tolerance_seconds must be >= 0", "tolerance_seconds")

    timestamp, candidates = parse_signature_header(signature_header)
    current = time.time() if now is None else now
    if abs(int(current) - timestamp) > tolerance_seconds:
        raise PredifiWebhookError(
            "timestamp_out_of_tolerance",
            "timestamp is outside the {}s tolerance".format(tolerance_seconds),
        )

    body = _as_bytes(raw_body)
    matched = False
    for secret in secrets:
        expected = _compute(secret, timestamp, body)
        for candidate in candidates:
            if hmac.compare_digest(expected, candidate):
                matched = True
    if not matched:
        raise PredifiWebhookError("signature_mismatch", "no signature matched a known secret")

    envelope = _parse_envelope(body)

    if replay_guard is not None:
        if not replay_guard.claim(envelope.id, timestamp + tolerance_seconds + 1):
            raise PredifiWebhookError(
                "replayed_delivery", "delivery {} was already seen".format(envelope.id)
            )
    return envelope
