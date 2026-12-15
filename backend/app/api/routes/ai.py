from __future__ import annotations

from dataclasses import asdict

from fastapi import APIRouter, Depends, Request

from app.api.dependencies import get_ai_music_service
from app.core.config import AppSettings, get_settings
from app.domain.models import MoodRequest, TrackAnalysisRequest
from app.schemas.ai import (
    HealthResponseSchema,
    MoodRecommendRequestSchema,
    MoodRecommendResponseSchema,
    RecommendedSeedSchema,
    TrackAnalyzeRequestSchema,
    TrackAnalyzeResponseSchema,
)
from app.services.ai_music_service import AiMusicService

router = APIRouter()


def _request_id(request: Request) -> str:
    return str(getattr(request.state, "request_id", "") or "req-local")


@router.get("/health", response_model=HealthResponseSchema, tags=["system"])
async def health(
    request: Request,
    settings: AppSettings = Depends(get_settings),
) -> HealthResponseSchema:
    return HealthResponseSchema(
        ok=True,
        service=settings.app_name,
        version=settings.app_version,
        provider_mode=settings.provider_mode,
        model_version=settings.model_version,
        fallback_enabled=settings.enable_fallback,
        request_id=_request_id(request),
    )


@router.post(
    "/api/v1/ai/recommend",
    response_model=MoodRecommendResponseSchema,
    tags=["ai"],
)
async def recommend_mood(
    body: MoodRecommendRequestSchema,
    request: Request,
    service: AiMusicService = Depends(get_ai_music_service),
) -> MoodRecommendResponseSchema:
    domain_req = MoodRequest(
        prompt=body.prompt,
        personalize=body.personalize,
        user_top_genres=tuple(body.user_top_genres),
        recent_artists=tuple(body.recent_artists),
        request_id=_request_id(request),
    )
    res = await service.recommend_mood(domain_req)
    return MoodRecommendResponseSchema(
        usable=res.usable,
        mood=res.mood.value,
        mood_label_uk=res.mood_label_uk,
        energy=res.energy,
        target_bpm=res.target_bpm,
        confidence=res.confidence,
        confidence_note=res.confidence_note,
        explanation=res.explanation,
        model_version=res.model_version,
        provider_used=res.provider_used,
        recommended_seeds=[RecommendedSeedSchema(**asdict(s)) for s in res.recommended_seeds],
        playlist_queries=res.playlist_queries,
        personalization_applied=res.personalization_applied,
        personalization_delta=res.personalization_delta,
        fallback_used=res.fallback_used,
        request_id=res.request_id,
        latency_ms=res.latency_ms,
    )


@router.post(
    "/api/v1/ai/analyze-track",
    response_model=TrackAnalyzeResponseSchema,
    tags=["ai"],
)
async def analyze_track(
    body: TrackAnalyzeRequestSchema,
    request: Request,
    service: AiMusicService = Depends(get_ai_music_service),
) -> TrackAnalyzeResponseSchema:
    domain_req = TrackAnalysisRequest(
        title=body.title,
        artist=body.artist,
        lyrics_excerpt=body.lyrics_excerpt,
        personalize=body.personalize,
        user_top_genres=tuple(body.user_top_genres),
        recent_artists=tuple(body.recent_artists),
        request_id=_request_id(request),
    )
    res = await service.analyze_track(domain_req)
    return TrackAnalyzeResponseSchema(
        usable=res.usable,
        title=res.title,
        artist=res.artist,
        mood=res.mood.value,
        mood_label_uk=res.mood_label_uk,
        energy=res.energy,
        estimated_bpm=res.estimated_bpm,
        valence=res.valence,
        confidence=res.confidence,
        confidence_note=res.confidence_note,
        summary=res.summary,
        best_listening_context=res.best_listening_context,
        tags=res.tags,
        similar_seeds=[RecommendedSeedSchema(**asdict(s)) for s in res.similar_seeds],
        playlist_queries=res.playlist_queries,
        model_version=res.model_version,
        provider_used=res.provider_used,
        personalization_applied=res.personalization_applied,
        personalization_delta=res.personalization_delta,
        fallback_used=res.fallback_used,
        request_id=res.request_id,
        latency_ms=res.latency_ms,
    )
