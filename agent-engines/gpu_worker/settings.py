"""Central startup configuration for the agent engine service.

All environment reads for agent-engines go through :class:`Settings`. The
service calls :func:`load_settings` once at startup so invalid values fail fast
with an error that names the offending environment variable.
"""

from __future__ import annotations

from typing import Literal

from pydantic import BaseModel, Field, SecretStr, ValidationError
from pydantic_settings import BaseSettings, SettingsConfigDict


class SettingsError(RuntimeError):
    """Raised when environment configuration cannot be validated."""


class Settings(BaseSettings):
    """Validated environment configuration for the agent engine service."""

    model_config = SettingsConfigDict(
        case_sensitive=True,
        env_file=None,
        extra="ignore",
        populate_by_name=True,
    )

    engine_backend: Literal["lc0", "stockfish"] = Field(
        default="lc0",
        alias="ENGINE_BACKEND",
        description="Default UCI engine backend (lc0 or stockfish)",
    )
    agent_ws_host: str = Field(
        default="0.0.0.0",
        alias="AGENT_WS_HOST",
        description="WebSocket bind address",
    )
    agent_ws_port: int = Field(
        default=8765,
        alias="AGENT_WS_PORT",
        ge=1,
        le=65535,
        description="WebSocket listen port",
    )
    engine_path: str = Field(
        default="",
        alias="ENGINE_PATH",
        description="Generic engine binary override for any backend",
    )
    lc0_path: str = Field(
        default="/usr/local/bin/lc0",
        alias="LC0_PATH",
        description="Leela Chess Zero binary path",
    )
    stockfish_path: str = Field(
        default="/usr/local/bin/stockfish",
        alias="STOCKFISH_PATH",
        description="Stockfish binary path",
    )
    berserk_path: str = Field(
        default="/usr/local/bin/stockfish",
        alias="BERSERK_PATH",
        description="Berserk ensemble engine binary path",
    )
    lc0_weights: str = Field(
        default="",
        alias="LC0_WEIGHTS",
        description="Leela Chess Zero network weights path",
    )
    stockfish_threads: int = Field(
        default=2,
        alias="STOCKFISH_THREADS",
        ge=1,
        description="Stockfish ensemble thread count",
    )
    stockfish_hash_mb: int = Field(
        default=256,
        alias="STOCKFISH_HASH_MB",
        ge=1,
        description="Stockfish ensemble hash size in MiB",
    )
    berserk_threads: int = Field(
        default=2,
        alias="BERSERK_THREADS",
        ge=1,
        description="Berserk ensemble thread count",
    )
    berserk_hash_mb: int = Field(
        default=256,
        alias="BERSERK_HASH_MB",
        ge=1,
        description="Berserk ensemble hash size in MiB",
    )
    max_concurrent_analyses: int = Field(
        default=8,
        alias="MAX_CONCURRENT_ANALYSES",
        ge=1,
        description="Maximum concurrent analyses per worker",
    )
    environment: Literal["production", "development"] = Field(
        default="production",
        alias="ENVIRONMENT",
        description=(
            "Deployment mode (production or development); production requires "
            "AGENT_ENGINE_TOKEN"
        ),
    )
    agent_engine_token: SecretStr = Field(
        default=SecretStr(""),
        alias="AGENT_ENGINE_TOKEN",
        description=(
            "Shared secret clients send as 'Authorization: Bearer <token>' on the "
            "WebSocket handshake (at least 16 characters)"
        ),
    )
    agent_ws_max_concurrent_requests: int = Field(
        default=4,
        alias="AGENT_WS_MAX_CONCURRENT_REQUESTS",
        ge=1,
        description="Maximum analysis/NL requests processed at once per connection",
    )
    redis_url: str = Field(
        default="redis://localhost:6379/0",
        alias="REDIS_URL",
        description="Redis connection URL",
    )
    redis_pool_size: int = Field(
        default=10,
        alias="REDIS_POOL_SIZE",
        ge=1,
        description="Redis connection pool size",
    )
    anomaly_webhook_url: str = Field(
        default="",
        alias="KNIGHTVERSE_ANOMALY_WEBHOOK_URL",
        description="Optional webhook URL for anomaly alerts",
    )
    anomaly_webhook_timeout_s: int = Field(
        default=10,
        alias="KNIGHTVERSE_ANOMALY_WEBHOOK_TIMEOUT_S",
        ge=1,
        description="Timeout in seconds for anomaly webhook delivery",
    )


def load_settings() -> Settings:
    """Load and validate settings, naming invalid environment variables."""

    try:
        return Settings()
    except ValidationError as exc:
        invalid = sorted(
            {
                str(error.get("loc", (None,))[0])
                for error in exc.errors()
                if error.get("loc")
            }
        )
        names = ", ".join(invalid) if invalid else "unknown environment variables"
        raise SettingsError(
            f"Invalid environment variable(s): {names}. "
            "Check agent-engines/.env.example for valid names and types."
        ) from exc


MIN_AGENT_ENGINE_TOKEN_LENGTH = 16


def validate_auth_settings(settings: Settings) -> None:
    """Fail fast when production would start without a usable credential.

    Authentication is mandatory in production. In development it is enforced
    whenever a token is configured and disabled only when none is set.
    """

    token = settings.agent_engine_token.get_secret_value()
    if settings.environment == "production" and not token:
        raise SettingsError(
            "AGENT_ENGINE_TOKEN must be set when ENVIRONMENT=production. "
            "Set ENVIRONMENT=development to run without authentication locally."
        )
    if token and len(token) < MIN_AGENT_ENGINE_TOKEN_LENGTH:
        raise SettingsError(
            f"AGENT_ENGINE_TOKEN must be at least {MIN_AGENT_ENGINE_TOKEN_LENGTH} characters."
        )


def env_example() -> str:
    """Render an ``.env.example`` directly from the settings model."""

    lines = ["# Generated from gpu_worker.settings.Settings"]
    for name, field in Settings.model_fields.items():
        alias = field.alias or name
        default = field.default
        if default is None:
            rendered = ""
        elif isinstance(default, bool):
            rendered = str(default).lower()
        elif isinstance(default, SecretStr):
            rendered = default.get_secret_value()
        else:
            rendered = str(default)
        description = field.description or name
        lines.extend((f"# {description}", f"{alias}={rendered}"))
    return "\n".join(lines) + "\n"


__all__ = [
    "MIN_AGENT_ENGINE_TOKEN_LENGTH",
    "Settings",
    "SettingsError",
    "env_example",
    "load_settings",
    "validate_auth_settings",
]
