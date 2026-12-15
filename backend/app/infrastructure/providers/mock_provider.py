from __future__ import annotations

import asyncio

from app.domain.errors import ProviderTimeoutError, ProviderUnavailableError
from app.domain.models import (
    AiRecommendation,
    MoodClass,
    MoodRequest,
    RecommendedSeed,
    TrackAnalysisRequest,
    TrackVibeResult,
)


class MockAiMusicProvider:
    """Deterministic Mock AI provider supporting normal responses & controlled failure injection."""

    def __init__(
        self,
        *,
        simulate_error: bool = False,
        simulate_timeout: bool = False,
        artificial_delay_secs: float = 0.0,
    ) -> None:
        self._simulate_error = simulate_error
        self._simulate_timeout = simulate_timeout
        self._artificial_delay_secs = artificial_delay_secs

    @property
    def name(self) -> str:
        return "mock:deterministic-v1"

    async def _maybe_fail(self) -> None:
        if self._artificial_delay_secs > 0:
            await asyncio.sleep(self._artificial_delay_secs)
        if self._simulate_timeout:
            raise ProviderTimeoutError("AI-провайдер перевищив час очікування відповіді (simulated timeout).")
        if self._simulate_error:
            raise ProviderUnavailableError("AI-провайдер тимчасово недоступний (simulated failure).")

    async def recommend(self, req: MoodRequest) -> AiRecommendation:
        await self._maybe_fail()
        pers_applied = bool(req.personalize and (req.user_top_genres or req.recent_artists))
        pers_note = (
            f"Mock-персоналізація врахувала: {', '.join((req.user_top_genres + req.recent_artists)[:3])}."
            if pers_applied
            else None
        )
        seeds = [
            RecommendedSeed(
                title="Nightcall",
                artist="Kavinsky",
                search_query="Kavinsky Nightcall",
                reason="Детермінована рекомендація Mock-провайдера",
            ),
            RecommendedSeed(
                title="Blinding Lights",
                artist="The Weeknd",
                search_query="The Weeknd Blinding Lights",
                reason="Збалансований драйв для тестування сценарію",
            ),
        ]
        if pers_applied and req.recent_artists:
            top = req.recent_artists[0]
            seeds.insert(
                0,
                RecommendedSeed(
                    title=f"Персональний мікс: {top}",
                    artist=top,
                    search_query=f"{top} top tracks",
                    reason=f"Додано з історії прослуховування ({top})",
                ),
            )
        playlist_queries = ["night drive synthwave playlist", "midnight city cruise mix"]
        if pers_applied and req.recent_artists:
            playlist_queries.insert(0, f"{req.recent_artists[0]} mix playlist")
            playlist_queries = playlist_queries[:3]
        return AiRecommendation(
            usable=True,
            mood=MoodClass.NIGHT_DRIVE,
            mood_label_uk="Нічна поїздка / Синтвейв (Mock)",
            energy=0.68,
            target_bpm=116,
            confidence=0.81,
            confidence_note="Детермінована оцінка Mock-провайдера (81%) для стабільного тестування та офлайн-демо.",
            explanation=f"Mock-рекомендація для запиту «{req.prompt}» з контрольованою структурою відповіді.",
            model_version="mock-v1",
            provider_used=self.name,
            recommended_seeds=seeds,
            playlist_queries=playlist_queries,
            personalization_applied=pers_applied,
            personalization_delta=pers_note,
            fallback_used=False,
            request_id=req.request_id,
        )

    async def analyze_track(self, req: TrackAnalysisRequest) -> TrackVibeResult:
        await self._maybe_fail()
        pers_applied = bool(req.personalize and (req.user_top_genres or req.recent_artists))
        playlist_queries = ["rock driving playlist", "alternative rock road trip mix"]
        if req.artist.strip():
            playlist_queries.insert(0, f"{req.artist.strip()} mix playlist")
            playlist_queries = playlist_queries[:3]
        return TrackVibeResult(
            usable=True,
            title=req.title,
            artist=req.artist,
            mood=MoodClass.ROCK_DRIVE,
            mood_label_uk="Рок-драйв / Альтернатива (Mock)",
            energy=0.79,
            estimated_bpm=122,
            valence=0.54,
            confidence=0.78,
            confidence_note="Детермінована оцінка Mock-провайдера (78%) для перевірки аналізатора треків.",
            summary=f"Mock-аналіз треку «{req.title}» ({req.artist or 'невідомий виконавець'}): стабільний драйв ~122 BPM.",
            best_listening_context="Дорога, тренування або активна робота",
            tags=["mock", "рок", "драйв"],
            similar_seeds=[
                RecommendedSeed("Numb", "Linkin Park", "Linkin Park Numb", "Схожа динаміка гітарного саунду"),
            ],
            playlist_queries=playlist_queries,
            model_version="mock-v1",
            provider_used=self.name,
            personalization_applied=pers_applied,
            personalization_delta="Персоналізовано Mock-профілем." if pers_applied else None,
            fallback_used=False,
            request_id=req.request_id,
        )
