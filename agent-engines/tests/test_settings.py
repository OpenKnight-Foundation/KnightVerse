from __future__ import annotations

import pytest

from gpu_worker.config import WorkerConfig, resolve_engine_path
from gpu_worker.settings import Settings, SettingsError, env_example, load_settings


def test_load_settings_reads_existing_environment_names(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("ENGINE_BACKEND", "stockfish")
    monkeypatch.setenv("AGENT_WS_PORT", "9001")
    monkeypatch.setenv("STOCKFISH_THREADS", "8")
    monkeypatch.setenv("KNIGHTVERSE_ANOMALY_WEBHOOK_TIMEOUT_S", "25")

    settings = load_settings()
    assert settings.engine_backend == "stockfish"
    assert settings.agent_ws_port == 9001
    assert settings.stockfish_threads == 8
    assert settings.anomaly_webhook_timeout_s == 25


def test_invalid_value_fails_fast_and_names_variable(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setenv("AGENT_WS_PORT", "not-a-port")
    with pytest.raises(SettingsError, match="AGENT_WS_PORT"):
        load_settings()


def test_engine_path_resolution_uses_settings_only() -> None:
    settings = Settings(
        ENGINE_BACKEND="stockfish",
        ENGINE_PATH="/opt/engine",
        STOCKFISH_PATH="/opt/stockfish",
    )
    assert resolve_engine_path("lc0", settings) == "/opt/engine"
    assert resolve_engine_path("stockfish", settings) == "/opt/engine"

    no_override = Settings(STOCKFISH_PATH="/opt/stockfish")
    assert resolve_engine_path("stockfish", no_override) == "/opt/stockfish"


def test_worker_config_uses_settings_for_backend_path(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setenv("STOCKFISH_PATH", "/opt/stockfish")
    config = WorkerConfig(engine_backend="stockfish")
    assert config.engine_path == "/opt/stockfish"


def test_env_example_documents_every_alias() -> None:
    example = env_example()
    for name, field in Settings.model_fields.items():
        alias = field.alias or name
        assert f"{alias}=" in example
        assert field.description in example
