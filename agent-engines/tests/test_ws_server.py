"""WebSocket server tests: authentication (AI-72), per-connection concurrency
(AI-75), and the health/readiness probes (AI-77).

Each test runs the real ``AgentEngineOrchestrator`` server on a free local
port. The engine workers are replaced with in-memory fakes so no engine binary
is needed.
"""

from __future__ import annotations

import asyncio
import json
import logging
import socket
import urllib.error
import urllib.request
from typing import Any

import pytest
import websockets
from websockets.asyncio.client import connect

from gpu_worker.config import WorkerConfig
from gpu_worker.models import AnalysisRequest, AnalysisResult, WorkerStatus
from gpu_worker.pool import WorkerPool
from gpu_worker.settings import Settings, SettingsError
from main import AgentEngineOrchestrator

TOKEN = "test-agent-engine-token-0123456789"
START_FEN = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1"
RECV_TIMEOUT = 5


# ---------------------------------------------------------------------------
# Fakes and helpers
# ---------------------------------------------------------------------------


class FakeWorker:
    """Stands in for GPUAnalysisWorker; ``start`` waits on an optional gate."""

    def __init__(self, gate: asyncio.Event | None = None) -> None:
        self._gate = gate
        self.status = WorkerStatus.OFFLINE
        self.load = 0

    async def start(self) -> None:
        if self._gate is not None:
            await self._gate.wait()
        self.status = WorkerStatus.IDLE

    async def shutdown(self) -> None:
        self.status = WorkerStatus.SHUTTING_DOWN


def free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def make_orchestrator(
    *, gate: asyncio.Event | None = None, **overrides: Any
) -> AgentEngineOrchestrator:
    values: dict[str, Any] = {
        "ENVIRONMENT": "production",
        "AGENT_ENGINE_TOKEN": TOKEN,
        "AGENT_WS_HOST": "127.0.0.1",
        "AGENT_WS_PORT": free_port(),
        "ENGINE_BACKEND": "stockfish",
        "STOCKFISH_PATH": "/nonexistent/stockfish",
    }
    values.update(overrides)
    orchestrator = AgentEngineOrchestrator(node_id="test-node", settings=Settings(**values))
    pool = WorkerPool(
        [WorkerConfig(engine_backend="stockfish", engine_path="/nonexistent/stockfish")],
        [],
        worker_factory=lambda _cfg, _book: FakeWorker(gate),
    )
    orchestrator.pool = pool
    orchestrator.decentralized.pool = pool
    return orchestrator


def ws_url(orchestrator: AgentEngineOrchestrator, suffix: str = "/") -> str:
    return f"ws://127.0.0.1:{orchestrator.settings.agent_ws_port}{suffix}"


def auth_headers(token: str = TOKEN) -> dict[str, str]:
    return {"Authorization": f"Bearer {token}"}


def analysis_message(request_id: str) -> str:
    return json.dumps(
        {"version": "1.0", "type": "analysis", "payload": {"id": request_id, "fen": START_FEN}}
    )


async def http_get(orchestrator: AgentEngineOrchestrator, path: str) -> int:
    url = f"http://127.0.0.1:{orchestrator.settings.agent_ws_port}{path}"

    def fetch() -> int:
        try:
            with urllib.request.urlopen(url, timeout=RECV_TIMEOUT) as response:
                return response.status
        except urllib.error.HTTPError as exc:
            return exc.code

    return await asyncio.to_thread(fetch)


async def recv_json(ws) -> dict[str, Any]:
    return json.loads(await asyncio.wait_for(ws.recv(), RECV_TIMEOUT))


async def expect_policy_violation(ws) -> None:
    with pytest.raises(websockets.exceptions.ConnectionClosed) as excinfo:
        await asyncio.wait_for(ws.recv(), RECV_TIMEOUT)
    assert excinfo.value.rcvd is not None
    assert excinfo.value.rcvd.code == 1008


@pytest.fixture
async def server():
    """A started orchestrator whose analysis calls are recorded."""
    orchestrator = make_orchestrator()
    calls: list[str] = []

    async def submit_task(request: AnalysisRequest) -> AnalysisResult:
        calls.append(request.id)
        return AnalysisResult(request_id=request.id, best_move="e2e4")

    orchestrator.decentralized.submit_task = submit_task
    orchestrator.submitted = calls  # type: ignore[attr-defined]
    await orchestrator.start()
    try:
        yield orchestrator
    finally:
        await orchestrator.shutdown()


