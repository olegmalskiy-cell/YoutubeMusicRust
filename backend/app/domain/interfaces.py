from __future__ import annotations

from typing import Protocol

from app.domain.models import (
    AiRecommendation,
    MoodRequest,
    TrackAnalysisRequest,
    TrackVibeResult,
)


class AiMusicProvider(Protocol):
    """Dependency-inverted AI music intelligence interface (Real, Mock, or Fallback)."""

    @property
    def name(self) -> str: ...

    async def recommend(self, req: MoodRequest) -> AiRecommendation: ...

    async def analyze_track(self, req: TrackAnalysisRequest) -> TrackVibeResult: ...
