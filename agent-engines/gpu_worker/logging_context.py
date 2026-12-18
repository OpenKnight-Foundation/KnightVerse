from __future__ import annotations

import json
import logging
from contextvars import ContextVar

connection_id_ctx: ContextVar[str | None] = ContextVar("connection_id", default=None)
request_id_ctx: ContextVar[str | None] = ContextVar("request_id", default=None)


class JSONFormatter(logging.Formatter):
    """Format log records as JSON lines."""

    def format(self, record: logging.LogRecord) -> str:
        base = {
            "timestamp": self.formatTime(record, datefmt="%Y-%m-%dT%H:%M:%S%z"),
            "level": record.levelname,
            "logger": record.name,
            "message": record.getMessage(),
        }
        # Attach context variables if present
        cid = connection_id_ctx.get()
        rid = request_id_ctx.get()
        if cid is not None:
            base["connection_id"] = cid
        if rid is not None:
            base["request_id"] = rid
        # Exclude sensitive FENs at info level
        return json.dumps(base, ensure_ascii=False)


class TextFormatter(logging.Formatter):
    """Plain-text formatter for local development."""

    def format(self, record: logging.LogRecord) -> str:
        return super().format(record)


def configure_logging(log_format: str = "text") -> None:
    """Set up the root logger with the requested format and context filter."""

    root = logging.getLogger()
    # Remove existing handlers to avoid duplication
    for h in root.handlers[:]:
        root.removeHandler(h)

    if log_format == "json":
        formatter = JSONFormatter()
    else:
        formatter = TextFormatter("%(asctime)s - %(name)s - %(levelname)s - %(message)s")

    handler = logging.StreamHandler()
    handler.setFormatter(formatter)
    handler.addFilter(ContextFilter())
    root.addHandler(handler)
    root.setLevel(logging.INFO)


class ContextFilter(logging.Filter):
    """Attach connection_id and request_id from the current context to every log record."""

    def filter(self, record: logging.LogRecord) -> bool:
        cid = connection_id_ctx.get()
        rid = request_id_ctx.get()
        record.connection_id = cid if cid is not None else ""
        record.request_id = rid if rid is not None else ""
        return True


def set_connection_id(connection_id: str) -> None:
    """Set the connection‑id context variable for the current async task."""

    connection_id_ctx.set(connection_id)


def set_request_id(request_id: str) -> None:
    """Set the request‑id context variable for the current async task."""

    request_id_ctx.set(request_id)


def clear_context_vars() -> None:
    """Reset the context variables to their defaults."""
    connection_id_ctx.set(None)
    request_id_ctx.set(None)
