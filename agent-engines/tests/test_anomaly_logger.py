from __future__ import annotations

import pytest

from gpu_worker.anomaly_logger import webhook_settings


def test_webhook_settings_returns_tuple(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("KNIGHTVERSE_ANOMALY_WEBHOOK_URL", "https://example.com/webhook")
    monkeypatch.setenv("KNIGHTVERSE_ANOMALY_WEBHOOK_TIMEOUT_S", "30")
    url, timeout = webhook_settings()
    assert url == "https://example.com/webhook"
    assert timeout == 30
