from __future__ import annotations

from enum import Enum

from gpu_worker.maia_config import MaiaConfig
from gpu_worker.settings import Settings, load_settings
from pydantic import BaseModel, Field, field_validator, model_validator

# Default engine paths per backend, used when neither Settings nor an explicit
# engine_path supplies an override.
_DEFAULT_ENGINE_PATHS: dict[str, str] = {
    "lc0": "/usr/local/bin/lc0",
    "stockfish": "/usr/local/bin/stockfish",
}


def resolve_engine_path(backend: str, settings: Settings) -> str:
    """Return the engine path for *backend* using validated settings only."""

    backend = backend.strip().lower()
    if settings.engine_path:
        return settings.engine_path
    if backend == "lc0":
        return settings.lc0_path
    if backend == "stockfish":
        return settings.stockfish_path
    if backend == "berserk":
        return settings.berserk_path
    return _DEFAULT_ENGINE_PATHS.get(backend, "/usr/local/bin/lc0")


def _default_engine_path() -> str:
    return resolve_engine_path(EngineBackend.LC0.value, load_settings())


class EngineBackend(str, Enum):
    """Supported UCI engine backends."""

    LC0 = "lc0"
    STOCKFISH = "stockfish"


class GPUConfig(BaseModel):
    """GPU execution settings for neural-engine inference."""

    device_id: int = Field(default=0, ge=0)
    max_batch_size: int = Field(default=32, ge=1)
    memory_limit_mb: int = Field(default=2048, ge=128)
    backend: str = Field(default="cudnn", min_length=1)

    @field_validator("backend")
    @classmethod
    def normalize_backend(cls, value: str) -> str:
        """Normalize backend values for engine configuration."""

        return value.strip().lower()


class WorkerConfig(BaseModel):
    """Configuration for a single GPU analysis worker."""

    engine_backend: EngineBackend = EngineBackend.LC0
    engine_path: str = Field(default_factory=_default_engine_path)
    gpu: GPUConfig = Field(default_factory=GPUConfig)
    max_concurrent_analyses: int = Field(default=8, ge=1)
    default_depth: int = Field(default=20, ge=1)
    default_time_limit_ms: int = Field(default=5000, ge=1)
    threads: int = Field(default=2, ge=1)
    hash_size_mb: int = Field(default=512, ge=1)
    network_weights_path: str | None = None
    maia_models: list[MaiaConfig] = Field(default_factory=list)
    personality_path: str | None = None

    @field_validator("engine_path")
    @classmethod
    def validate_engine_path(cls, value: str) -> str:
        """Ensure engine paths are non-empty after trimming."""

        normalized = value.strip()
        if not normalized:
            raise ValueError("engine_path must not be empty")
        return normalized

    @field_validator("network_weights_path")
    @classmethod
    def normalize_optional_path(cls, value: str | None) -> str | None:
        """Normalize optional filesystem paths."""

        if value is None:
            return None
        normalized = value.strip()
        return normalized or None

    @model_validator(mode="after")
    def resolve_engine_path_for_backend(self) -> "WorkerConfig":
        settings = load_settings()
        lc0_default = resolve_engine_path(EngineBackend.LC0.value, settings)
        if self.engine_path == lc0_default and self.engine_backend is not EngineBackend.LC0:
            object.__setattr__(
                self,
                "engine_path",
                resolve_engine_path(self.engine_backend.value, settings),
            )
        return self
