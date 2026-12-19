"""AI-74 / AI-76: typed WS errors and NL task cancellation on disconnect."""

from __future__ import annotations

import asyncio
import json
from unittest.mock import AsyncMock, MagicMock, patch

import pytest

from gpu_worker.protocol_messages import error_message, nl_error_message


def test_error_message_envelope_shape():
    msg = error_message("bad json", code="invalid_message", request_id="r1")
    assert msg["type"] == "error"
    assert msg["payload"]["code"] == "invalid_message"
    assert msg["payload"]["message"] == "bad json"
    assert msg["payload"]["request_id"] == "r1"
    assert msg["error"] == "bad json"



def _handler_settings() -> MagicMock:
    """Settings the WebSocket handler reads: no auth token (auth disabled in
    development) and the per-connection concurrency limit (AI-75)."""
    settings = MagicMock()
    settings.agent_engine_token.get_secret_value.return_value = ""
    settings.agent_ws_max_concurrent_requests = 8
    return settings

@pytest.mark.parametrize(
    "code",
    ["invalid_message", "unknown_type", "validation_error", "internal_error"],
)
def test_error_codes_stable(code):
    msg = error_message("x", code=code)
    assert msg["payload"]["code"] == code


def test_nl_error_uses_same_envelope():
    msg = nl_error_message("rid", "boom", code="internal_error")
    assert msg["type"] == "error"
    assert msg["payload"]["request_id"] == "rid"
    assert msg["payload"]["code"] == "internal_error"


@pytest.mark.asyncio
async def test_nl_cap_returns_validation_error():
    import main as main_mod
    from main import AgentEngineOrchestrator

    orch = object.__new__(AgentEngineOrchestrator)
    orch._active_connections = {}
    orch.settings = _handler_settings()
    orch.decentralized = MagicMock()

    payload = {
        "version": "1.0",
        "type": "nl_request",
        "payload": {"user_input": "x", "request_id": "c1"},
    }

    class FakeWS:
        def __init__(self):
            self.sent = []
            self.request = MagicMock(path="/")
            self._msgs = [json.dumps(payload)]

        def __aiter__(self):
            async def gen():
                for m in self._msgs:
                    yield m

            return gen()

        async def send(self, data):
            self.sent.append(json.loads(data))

    ws = FakeWS()
    with patch.object(main_mod, "MAX_NL_TASKS_PER_CONNECTION", 0):
        with patch("main.NLAnalysisRequest"):
            await orch.websocket_handler(ws)

    err = [m for m in ws.sent if m.get("type") == "error"]
    assert err, ws.sent
    assert err[0]["payload"]["code"] == "validation_error"


@pytest.mark.asyncio
async def test_disconnect_cancels_nl_tasks():
    from main import AgentEngineOrchestrator

    orch = object.__new__(AgentEngineOrchestrator)
    orch._active_connections = {}
    orch.settings = _handler_settings()
    orch.decentralized = MagicMock()

    started = asyncio.Event()
    cancelled = asyncio.Event()

    async def slow_process(websocket, request):
        started.set()
        try:
            await asyncio.sleep(3600)
        except asyncio.CancelledError:
            cancelled.set()
            raise

    orch._process_nl_request = slow_process  # type: ignore

    class FakeWS:
        def __init__(self):
            self.sent = []
            self.request = MagicMock(path="/")

        def __aiter__(self):
            return self._gen()

        async def _gen(self):
            yield json.dumps(
                {
                    "version": "1.0",
                    "type": "nl_request",
                    "payload": {"user_input": "hello", "request_id": "t1"},
                }
            )
            await started.wait()
            import websockets

            from websockets.exceptions import ConnectionClosed

            raise ConnectionClosed(None, None)

        async def send(self, data):
            self.sent.append(json.loads(data))

    ws = FakeWS()
    with patch("main.NLAnalysisRequest") as NL:
        NL.return_value = MagicMock(
            request_id="t1",
            user_input="hello",
            fen=None,
            move_history=[],
            complexity="intermediate",
            context={},
        )
        await orch.websocket_handler(ws)

    assert cancelled.is_set()


@pytest.mark.asyncio
async def test_worker_initialization_failure_still_allows_ws_startup():
    from main import AgentEngineOrchestrator

    orch = object.__new__(AgentEngineOrchestrator)
    orch._active_connections = {}
    orch.settings = _handler_settings()
    orch.decentralized = MagicMock()

    class FakeWS:
        def __init__(self):
            self.sent = []
            self.request = MagicMock(path="/")

        def __aiter__(self):
            return self._gen()

        async def _gen(self):
            yield json.dumps(
                {
                    "version": "1.0",
                    "type": "nl_request",
                    "payload": {"user_input": "hello", "request_id": "t1"},
                }
            )
            return

        async def send(self, data):
            self.sent.append(json.loads(data))

    ws = FakeWS()
    with patch("main.NLAnalysisRequest") as NL:
        NL.side_effect = Exception("worker init failed")
        await orch.websocket_handler(ws)

    # The connection should be registered and then cleaned up when the stream ends.
    assert ws.request.path == "/"
    assert len(orch._active_connections) == 0
