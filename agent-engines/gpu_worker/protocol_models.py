from __future__ import annotations

from datetime import datetime, timezone
from typing import Any, Literal

from pydantic import BaseModel, ConfigDict, Field

PROTOCOL_VERSION = "1.0"


class AnalysisPayload(BaseModel):
    model_config = ConfigDict(extra="ignore")

    id: str
    fen: str
    depth: int | None = None
    time_limit_ms: int | None = None
    search_moves: list[str] | None = None
    num_pv: int = 1
    priority: int = 0
    actor_id: str | None = None
    session_id: str | None = None
    ip_hash: str | None = None
    device_hash: str | None = None
    created_at: datetime = Field(default_factory=lambda: datetime.now(timezone.utc))
    opponent_elo: int | None = None
    game_mode: str | None = None


class NLRequestPayload(BaseModel):
    user_input: str
    fen: str | None = None
    move_history: list[str] = Field(default_factory=list)
    intent: str = "unknown"
    complexity: str = "intermediate"
    context: dict[str, Any] = Field(default_factory=dict)
    request_id: str | None = None


class ThinkingPayload(BaseModel):
    request_id: str | None = None
    status: str
    message: str


class AnalysisResultPayload(BaseModel):
    request_id: str
    best_move: str
    evaluation: float | None = None
    depth: int | None = None
    principal_variation: list[str] = Field(default_factory=list)
    nodes_searched: int | None = None
    time_ms: int | None = None
    gpu_utilization: float | None = None
    is_book_move: bool = False
    is_tablebase_move: bool = False
    wdl_result: Any | None = None


class MoveAnalysisPayload(BaseModel):
    move: str
    evaluation: float
    depth: int
    is_best: bool = False
    explanation: str = ""
    alternatives: list[str] = Field(default_factory=list)


class NLCompletePayload(BaseModel):
    request_id: str | None = None
    intent: str
    response: str
    best_move: str | None = None
    evaluation: float | None = None
    move_analyses: list[MoveAnalysisPayload] = Field(default_factory=list)
    principal_variation: list[str] = Field(default_factory=list)
    confidence: float = 1.0
    metadata: dict[str, Any] = Field(default_factory=dict)


class NLErrorPayload(BaseModel):
    request_id: str | None = None
    error: str


class Versioned(BaseModel):
    # Server messages always carry every field, so their serialization
    # schemas list defaulted fields (version, type) as required.
    model_config = ConfigDict(json_schema_serialization_defaults_required=True)

    version: Literal["1.0"] = PROTOCOL_VERSION


class AnalysisMessage(Versioned):
    type: Literal["analysis"] = "analysis"
    payload: AnalysisPayload


class NLRequestMessage(Versioned):
    type: Literal["nl_request"] = "nl_request"
    payload: NLRequestPayload


class NLThinkingMessage(Versioned):
    type: Literal["nl_thinking"] = "nl_thinking"
    payload: ThinkingPayload


class AnalysisCompleteMessage(Versioned):
    type: Literal["analysis_complete"] = "analysis_complete"
    payload: AnalysisResultPayload


class NLCompleteMessage(Versioned):
    type: Literal["nl_complete"] = "nl_complete"
    payload: NLCompletePayload


class ErrorMessage(Versioned):
    error: str
    # Set when the error belongs to a specific analysis request, so clients
    # with several requests in flight on one connection can match it up.
    request_id: str | None = None


class NLErrorMessage(Versioned):
    type: Literal["nl_error"] = "nl_error"
    payload: NLErrorPayload
