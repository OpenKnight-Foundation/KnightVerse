from __future__ import annotations

import asyncio
import hmac
import json
import logging
import os
import signal
import sys
import uuid
from contextlib import suppress
from datetime import datetime, timezone
from enum import Enum
from dataclasses import dataclass, field, asdict
from http import HTTPStatus
from typing import Dict, Any, Coroutine, List, Optional

from gpu_worker.anomaly import BotFarmAnomalyDetector
from gpu_worker.config import WorkerConfig, resolve_engine_path
from gpu_worker.protocol_messages import (
    analysis_complete_message,
    error_message,
    nl_complete_message,
    nl_error_message,
    thinking_message,
    version_of,
)
from gpu_worker.protocol_models import PROTOCOL_VERSION
from gpu_worker.settings import (
    Settings,
    SettingsError,
    load_settings,
    validate_auth_settings,
)
from gpu_worker.pool import WorkerPool
from gpu_worker.decentralized_orchestrator import DecentralizedOrchestrator
from gpu_worker.models import AnalysisRequest, AnalysisResult, NodeInfo
from gpu_worker.elo_middleware import EloAnalysisRequest, EloScalingMiddleware
from gpu_worker.nl_agent import NaturalLanguageAgent
from gpu_worker.nl_models import NLAnalysisRequest, NLAnalysisResponse
from gpu_worker.resource_optimizer import ResourceOptimizer, ResourceTier, ResourceLimits
from gpu_worker.deployment_pipeline import (
    DeploymentPipelineOrchestrator,
    PipelineConfig,
    PipelineResult,
    DeploymentTarget
)
import websockets
from websockets.exceptions import ConnectionClosed
from websockets.asyncio.server import serve as ws_serve
from websockets.frames import CloseCode
from gpu_worker.rate_limiter import RateLimiter

from gpu_worker.logging_context import configure_logging, set_connection_id, set_request_id, clear_context_vars

# Configure logging according to the LOG_FORMAT environment variable.
configure_logging(os.environ.get("LOG_FORMAT", "text"))

logger = logging.getLogger("KnightVerse.AgentEngine")

# Cap concurrent natural-language tasks per WebSocket connection (AI-76).
MAX_NL_TASKS_PER_CONNECTION = int(os.environ.get("MAX_NL_TASKS_PER_CONNECTION", "3"))

# Plain-HTTP probe paths served on the WebSocket port (no credential needed).
HEALTH_PATH = "/healthz"
READY_PATH = "/readyz"
AUTH_CLOSE_REASON = "authentication required"

class EngineType(Enum):
    STOCKFISH = "stockfish"
    LEELA_CHESS_ZERO = "lc0"
    MAIA = "maia"
    CUSTOM = "custom"

class DeploymentStatus(Enum):
    QUEUED = "queued"
    PROVISIONING = "provisioning"
    OPTIMIZING = "optimizing"
    READY = "ready"
    TERMINATED = "terminated"

@dataclass
class EngineConfig:
    engine_type: EngineType
    threads: int = 1
    memory_mb: int = 256
    hash_size_mb: int = 64
    custom_params: Dict[str, Any] = field(default_factory=dict)

