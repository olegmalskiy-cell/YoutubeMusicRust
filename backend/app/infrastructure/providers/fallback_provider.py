from __future__ import annotations

import asyncio
import logging
from dataclasses import replace

from app.core.logging import log_event
from app.domain.errors import ProviderTimeoutError, ProviderUnavailableError
from app.domain.interfaces import AiMusicProvider
from app.domain.models import (
    AiRecommendation,
    MoodRequest,
    TrackAnalysisRequest,
    TrackVibeResult,
)


class FallbackAiMusicProvider:
    """
    Lab 5 control extension: wraps a primary provider with an async timeout guard
    and controlled fallback to a secondary provider while propagating `request_id`
    and setting `fallback_used=True`.
    """

    def __init__(
        self,
        *,
        primary: AiMusicProvider,
        fallback: AiMusicProvider,
        timeout_secs: float,
        logger: logging.Logger,
    ) -> None:
        self._primary = primary
        self._fallback = fallback
        self._timeout_secs = max(0.05, timeout_secs)
        self._logger = logger

    @property
    def name(self) -> str:
        return f"fallback({self._primary.name}->{self._fallback.name})"

    async def recommend(self, req: MoodRequest) -> AiRecommendation:
        try:
            return await asyncio.wait_for(self._primary.recommend(req), timeout=self._timeout_secs)
        except (asyncio.TimeoutError, ProviderTimeoutError, ProviderUnavailableError) as exc:
            log_event(
                self._logger,
                logging.WARNING,
                "primary_provider_failed_activating_fallback",
                request_id=req.request_id,
                primary=self._primary.name,
                fallback=self._fallback.name,
                reason=type(exc).__name__,
            )
            fb_result = await self._fallback.recommend(req)
            return replace(
                fb_result,
                fallback_used=True,
                provider_used=f"{self._fallback.name} (fallback)",
                request_id=req.request_id,
            )

    async def analyze_track(self, req: TrackAnalysisRequest) -> TrackVibeResult:
        try:
            return await asyncio.wait_for(self._primary.analyze_track(req), timeout=self._timeout_secs)
        except (asyncio.TimeoutError, ProviderTimeoutError, ProviderUnavailableError) as exc:
            log_event(
                self._logger,
                logging.WARNING,
                "primary_track_analyzer_failed_activating_fallback",
                request_id=req.request_id,
                primary=self._primary.name,
                fallback=self._fallback.name,
                reason=type(exc).__name__,
            )
            fb_result = await self._fallback.analyze_track(req)
            return replace(
                fb_result,
                fallback_used=True,
                provider_used=f"{self._fallback.name} (fallback)",
                request_id=req.request_id,
            )
