from __future__ import annotations

import asyncio
import logging
import time
from dataclasses import replace

from app.core.config import AppSettings
from app.core.logging import log_event
from app.domain.errors import ProviderTimeoutError, ValidationDomainError
from app.domain.interfaces import AiMusicProvider
from app.domain.models import (
    AiRecommendation,
    MoodRequest,
    TrackAnalysisRequest,
    TrackVibeResult,
)


class AiMusicService:
    """
    Application service cleanly separating:
    1) input preprocessing & domain validation
    2) injected AiMusicProvider invocation with timeout protection
    3) post-processing (confidence threshold, latency measurement, request_id)
    """

    def __init__(
        self,
        *,
        provider: AiMusicProvider,
        settings: AppSettings,
        logger: logging.Logger,
    ) -> None:
        self._provider = provider
        self._settings = settings
        self._logger = logger

    def _preprocess_mood_request(self, req: MoodRequest) -> MoodRequest:
        clean_prompt = " ".join(req.prompt.strip().split())
        if len(clean_prompt) < 2:
            raise ValidationDomainError("Введіть щонайменше 2 символи для опису настрою.")
        if len(clean_prompt) > 400:
            clean_prompt = clean_prompt[:400]
        genres = tuple(g.strip() for g in req.user_top_genres if g.strip())[:12]
        artists = tuple(a.strip() for a in req.recent_artists if a.strip())[:12]
        return MoodRequest(
            prompt=clean_prompt,
            personalize=req.personalize,
            user_top_genres=genres,
            recent_artists=artists,
            request_id=req.request_id,
        )

    def _preprocess_track_request(self, req: TrackAnalysisRequest) -> TrackAnalysisRequest:
        clean_title = " ".join(req.title.strip().split())
        if not clean_title:
            raise ValidationDomainError("Назва треку є обов'язковою для аналізу.")
        clean_artist = " ".join(req.artist.strip().split())[:140]
        clean_lyrics = " ".join(req.lyrics_excerpt.strip().split())[:2400]
        genres = tuple(g.strip() for g in req.user_top_genres if g.strip())[:12]
        artists = tuple(a.strip() for a in req.recent_artists if a.strip())[:12]
        return TrackAnalysisRequest(
            title=clean_title[:180],
            artist=clean_artist,
            lyrics_excerpt=clean_lyrics,
            personalize=req.personalize,
            user_top_genres=genres,
            recent_artists=artists,
            request_id=req.request_id,
        )

    @staticmethod
    def _clean_playlist_queries(queries: list[str]) -> list[str]:
        out: list[str] = []
        seen: set[str] = set()
        for raw in queries:
            q = " ".join(str(raw).strip().split())[:100]
            if q and q.lower() not in seen:
                seen.add(q.lower())
                out.append(q)
                if len(out) >= 3:
                    break
        return out

    async def recommend_mood(self, req: MoodRequest) -> AiRecommendation:
        started = time.perf_counter()
        prepared = self._preprocess_mood_request(req)
        try:
            raw_res = await asyncio.wait_for(
                self._provider.recommend(prepared),
                timeout=self._settings.timeout_secs,
            )
        except asyncio.TimeoutError as exc:
            raise ProviderTimeoutError(
                "Час очікування відповіді AI-сервісу вичерпано. Спробуйте повторити запит."
            ) from exc

        latency_ms = max(1, int(round((time.perf_counter() - started) * 1000)))
        result = replace(
            raw_res,
            playlist_queries=self._clean_playlist_queries(raw_res.playlist_queries) if raw_res.usable else [],
            request_id=prepared.request_id,
            latency_ms=latency_ms,
        )

        log_event(
            self._logger,
            logging.INFO,
            "ai_recommend_completed",
            request_id=result.request_id,
            provider=result.provider_used,
            usable=result.usable,
            mood=result.mood.value,
            confidence=result.confidence,
            personalization_applied=result.personalization_applied,
            fallback_used=result.fallback_used,
            latency_ms=latency_ms,
        )
        return result

    async def analyze_track(self, req: TrackAnalysisRequest) -> TrackVibeResult:
        started = time.perf_counter()
        prepared = self._preprocess_track_request(req)
        try:
            raw_res = await asyncio.wait_for(
                self._provider.analyze_track(prepared),
                timeout=self._settings.timeout_secs,
            )
        except asyncio.TimeoutError as exc:
            raise ProviderTimeoutError(
                "Час очікування аналізу треку вичерпано. Спробуйте повторити запит."
            ) from exc

        latency_ms = max(1, int(round((time.perf_counter() - started) * 1000)))
        result = replace(
            raw_res,
            playlist_queries=self._clean_playlist_queries(raw_res.playlist_queries) if raw_res.usable else [],
            request_id=prepared.request_id,
            latency_ms=latency_ms,
        )

        log_event(
            self._logger,
            logging.INFO,
            "ai_analyze_track_completed",
            request_id=result.request_id,
            provider=result.provider_used,
            usable=result.usable,
            mood=result.mood.value,
            confidence=result.confidence,
            fallback_used=result.fallback_used,
            latency_ms=latency_ms,
        )
        return result
