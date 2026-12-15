from __future__ import annotations

import logging
from functools import lru_cache

from fastapi import Depends, Header

from app.core.config import AppSettings, get_settings
from app.core.logging import configure_logging
from app.domain.interfaces import AiMusicProvider
from app.infrastructure.providers.fallback_provider import FallbackAiMusicProvider
from app.infrastructure.providers.mock_provider import MockAiMusicProvider
from app.infrastructure.providers.real_provider import RealAiMusicProvider
from app.services.ai_music_service import AiMusicService


@lru_cache(maxsize=1)
def get_logger() -> logging.Logger:
    return configure_logging()


@lru_cache(maxsize=1)
def _cached_real_provider() -> RealAiMusicProvider:
    return RealAiMusicProvider(get_settings())


def _is_truthy(raw: str | None) -> bool:
    return bool(raw and raw.strip().lower() in {"1", "true", "yes", "on"})


def get_ai_provider(
    settings: AppSettings = Depends(get_settings),
    logger: logging.Logger = Depends(get_logger),
    x_simulate_failure: str | None = Header(default=None, alias="X-Simulate-Failure"),
    x_simulate_timeout: str | None = Header(default=None, alias="X-Simulate-Timeout"),
    x_provider_mode: str | None = Header(default=None, alias="X-Provider-Mode"),
    x_use_fallback: str | None = Header(default=None, alias="X-Use-Fallback"),
) -> AiMusicProvider:
    """
    FastAPI DI Composition Root (Lab 5 Variant B):
    Resolves concrete provider strictly here — routes only ever depend on `AiMusicService`.
    Supports controlled failure/timeout/fallback injection via headers for Lab 5 & Lab 7 verification.
    """
    sim_fail = _is_truthy(x_simulate_failure)
    sim_timeout = _is_truthy(x_simulate_timeout)
    want_fallback = _is_truthy(x_use_fallback)

    if sim_fail or sim_timeout:
        failing_primary = MockAiMusicProvider(
            simulate_error=sim_fail,
            simulate_timeout=sim_timeout,
        )
        if want_fallback:
            return FallbackAiMusicProvider(
                primary=failing_primary,
                fallback=_cached_real_provider(),
                timeout_secs=settings.timeout_secs,
                logger=logger,
            )
        return failing_primary

    mode = (x_provider_mode or settings.provider_mode).strip().lower()
    if mode == "mock":
        return MockAiMusicProvider()

    primary: AiMusicProvider = _cached_real_provider()
    if settings.enable_fallback:
        return FallbackAiMusicProvider(
            primary=primary,
            fallback=MockAiMusicProvider(),
            timeout_secs=settings.timeout_secs,
            logger=logger,
        )
    return primary


def get_ai_music_service(
    provider: AiMusicProvider = Depends(get_ai_provider),
    settings: AppSettings = Depends(get_settings),
    logger: logging.Logger = Depends(get_logger),
) -> AiMusicService:
    return AiMusicService(provider=provider, settings=settings, logger=logger)