# ---------------------------------------------------------------------------
# AI-72: authentication
# ---------------------------------------------------------------------------


async def test_valid_credential_is_accepted(server) -> None:
    async with connect(ws_url(server), additional_headers=auth_headers()) as ws:
        await ws.send(analysis_message("req-ok"))
        reply = await recv_json(ws)
    assert reply["type"] == "analysis_complete"
    assert reply["payload"]["request_id"] == "req-ok"
    assert server.submitted == ["req-ok"]


@pytest.mark.parametrize(
    "headers",
    [
        pytest.param({}, id="missing"),
        pytest.param(auth_headers("wrong-token-wrong-token-wrong"), id="wrong"),
        pytest.param({"Authorization": f"Basic {TOKEN}"}, id="wrong-scheme"),
        pytest.param({"Authorization": "Bearer "}, id="empty"),
    ],
)
async def test_bad_credentials_are_closed_before_any_request(server, headers, caplog) -> None:
    caplog.set_level(logging.WARNING, logger="KnightVerse.AgentEngine")
    async with connect(ws_url(server), additional_headers=headers) as ws:
        # Even a request sent straight after the handshake must not be processed.
        try:
            await ws.send(analysis_message("req-denied"))
        except websockets.exceptions.ConnectionClosed:
            pass
        await expect_policy_violation(ws)

    assert server.submitted == []
    rejected = [r for r in caplog.records if "Rejected WebSocket connection" in r.getMessage()]
    assert rejected, "the rejected attempt must be logged"
    # Neither the expected token nor the presented one may appear in logs.
    for record in caplog.records:
        assert TOKEN not in record.getMessage()
        assert "wrong-token-wrong-token-wrong" not in record.getMessage()


async def test_token_in_query_string_is_not_accepted(server) -> None:
    async with connect(ws_url(server, f"/?token={TOKEN}")) as ws:
        await expect_policy_violation(ws)
    assert server.submitted == []


async def test_production_requires_a_token() -> None:
    orchestrator = make_orchestrator(AGENT_ENGINE_TOKEN="")
    with pytest.raises(SettingsError, match="AGENT_ENGINE_TOKEN"):
        await orchestrator.start()
    assert orchestrator._ws_server is None


async def test_short_token_is_rejected() -> None:
    orchestrator = make_orchestrator(AGENT_ENGINE_TOKEN="too-short")
    with pytest.raises(SettingsError, match="at least 16"):
        await orchestrator.start()


async def test_development_still_enforces_a_configured_token() -> None:
    orchestrator = make_orchestrator(ENVIRONMENT="development")
    await orchestrator.start()
    try:
        async with connect(ws_url(orchestrator)) as ws:
            await expect_policy_violation(ws)
    finally:
        await orchestrator.shutdown()


async def test_development_without_token_allows_connections() -> None:
    orchestrator = make_orchestrator(ENVIRONMENT="development", AGENT_ENGINE_TOKEN="")
    await orchestrator.start()
    try:
        async with connect(ws_url(orchestrator)) as ws:
            await ws.send(json.dumps({"type": "ping"}))
            reply = await recv_json(ws)
        assert "Unknown request type" in reply["error"]
    finally:
        await orchestrator.shutdown()


# ---------------------------------------------------------------------------
# AI-75: concurrent requests per connection
# ---------------------------------------------------------------------------


async def test_fast_result_arrives_before_slow_one_on_same_connection() -> None:
    orchestrator = make_orchestrator()
    release_slow = asyncio.Event()

    async def submit_task(request: AnalysisRequest) -> AnalysisResult:
        if request.id == "slow":
            # Finishes only once the test has already seen the fast result, so
            # a server that serialises requests would time out here.
            await asyncio.wait_for(release_slow.wait(), RECV_TIMEOUT * 2)
        return AnalysisResult(request_id=request.id, best_move="e2e4")

    orchestrator.decentralized.submit_task = submit_task
    await orchestrator.start()
    try:
        async with connect(ws_url(orchestrator), additional_headers=auth_headers()) as ws:
            await ws.send(analysis_message("slow"))
            await ws.send(analysis_message("fast"))

            first = await recv_json(ws)
            assert first["type"] == "analysis_complete"
            assert first["payload"]["request_id"] == "fast"

            release_slow.set()
            second = await recv_json(ws)
            assert second["payload"]["request_id"] == "slow"
    finally:
        await orchestrator.shutdown()


