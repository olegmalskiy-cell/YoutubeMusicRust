from __future__ import annotations

from dataclasses import dataclass, field
from enum import Enum


class MoodClass(str, Enum):
    ENERGETIC_WORKOUT = "energetic_workout"
    CALM_FOCUS = "calm_focus"
    NIGHT_DRIVE = "night_drive"
    MELANCHOLIC_RAIN = "melancholic_rain"
    ROCK_DRIVE = "rock_drive"
    PARTY_UPBEAT = "party_upbeat"
    UNKNOWN = "unknown"


@dataclass(frozen=True)
class RecommendedSeed:
    title: str
    artist: str
    search_query: str
    reason: str


@dataclass(frozen=True)
class MoodRequest:
    prompt: str
    personalize: bool = False
    user_top_genres: tuple[str, ...] = ()
    recent_artists: tuple[str, ...] = ()
    request_id: str = ""


@dataclass(frozen=True)
class TrackAnalysisRequest:
    title: str
    artist: str = ""
    lyrics_excerpt: str = ""
    personalize: bool = False
    user_top_genres: tuple[str, ...] = ()
    recent_artists: tuple[str, ...] = ()
    request_id: str = ""


@dataclass(frozen=True)
class AiRecommendation:
    usable: bool
    mood: MoodClass
    mood_label_uk: str
    energy: float  # 0.0..1.0
    target_bpm: int
    confidence: float  # 0.0..1.0 genuine cosine similarity score
    confidence_note: str
    explanation: str
    model_version: str
    provider_used: str
    recommended_seeds: list[RecommendedSeed] = field(default_factory=list)
    playlist_queries: list[str] = field(default_factory=list)
    personalization_applied: bool = False
    personalization_delta: str | None = None
    fallback_used: bool = False
    request_id: str = ""
    latency_ms: int = 0


@dataclass(frozen=True)
class TrackVibeResult:
    usable: bool
    title: str
    artist: str
    mood: MoodClass
    mood_label_uk: str
    energy: float  # 0.0..1.0
    estimated_bpm: int
    valence: float  # 0.0..1.0 emotional positivity
    confidence: float  # 0.0..1.0
    confidence_note: str
    summary: str
    best_listening_context: str
    tags: list[str] = field(default_factory=list)
    similar_seeds: list[RecommendedSeed] = field(default_factory=list)
    playlist_queries: list[str] = field(default_factory=list)
    model_version: str = ""
    provider_used: str = ""
    personalization_applied: bool = False
    personalization_delta: str | None = None
    fallback_used: bool = False
    request_id: str = ""
    latency_ms: int = 0