class AgentEngineOrchestrator:
    """
    Manages the lifecycle and deployment of AI co-pilot engines for KnightVerse.
    Utilizes DecentralizedOrchestrator for multi-node coordination.
    Features auto-scaling, load balancing, and resource optimization.
    """
    
    def __init__(
        self, node_id: Optional[str] = None, settings: Optional[Settings] = None
    ):
        self.settings = settings or load_settings()
        self.config = WorkerConfig(
            engine_backend=self.settings.engine_backend,
            engine_path=resolve_engine_path(
                self.settings.engine_backend, self.settings
            ),
            max_concurrent_analyses=self.settings.max_concurrent_analyses,
        )
        self.bot_farm_detector = BotFarmAnomalyDetector()
        self.pool = WorkerPool([self.config], [], anomaly_detector=self.bot_farm_detector)
        self.nl_agent = NaturalLanguageAgent(self.pool)
        self.decentralized = DecentralizedOrchestrator(self.pool, node_id=node_id)
        self.resource_optimizer = ResourceOptimizer()
        self.deployment_pipeline = DeploymentPipelineOrchestrator()
        self._active_engines: Dict[str, Dict[str, Any]] = {}
        self._pipelines: Dict[str, DeploymentStatus] = {}
        self._resource_allocations: Dict[str, ResourceLimits] = {}
        # Track active WebSocket connections to push updates
        self._active_connections: Dict[str, Any] = {}
        self._ws_server = None
        # Flipped once the worker pool has started; /readyz also requires at
        # least one assignable worker.
        self._engines_started = False

    # ------------------------------------------------------------------
    # Health and readiness probes
    # ------------------------------------------------------------------

    def is_ready(self) -> bool:
        """Whether the engines can take traffic: the pool has a ready worker.

        Only inspects worker state; it never runs an engine analysis.
        """
        return self._engines_started and self.decentralized.pool.ready_worker_count() > 0

    def process_http_request(self, connection, request):
        """websockets ``process_request`` hook serving the HTTP probes.

        ``GET /healthz`` answers 200 while the process is up. ``GET /readyz``
        answers 200 once the engines are ready and 503 until then. Any other
        path continues with the normal WebSocket handshake.
        """
        path = request.path.split("?", 1)[0]
        if path == HEALTH_PATH:
            return connection.respond(HTTPStatus.OK, "ok\n")
        if path == READY_PATH:
            if self.is_ready():
                return connection.respond(HTTPStatus.OK, "ready\n")
            return connection.respond(HTTPStatus.SERVICE_UNAVAILABLE, "not ready\n")
        return None

    # ------------------------------------------------------------------
    # Authentication
    # ------------------------------------------------------------------

    def _authentication_failure(self, websocket) -> Optional[str]:
        """Return why the handshake credential is unacceptable, or None if it is valid.

        Clients send the shared secret as ``Authorization: Bearer <token>``.
        The token is never logged and never read from the URL.
        """
        expected = self.settings.agent_engine_token.get_secret_value()
        if not expected:
            # Only reachable in development: start() refuses to run in
            # production without a token.
            return None
        request = getattr(websocket, "request", None)
        header = request.headers.get("Authorization") if request is not None else None
        if not header:
            return "missing credential"
        scheme, _, credential = header.strip().partition(" ")
        credential = credential.strip()
        if scheme.lower() != "bearer" or not credential:
            return "malformed credential"
        if not hmac.compare_digest(credential.encode("utf-8"), expected.encode("utf-8")):
            return "invalid credential"
        return None

    # ------------------------------------------------------------------
    # WebSocket handling
    # ------------------------------------------------------------------

    async def websocket_handler(self, websocket):
        """Handle incoming WebSocket connections with real-time push updates.

        The client must present a valid credential; otherwise the connection
        is closed with a policy-violation code before any message is read.

        Analysis and natural-language requests run as concurrent tasks, at
        most ``AGENT_WS_MAX_CONCURRENT_REQUESTS`` per connection. Results are
        sent as each one finishes, tagged with their request id, and the
        server keeps reading new messages while earlier requests run.
        """
        connection_id = str(uuid.uuid4())
        request = getattr(websocket, "request", None)
        path = request.path if request is not None else "/"

        failure = self._authentication_failure(websocket)
        if failure is not None:
            logger.warning(
                "Rejected WebSocket connection %s from %s: %s",
                connection_id,
                getattr(websocket, "remote_address", None),
                failure,
            )
            await websocket.close(CloseCode.POLICY_VIOLATION, AUTH_CLOSE_REASON)
            return

        set_connection_id(connection_id)
        self._active_connections[connection_id] = websocket
        logger.info(f"New WebSocket connection: {connection_id} (path={path})")
        set_connection_id(connection_id)

        # The semaphore is acquired *before* a task is created, so a client
        # can never have more than the limit in flight; once it is reached the
        # read loop waits, which applies backpressure to the client.
        semaphore = asyncio.Semaphore(self.settings.agent_ws_max_concurrent_requests)
        tasks: set[asyncio.Task] = set()
        # NL requests are also counted separately so they can be capped (AI-76).
        nl_tasks: set[asyncio.Task] = set()

        def _on_done(task: asyncio.Task) -> None:
            tasks.discard(task)
            semaphore.release()

        async def dispatch(coro: Coroutine[Any, Any, None]) -> asyncio.Task:
            try:
                await semaphore.acquire()
            except BaseException:
                coro.close()
                raise
            task = asyncio.create_task(coro)
            tasks.add(task)
            task.add_done_callback(_on_done)
            return task

        try:
            async for message in websocket:
                request_id = None
                try:
                    request_data = json.loads(message)
                    if not isinstance(request_data, dict):
                        await websocket.send(json.dumps(error_message(
                            "Message must be a JSON object",
                            code="invalid_message",
                        )))
                        continue
                    request_id = (
                        (request_data.get("payload") or {}).get("request_id")
                        if isinstance(request_data.get("payload"), dict)
                        else request_data.get("request_id")
                    )
                    if version_of(request_data) != PROTOCOL_VERSION:
                        await websocket.send(json.dumps(error_message(
                            f"Unsupported protocol version: {request_data.get('version')}",
                            code="validation_error",
                            request_id=request_id,
                        )))
                        continue
                    request_type = request_data.get("type", "analysis")

                    if request_type == "nl_request":
                        if len(nl_tasks) >= MAX_NL_TASKS_PER_CONNECTION:
                            await websocket.send(json.dumps(error_message(
                                f"Too many in-flight NL requests (max {MAX_NL_TASKS_PER_CONNECTION})",
                                code="validation_error",
                                request_id=request_id,
                            )))
                            continue
                        try:
                            nl_request = NLAnalysisRequest(**request_data["payload"])
                        except (TypeError, ValueError, KeyError) as e:
                            await websocket.send(json.dumps(error_message(
                                str(e),
                                code="validation_error",
                                request_id=request_id,
                            )))
                            continue
                        request_id = nl_request.request_id
                        set_request_id(request_id)

                        await websocket.send(json.dumps(thinking_message(
                            request_id, "processing", "Analyzing your request..."
                        )))

                        nl_task = await dispatch(self._process_nl_request(websocket, nl_request))
                        nl_tasks.add(nl_task)
                        nl_task.add_done_callback(nl_tasks.discard)

                    elif request_type == "analysis":
                        payload = request_data["payload"]
                        analysis_request = EloAnalysisRequest(**payload)
                        await dispatch(self._process_analysis_request(websocket, analysis_request))
                    else:
                        await websocket.send(json.dumps(error_message(
                            f"Unknown request type: {request_type}",
                            code="unknown_type",
                            request_id=request_id,
                        )))

                except json.JSONDecodeError as e:
                    await websocket.send(json.dumps(error_message(
                        f"Invalid JSON: {e}",
                        code="invalid_message",
                        request_id=request_id,
                    )))
                except (TypeError, ValueError) as e:
                    await websocket.send(json.dumps(error_message(
                        str(e),
                        code="validation_error",
                        request_id=request_id,
                    )))
                except Exception as e:
                    logger.error("Unhandled WS error on %s: %s", connection_id, e, exc_info=True)
                    await websocket.send(json.dumps(error_message(
                        "Internal server error",
                        code="internal_error",
                        request_id=request_id,
                    )))

        except websockets.exceptions.ConnectionClosed:
            logger.info(f"WebSocket connection closed: {connection_id}")
        finally:
            # Nobody is left to receive these results; free the capacity.
            for task in list(tasks):
                task.cancel()
            if tasks:
                await asyncio.gather(*tasks, return_exceptions=True)
            self._active_connections.pop(connection_id, None)
            clear_context_vars()

    async def _process_analysis_request(self, websocket, request: EloAnalysisRequest) -> None:
        """Run one analysis and send its result (or error) tagged with the request id."""
        set_request_id(request.id)
        try:
            result = await self.decentralized.submit_task(request)
            await websocket.send(json.dumps(
                analysis_complete_message(result.model_dump())
            ))
        except websockets.exceptions.ConnectionClosed:
            logger.info(f"Connection closed before analysis {request.id} could be delivered")
        except Exception as e:
            logger.error(f"Error processing analysis request {request.id}: {e}", exc_info=True)
            with suppress(websockets.exceptions.ConnectionClosed):
                await websocket.send(json.dumps(error_message(str(e), request_id=request.id)))

    async def _process_nl_request(self, websocket, request: NLAnalysisRequest):
        """Process a natural language request and push all updates through WebSocket."""
        request_id = request.request_id
        if request_id:
            set_request_id(request_id)

        try:
            await websocket.send(json.dumps(thinking_message(
                request_id, "analyzing", "Running chess engine analysis..."
            )))

            response = await self.nl_agent.process_request(
                user_input=request.user_input,
                fen=request.fen,
                move_history=request.move_history,
                complexity=request.complexity,
                context=request.context
            )

            await websocket.send(json.dumps(nl_complete_message(response.to_dict())))

            logger.info(f"Completed NL request {request_id}: intent={response.intent.value}")

        except websockets.exceptions.ConnectionClosed:
            logger.info(f"Connection closed before NL request {request_id} could be delivered")
        except Exception as e:
            logger.error(f"Error processing NL request {request_id}: {e}", exc_info=True)
            with suppress(websockets.exceptions.ConnectionClosed):
                await websocket.send(json.dumps(nl_error_message(request_id, str(e))))

    async def start(self):
        """Start the orchestrator services.

        The server is bound *before* the engines start so that ``/healthz``
        answers immediately while ``/readyz`` reports 503 until the worker
        pool is up. Orchestrators should route traffic only once ready.
        """
        validate_auth_settings(self.settings)
        if not self.settings.agent_engine_token.get_secret_value():
            logger.warning(
                "AGENT_ENGINE_TOKEN is not set: WebSocket authentication is DISABLED "
                "(ENVIRONMENT=development). Never run like this in production."
            )

        host = self.settings.agent_ws_host
        port = self.settings.agent_ws_port
        self._ws_server = await ws_serve(
            self.websocket_handler,
            host,
            port,
            process_request=self.process_http_request,
        )
        logger.info(f"WebSocket server started on ws://{host}:{port}")

        try:
            await self.decentralized.start()
        except BaseException:
            await self._close_ws_server()
            raise
        self._engines_started = True
        logger.info("Engines started; readiness probe now reports ready")

    async def _close_ws_server(self) -> None:
        if self._ws_server is not None:
            self._ws_server.close()
            await self._ws_server.wait_closed()
            self._ws_server = None

    async def shutdown(self):
        """Shutdown the orchestrator services."""
        # Stop advertising readiness first so traffic drains away.
        self._engines_started = False
        if self._ws_server is not None:
            self._ws_server.close()
            await self._ws_server.wait_closed()
            self._ws_server = None
        await self.decentralized.shutdown()

    async def provision_engine(
        self,
        agent_id: str,
        config: EngineConfig,
        resource_tier: ResourceTier = ResourceTier.STANDARD
    ) -> bool:
        """
        Starts the deployment pipeline for a specific agent engine.
        Includes resource optimization and validation.
        """
        if agent_id in self._active_engines:
            logger.warning(f"Agent {agent_id} is already provisioned.")
            return False

        logger.info(f"Initializing deployment pipeline for Agent {agent_id} ({config.engine_type.value})")
        self._pipelines[agent_id] = DeploymentStatus.QUEUED
        
        try:
            # Step 0: Resource Optimization
            current_metrics = self.resource_optimizer.get_current_metrics()
            current_load = current_metrics.cpu_percent / 100.0
            
            optimal_limits = self.resource_optimizer.calculate_optimal_allocation(
                engine_id=agent_id,
                tier=resource_tier,
                current_load=current_load
            )
            
            if not self.resource_optimizer.validate_allocation(optimal_limits):
                logger.error(f"Resource allocation validation failed for {agent_id}")
                self._pipelines[agent_id] = DeploymentStatus.TERMINATED
                return False
            
            self._resource_allocations[agent_id] = optimal_limits
            
            # Step 1: Provisioning Resources
            self._pipelines[agent_id] = DeploymentStatus.PROVISIONING
            logger.info(f"[{agent_id}] Provisioning {optimal_limits.max_threads} threads and {optimal_limits.max_memory_mb}MB RAM...")
            await asyncio.sleep(0.5)  # Simulate non-blocking I/O

            # Step 2: Optimization
            self._pipelines[agent_id] = DeploymentStatus.OPTIMIZING
            logger.info(f"[{agent_id}] Optimizing engine parameters for resource efficiency...")
            await asyncio.sleep(0.5)

            # Step 3: Deployment Successful
            self._pipelines[agent_id] = DeploymentStatus.READY
            self._active_engines[agent_id] = {
                "config": asdict(config),
                "status": DeploymentStatus.READY.value,
                "metrics": {
                    "cpu_usage": 0.0,
                    "memory_usage": optimal_limits.max_memory_mb,
                    "tier": resource_tier.value
                },
                "resource_limits": {
                    "max_threads": optimal_limits.max_threads,
                    "max_memory_mb": optimal_limits.max_memory_mb,
                    "max_cpu_percent": optimal_limits.max_cpu_percent
                }
            }
            logger.info(f"Agent {agent_id} is now ONLINE and ready for inference.")
            return True

        except Exception as e:
            logger.error(f"Failed to deploy Agent {agent_id}: {str(e)}")
            self._pipelines[agent_id] = DeploymentStatus.TERMINATED
            return False

    def get_orchestration_state(self, agent_id: Optional[str] = None) -> Dict[str, Any]:
        """
        Returns the current state of the orchestrator or a specific agent.
        """
        cluster_state = self.decentralized.get_cluster_state()
        resource_metrics = self.resource_optimizer.get_current_metrics()
        
        if agent_id:
            return {
                "agent_id": agent_id,
                "pipeline_status": self._pipelines.get(agent_id, "unknown").value if agent_id in self._pipelines else "unknown",
                "engine_data": self._active_engines.get(agent_id),
                "resource_allocation": self._resource_allocations.get(agent_id),
                "cluster_info": [n.model_dump() for n in cluster_state]
            }
        
        return {
            "node_id": self.decentralized.node_id,
            "active_count": len(self._active_engines),
            "agents": list(self._active_engines.keys()),
            "pipelines": {k: v.value for k, v in self._pipelines.items()},
            "cluster_nodes": len(cluster_state),
            "system_resources": {
                "cpu_percent": resource_metrics.cpu_percent,
                "memory_used_mb": resource_metrics.memory_used_mb,
                "memory_available_mb": resource_metrics.memory_available_mb
            }
        }

    def get_resource_metrics(self) -> Dict[str, Any]:
        """
        Get comprehensive resource utilization metrics.
        """
        metrics = self.resource_optimizer.get_current_metrics()
        capacity = self.resource_optimizer.get_system_capacity()
        
        return {
            "current": asdict(metrics),
            "capacity": capacity,
            "allocations": {
                agent_id: {
                    "threads": alloc.max_threads,
                    "memory_mb": alloc.max_memory_mb,
                    "cpu_percent": alloc.max_cpu_percent
                }
                for agent_id, alloc in self._resource_allocations.items()
            }
        }

    async def deploy_engine_with_pipeline(
        self,
        agent_id: str,
        config: EngineConfig,
        resource_tier: ResourceTier = ResourceTier.STANDARD,
        target: DeploymentTarget = DeploymentTarget.LOCAL
    ) -> PipelineResult:
        """
        Deploy an engine using the full deployment pipeline orchestrator.
        This includes validation, building, testing, optimization, and verification.
        """
        pipeline_config = PipelineConfig(
            engine_id=agent_id,
            target=target,
            enable_rollback=True,
            run_tests=True,
            optimize_resources=True
        )
        
        result = await self.deployment_pipeline.execute_pipeline(pipeline_config)
        
        # If pipeline succeeded, provision the engine
        if result.status.value in ["completed", "rolled_back"]:
            await self.provision_engine(agent_id, config, resource_tier)
        
        return result