async def test_concurrency_per_connection_is_bounded() -> None:
    orchestrator = make_orchestrator(AGENT_WS_MAX_CONCURRENT_REQUESTS=2)
    release = asyncio.Event()
    in_flight = 0
    peak = 0

    async def submit_task(request: AnalysisRequest) -> AnalysisResult:
        nonlocal in_flight, peak
        in_flight += 1
        peak = max(peak, in_flight)
        try:
            await asyncio.wait_for(release.wait(), RECV_TIMEOUT * 2)
        finally:
            in_flight -= 1
        return AnalysisResult(request_id=request.id, best_move="e2e4")

    orchestrator.decentralized.submit_task = submit_task
    await orchestrator.start()
    try:
        async with connect(ws_url(orchestrator), additional_headers=auth_headers()) as ws:
            for i in range(5):
                await ws.send(analysis_message(f"req-{i}"))
            # Give the server time to pick up everything it is allowed to.
            for _ in range(50):
                if in_flight == 2:
                    break
                await asyncio.sleep(0.02)
            await asyncio.sleep(0.1)
            assert in_flight == 2

            release.set()
            ids = {(await recv_json(ws))["payload"]["request_id"] for _ in range(5)}
        assert ids == {f"req-{i}" for i in range(5)}
        assert peak == 2
    finally:
        await orchestrator.shutdown()


async def test_failed_analysis_error_is_tagged_with_request_id() -> None:
    orchestrator = make_orchestrator()

    async def submit_task(request: AnalysisRequest) -> AnalysisResult:
        raise RuntimeError("engine crashed")

    orchestrator.decentralized.submit_task = submit_task
    await orchestrator.start()
    try:
        async with connect(ws_url(orchestrator), additional_headers=auth_headers()) as ws:
            await ws.send(analysis_message("boom"))
            reply = await recv_json(ws)
            assert reply["type"] == "error"
            assert reply["payload"]["request_id"] == "boom"
            assert "engine crashed" in reply["payload"]["message"]
            # The connection survives the failure.
            await ws.send(json.dumps({"type": "ping"}))
            assert "Unknown request type" in (await recv_json(ws))["error"]
    finally:
        await orchestrator.shutdown()


# ---------------------------------------------------------------------------
# AI-77: health and readiness
# ---------------------------------------------------------------------------


async def test_readyz_fails_until_engines_are_ready_then_succeeds() -> None:
    gate = asyncio.Event()
    orchestrator = make_orchestrator(gate=gate)
    starting = asyncio.create_task(orchestrator.start())
    try:
        # The server comes up while the engines are still starting.
        for _ in range(100):
            if orchestrator._ws_server is not None:
                break
            await asyncio.sleep(0.01)
        assert await http_get(orchestrator, "/healthz") == 200
        assert await http_get(orchestrator, "/readyz") == 503
        assert not starting.done()

        gate.set()
        await asyncio.wait_for(starting, RECV_TIMEOUT)

        assert await http_get(orchestrator, "/readyz") == 200
        assert await http_get(orchestrator, "/healthz") == 200
    finally:
        gate.set()
        if not starting.done():
            await starting
        await orchestrator.shutdown()


async def test_readyz_fails_when_no_worker_is_assignable() -> None:
    orchestrator = make_orchestrator()
    await orchestrator.start()
    try:
        assert await http_get(orchestrator, "/readyz") == 200
        for worker in orchestrator.pool._workers:
            worker.status = WorkerStatus.ERROR
        assert await http_get(orchestrator, "/readyz") == 503
        assert await http_get(orchestrator, "/healthz") == 200
    finally:
        await orchestrator.shutdown()


async def test_probes_need_no_credential_and_never_analyse() -> None:
    orchestrator = make_orchestrator()
    calls: list[str] = []

    async def submit_task(request: AnalysisRequest) -> AnalysisResult:
        calls.append(request.id)
        return AnalysisResult(request_id=request.id, best_move="e2e4")

    orchestrator.decentralized.submit_task = submit_task
    await orchestrator.start()
    try:
        assert await http_get(orchestrator, "/healthz") == 200
        assert await http_get(orchestrator, "/readyz?verbose=1") == 200
        assert calls == []
    finally:
        await orchestrator.shutdown()


def test_ready_worker_count_is_zero_before_start() -> None:
    pool = WorkerPool(
        [WorkerConfig(engine_backend="stockfish", engine_path="/nonexistent/stockfish")],
        [],
        worker_factory=lambda _cfg, _book: FakeWorker(),
    )
    assert pool.ready_worker_count() == 0
