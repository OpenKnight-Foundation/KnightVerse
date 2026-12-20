from __future__ import annotations

from typing import Any, Mapping

from gpu_worker.protocol_models import (
    PROTOCOL_VERSION,
    AnalysisCompleteMessage,
    ErrorMessage,
    NLErrorMessage,
    NLCompleteMessage,
    NLThinkingMessage,
)


def version_of(message: Mapping[str, Any]) -> str | None:
    """Return the protocol version declared by an inbound message."""

    value = message.get("version", PROTOCOL_VERSION)
    return value if isinstance(value, str) else None


def thinking_message(request_id: str | None, status: str, message: str) -> dict[str, Any]:
    """Build the `nl_thinking` server message used by main.py."""

    return NLThinkingMessage(
        payload={
            "request_id": request_id,
            "status": status,
            "message": message,
        }
    ).model_dump(mode="json")


def analysis_complete_message(result: Mapping[str, Any]) -> dict[str, Any]:
    """Build the `analysis_complete` server message used by main.py."""

    return AnalysisCompleteMessage(payload=result).model_dump(mode="json")


def nl_complete_message(response: Mapping[str, Any]) -> dict[str, Any]:
    """Build the `nl_complete` server message used by main.py."""

    return NLCompleteMessage(payload=response).model_dump(mode="json")


def error_message(
    message: str,
    *,
    code: str = "internal_error",
    request_id: str | None = None,
) -> dict[str, Any]:
    """Build a typed error envelope: type=error, payload={request_id, code, message}."""

    return {
        **ErrorMessage(
            payload={"request_id": request_id, "code": code, "message": message}
        ).model_dump(mode="json"),
        "error": message,
    }


def nl_error_message(
    request_id: str | None,
    error: str,
    *,
    code: str = "internal_error",
) -> dict[str, Any]:
    """NL path uses the same typed error envelope (AI-74)."""

    return error_message(error, code=code, request_id=request_id)
