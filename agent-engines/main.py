from __future__ import annotations

import asyncio
import json
import logging
import os
import signal
import sys
import uuid
from datetime import datetime, timezone
from enum import Enum
from dataclasses import dataclass, field, asdict
from typing import Dict, Any, List, Optional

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
from gpu_worker.settings import Settings, SettingsError, load_settings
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
from gpu_worker.rate_limiter import RateLimiter

from gpu_worker.logging_context import configure_logging, set_connection_id, set_request_id, clear_context_vars

# Configure logging according to the LOG_FORMAT environment variable.
configure_logging(os.environ.get("LOG_FORMAT", "text"))

logger = logging.getLogger("KnightVerse.AgentEngine")

# Cap concurrent natural-language tasks per WebSocket connection (AI-76).
MAX_NL_TASKS_PER_CONNECTION = int(os.environ.get("MAX_NL_TASKS_PER_CONNECTION", "3"))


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

    async def websocket_handler(self, websocket):
        """Handle incoming WebSocket connections with real-time push updates.

        Uses the single-argument handler signature required by websockets>=13;
        the request path is available via ``websocket.request.path``.
        Supports both analysis requests and natural language requests,
        pushing thinking state updates and final results without client polling.

        NL tasks are tracked per connection, capped, and cancelled on disconnect
        (AI-76). All errors use the typed envelope (AI-74).
        """
        connection_id = str(uuid.uuid4())
        self._active_connections[connection_id] = websocket
        nl_tasks: set[asyncio.Task] = set()
        request = getattr(websocket, "request", None)
        path = request.path if request is not None else "/"
        logger.info(f"New WebSocket connection: {connection_id} (path={path})")
        set_connection_id(connection_id)

        def _task_done(task: asyncio.Task) -> None:
            nl_tasks.discard(task)
            if task.cancelled():
                return
            exc = task.exception()
            if exc is not None:
                logger.error(
                    "NL task failed for connection %s: %s",
                    connection_id,
                    exc,
                    exc_info=exc,
                )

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

                        task = asyncio.create_task(
                            self._process_nl_request(websocket, nl_request)
                        )
                        nl_tasks.add(task)
                        task.add_done_callback(_task_done)

                    elif request_type == "analysis":
                        payload = request_data["payload"]
                        analysis_req = EloAnalysisRequest(**payload)
                        result = await self.decentralized.submit_task(analysis_req)
                        await websocket.send(json.dumps(
                            analysis_complete_message(result.model_dump())
                        ))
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

        except ConnectionClosed:
            logger.info(f"WebSocket connection closed: {connection_id}")
        finally:
            # Cancel only this connection's NL tasks (AI-76).
            pending = list(nl_tasks)
            for task in pending:
                task.cancel()
            if pending:
                await asyncio.gather(*pending, return_exceptions=True)
            nl_tasks.clear()
            if connection_id in self._active_connections:
                del self._active_connections[connection_id]
            clear_context_vars()

    async def _process_nl_request(self, websocket, request: NLAnalysisRequest):
        """Process a natural language request and push all updates through WebSocket."""
        request_id = request.request_id
        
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
            
        except Exception as e:
            logger.error(f"Error processing NL request {request_id}: {e}", exc_info=True)
            try:
                await websocket.send(json.dumps(nl_error_message(request_id, str(e), code="internal_error")))
            except Exception:
                logger.warning("Could not send NL error on closed socket for %s", request_id)

    async def start(self):
        """Start the orchestrator services."""
        host = self.settings.agent_ws_host
        port = self.settings.agent_ws_port
        self._ws_server = await websockets.serve(self.websocket_handler, host, port)
        logger.info(f"WebSocket server started on ws://{host}:{port}")

        try:
            await self.decentralized.start()
        except Exception as exc:
            logger.error("Orchestrator startup failed; WebSocket server remains available: %s", exc, exc_info=True)

    async def shutdown(self):
        """Shutdown the orchestrator services."""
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

async def main() -> None:
    """Start the decentralized agent engine orchestrator."""
    orchestrator = AgentEngineOrchestrator()
    await orchestrator.start()
    
    logger.info(f"Decentralized Engine Orchestrator started on node {orchestrator.decentralized.node_id}")
    
    # Set up shutdown event to trigger graceful shutdown
    shutdown_event = asyncio.Event()
    
    # Define signal handler to trigger graceful shutdown
    def handle_shutdown_signal():
        logger.info("Received shutdown signal, initiating graceful shutdown")
        shutdown_event.set()
    
    # Register signal handlers for SIGINT and SIGTERM
    loop = asyncio.get_running_loop()
    for signal_name in ('SIGINT', 'SIGTERM'):
        loop.add_signal_handler(
            getattr(signal, signal_name),
            handle_shutdown_signal
        )
    
    try:
        # Wait for shutdown signal
        await shutdown_event.wait()
    finally:
        # Wait for active evaluations to complete with a 30 second timeout
        logger.info("Waiting for active evaluations to complete (timeout: 30s)")
        try:
            await asyncio.wait_for(orchestrator.shutdown(), timeout=30)
            logger.info("Orchestrator shut down gracefully")
        except asyncio.TimeoutError:
            logger.error("Timed out waiting for active evaluations to complete, forcing shutdown")
            # Force shutdown even if tasks are still running
            await orchestrator.shutdown()
        except Exception as e:
            logger.error(f"Error during shutdown: {str(e)}")

async def run_demonstration():
    orchestrator = AgentEngineOrchestrator(node_id="demo-node")
    await orchestrator.start()
    
    # Define a high-performance configuration
    pro_config = EngineConfig(
        engine_type=EngineType.STOCKFISH,
        threads=4,
        memory_mb=1024,
        custom_params={"Skill Level": 20}
    )

    # Deploy multiple engines concurrently with different resource tiers
    logger.info("Starting concurrent deployment of AI co-pilots...")
    await asyncio.gather(
        orchestrator.provision_engine("copilot-alpha", pro_config, ResourceTier.HIGH),
        orchestrator.provision_engine("copilot-beta", EngineConfig(EngineType.MAIA), ResourceTier.STANDARD)
    )

    print("\n--- Final Orchestration State ---")
    print(json.dumps(orchestrator.get_orchestration_state(), indent=2))
    
    print("\n--- Resource Metrics ---")
    print(json.dumps(orchestrator.get_resource_metrics(), indent=2, default=str))
    
    await orchestrator.shutdown()

def run() -> None:
    try:
        if len(sys.argv) > 1 and sys.argv[1] == "--demo":
            asyncio.run(run_demonstration())
        else:
            asyncio.run(main())
    except SettingsError as exc:
        print(f"Configuration error: {exc}", file=sys.stderr)
        raise SystemExit(1) from None


if __name__ == "__main__":
    run()
