"""Minimal webhook consumer that verifies signatures and rejects replays.

Run it with ``PREDIFI_WEBHOOK_SECRET=... python examples/webhook_consumer.py``.
"""

from __future__ import annotations

import json
import os
from http.server import BaseHTTPRequestHandler, HTTPServer
from typing import Any, Dict, Optional, Sequence, Tuple

from predifi_client.webhooks import (
    SIGNATURE_HEADER,
    MemoryReplayGuard,
    PredifiWebhookError,
    verify_webhook,
)

# One guard per process. Behind several workers, implement the same
# claim()/release() interface on a shared store (e.g. Redis ``SET key NX EX``).
GUARD = MemoryReplayGuard()


def process(event_type: str, data: Dict[str, Any]) -> None:
    """Your idempotent business logic goes here."""
    print("handling", event_type, data)


def handle_delivery(
    raw_body: bytes,
    signature_header: Optional[str],
    *,
    secrets: Sequence[str],
    guard: MemoryReplayGuard = GUARD,
    now: Optional[float] = None,
) -> Tuple[int, Dict[str, str]]:
    """Return the ``(http_status, json_body)`` to answer a delivery with."""
    try:
        event = verify_webhook(
            raw_body, signature_header, secrets, now=now, replay_guard=guard
        )
    except PredifiWebhookError as error:
        # A replayed delivery was already handled once, so it is not processed again.
        return (409 if error.code == "replayed_delivery" else 400), {"error": error.code}

    try:
        process(event.type, event.data)
    except Exception:
        # Let the sender's retry through instead of rejecting it as a replay.
        guard.release(event.id)
        return 500, {"error": "handler_failed"}
    return 204, {}


class Handler(BaseHTTPRequestHandler):
    secrets = [
        s
        for s in (
            os.environ.get("PREDIFI_WEBHOOK_SECRET"),
            os.environ.get("PREDIFI_WEBHOOK_SECRET_PREVIOUS"),
        )
        if s
    ]

    def do_POST(self) -> None:  # noqa: N802 - http.server naming
        length = int(self.headers.get("content-length", "0"))
        raw_body = self.rfile.read(length)  # the exact bytes that were signed
        status, body = handle_delivery(
            raw_body, self.headers.get(SIGNATURE_HEADER), secrets=self.secrets
        )
        self.send_response(status)
        self.end_headers()
        if body:
            self.wfile.write(json.dumps(body).encode("utf-8"))


if __name__ == "__main__":
    HTTPServer(("127.0.0.1", int(os.environ.get("PORT", "8787"))), Handler).serve_forever()
