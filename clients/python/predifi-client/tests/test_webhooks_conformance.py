from __future__ import annotations

import base64
import importlib.util
import json
from pathlib import Path
from typing import Any, Dict

import pytest

from predifi_client import PredifiValidationError
from predifi_client.webhooks import (
    MemoryReplayGuard,
    PredifiWebhookError,
    sign_webhook,
    verify_webhook,
)

ROOT = Path(__file__).resolve().parents[4]
FIXTURES = json.loads((ROOT / "sdk" / "webhook-conformance" / "fixtures" / "v1.json").read_text("utf-8"))


def raw_body(vector: Dict[str, Any]) -> bytes:
    if "body_base64" in vector:
        return base64.b64decode(vector["body_base64"])
    return vector["body"].encode("utf-8")


def run(vector: Dict[str, Any], secrets: Any, guard: Any = None) -> Dict[str, Any]:
    try:
        envelope = verify_webhook(
            raw_body(vector),
            vector["signature_header"],
            secrets,
            now=vector["now"],
            tolerance_seconds=FIXTURES["tolerance_seconds"],
            replay_guard=guard,
        )
    except PredifiWebhookError as error:
        return {"ok": False, "code": error.code}
    return {"ok": True, "event_id": envelope.id}


@pytest.mark.parametrize("vector", FIXTURES["cases"], ids=lambda v: v["name"])
def test_conformance_case(vector: Dict[str, Any]) -> None:
    assert run(vector, vector["secrets"]) == vector["expect"], vector["description"]


@pytest.mark.parametrize("sequence", FIXTURES["sequences"], ids=lambda s: s["name"])
def test_conformance_sequence(sequence: Dict[str, Any]) -> None:
    clock = {"now": 0}
    guard = MemoryReplayGuard(clock=lambda: clock["now"])
    for index, step in enumerate(sequence["steps"], start=1):
        if step.get("action") == "release":
            guard.release(step["id"])
            continue
        clock["now"] = step["now"]
        assert run(step, sequence["secrets"], guard) == step["expect"], "{} (step {})".format(
            sequence["description"], index
        )


def test_sign_webhook_round_trips() -> None:
    body = json.dumps({"id": "evt_x", "type": "t", "created_at": "now", "data": {}})
    header = sign_webhook("s3cret", 1000, body)
    assert verify_webhook(body, header, ["s3cret"], now=1000).id == "evt_x"


def test_configuration_mistakes_are_validation_errors() -> None:
    header = "t=1,v1=" + "a" * 64
    with pytest.raises(PredifiValidationError):
        verify_webhook("{}", header, [])
    with pytest.raises(PredifiValidationError):
        verify_webhook("{}", header, ["k"], tolerance_seconds=-1)


def test_memory_guard_prunes_expired_ids() -> None:
    clock = {"now": 100}
    guard = MemoryReplayGuard(clock=lambda: clock["now"])
    assert guard.claim("a", 150) is True
    assert guard.claim("a", 150) is False
    clock["now"] = 150
    assert guard.claim("b", 400) is True
    assert len(guard) == 1
    assert guard.claim("a", 500) is True


def test_example_consumer_rejects_replays() -> None:
    path = Path(__file__).resolve().parents[1] / "examples" / "webhook_consumer.py"
    spec = importlib.util.spec_from_file_location("webhook_consumer_example", path)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)  # type: ignore[union-attr]

    secret, now = "whsec_example_test", 1_800_000_000
    body = json.dumps({"id": "evt_ex_1", "type": "pool.created", "created_at": "t", "data": {"pool_id": 1}}).encode()
    guard = MemoryReplayGuard(clock=lambda: now)

    def deliver(header: str) -> int:
        return module.handle_delivery(body, header, secrets=[secret], guard=guard, now=now)[0]

    signature = sign_webhook(secret, now, body)
    assert deliver(signature) == 204
    assert deliver(signature) == 409
    assert deliver(sign_webhook(secret, now + 1, body)) == 409
    assert deliver(sign_webhook("wrong", now, body)) == 400
    assert deliver(sign_webhook(secret, now - 3600, body)) == 400
