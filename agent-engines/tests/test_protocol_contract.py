from __future__ import annotations

import json
from pathlib import Path

import jsonschema

from gpu_worker.protocol_messages import (
    analysis_complete_message,
    error_message,
    nl_complete_message,
    nl_error_message,
    thinking_message,
)

SCHEMA_DIR = Path(__file__).resolve().parents[1] / "protocol"
PROTOCOL_VERSION = "1.0"


def load_schema(name: str) -> dict:
    return json.loads((SCHEMA_DIR / f"{name}.schema.json").read_text(encoding="utf-8"))


def validate(name: str, message: dict) -> None:
    jsonschema.validate(message, load_schema(name))


def test_inbound_analysis_example_matches_schema() -> None:
    validate(
        "analysis",
        {
            "version": PROTOCOL_VERSION,
            "type": "analysis",
            "payload": {
                "id": "req-1",
                "fen": "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1",
                "depth": 12,
                "num_pv": 2,
            },
        },
    )


def test_inbound_nl_request_example_matches_schema() -> None:
    validate(
        "nl_request",
        {
            "version": PROTOCOL_VERSION,
            "type": "nl_request",
            "payload": {
                "user_input": "What is the best move?",
                "fen": "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1",
                "request_id": "nl-1",
            },
        },
    )


def test_real_server_messages_match_schemas() -> None:
    validate("nl_thinking", thinking_message("nl-1", "processing", "Analyzing"))
    validate(
        "analysis_complete",
        analysis_complete_message(
            {
                "request_id": "req-1",
                "best_move": "e2e4",
                "evaluation": 0.25,
                "depth": 12,
                "principal_variation": ["e2e4", "e7e5"],
            }
        ),
    )
    validate(
        "nl_complete",
        nl_complete_message(
            {
                "request_id": "nl-1",
                "intent": "suggest_move",
                "response": "e2e4 is a strong opening move.",
                "best_move": "e2e4",
                "confidence": 0.9,
            }
        ),
    )
    validate("error", error_message("Unknown request type: bogus"))
    validate("nl_error", nl_error_message("nl-1", "engine unavailable"))


def test_schemas_require_protocol_version() -> None:
    message = thinking_message("nl-1", "processing", "Analyzing")
    message.pop("version")
    try:
        validate("nl_thinking", message)
    except jsonschema.ValidationError:
        return
    raise AssertionError("schema accepted a versionless message")
