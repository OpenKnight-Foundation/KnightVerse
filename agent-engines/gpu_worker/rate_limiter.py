from __future__ import annotations

import os
import asyncio

_RATE_LIMIT = int(os.environ.get("WS_RATE_LIMIT", "0"))

_limiter: RateLimiter | None = None


def _init_limiter() -> None:
    global _limiter
    if _RATE_LIMIT > 0:
        _limiter = RateLimiter()
    else:
        _limiter = None


class RateLimiter:
    """Very small rate‑limiter based on a semaphore.

    When ``WS_RATE_LIMIT`` is ``0`` (the default) the limiter does nothing.
    """

    def __init__(self) -> None:
        self._sem = asyncio.Semaphore(_RATE_LIMIT)

    async def acquire(self) -> None:
        if self._sem is not None:
            await self._sem.acquire()

    def release(self) -> None:
        if self._sem is not None:
            self._sem.release()


_init_limiter()