import asyncio
import json
import signal
import sys

SHUTDOWN_TIMEOUT = 30


async def main() -> None:
    """Start the decentralized agent engine orchestrator."""
    orchestrator = AgentEngineOrchestrator()
    await orchestrator.start()

    logger.info(
        "Decentralized Engine Orchestrator started on node %s",
        orchestrator.decentralized.node_id,
    )

    shutdown_event = asyncio.Event()

    def handle_shutdown_signal() -> None:
        """Trigger graceful shutdown when a termination signal is received."""
        logger.info("Received shutdown signal, initiating graceful shutdown")
        shutdown_event.set()

    loop = asyncio.get_running_loop()

    for sig in (signal.SIGINT, signal.SIGTERM):
        loop.add_signal_handler(sig, handle_shutdown_signal)

    try:
        await shutdown_event.wait()
    finally:
        logger.info(
            "Waiting for active evaluations to complete (timeout: %ss)",
            SHUTDOWN_TIMEOUT,
        )

        try:
            await asyncio.wait_for(
                orchestrator.shutdown(),
                timeout=SHUTDOWN_TIMEOUT,
            )
            logger.info("Orchestrator shut down gracefully")

        except asyncio.TimeoutError:
            logger.error(
                "Timed out waiting for active evaluations to complete, "
                "forcing shutdown"
            )
            await orchestrator.shutdown()

        except Exception:
            logger.exception("Error during orchestrator shutdown")


async def run_demonstration() -> None:
    """Run a demonstration of concurrent AI engine provisioning."""
    orchestrator = AgentEngineOrchestrator(node_id="demo-node")

    await orchestrator.start()

    try:
        pro_config = EngineConfig(
            engine_type=EngineType.STOCKFISH,
            threads=4,
            memory_mb=1024,
            custom_params={"Skill Level": 20},
        )

        logger.info("Starting concurrent deployment of AI co-pilots...")

        await asyncio.gather(
            orchestrator.provision_engine(
                "copilot-alpha",
                pro_config,
                ResourceTier.HIGH,
            ),
            orchestrator.provision_engine(
                "copilot-beta",
                EngineConfig(EngineType.MAIA),
                ResourceTier.STANDARD,
            ),
        )

        print("\n--- Final Orchestration State ---")
        print(
            json.dumps(
                orchestrator.get_orchestration_state(),
                indent=2,
            )
        )

        print("\n--- Resource Metrics ---")
        print(
            json.dumps(
                orchestrator.get_resource_metrics(),
                indent=2,
                default=str,
            )
        )

    finally:
        await orchestrator.shutdown()


def run() -> None:
    """Run the orchestrator or its demonstration mode."""
    try:
        demo_mode = len(sys.argv) > 1 and sys.argv[1] == "--demo"

        if demo_mode:
            asyncio.run(run_demonstration())
        else:
            asyncio.run(main())

    except SettingsError as exc:
        print(f"Configuration error: {exc}", file=sys.stderr)
        raise SystemExit(1) from None


if __name__ == "__main__":
    run()
