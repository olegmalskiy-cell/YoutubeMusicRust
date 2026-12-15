from __future__ import annotations

from pydantic import BaseModel, ConfigDict, Field, field_validator


def _clean_text(v: str) -> str:
    return " ".join(v.strip().split())


def _clean_str_list(values: list[str], max_items: int = 12, max_len: int = 64) -> list[str]:
    out: list[str] = []
    seen: set[str] = set()
    for raw in values:
        cleaned = _clean_text(str(raw))[:max_len]
        if cleaned and cleaned.lower() not in seen:
            seen.add(cleaned.lower())
            out.append(cleaned)
            if len(out) >= max_items:
                break
    return out


class RecommendedSeedSchema(BaseModel):
    model_config = ConfigDict(extra="forbid")

    title: str
    artist: str
    search_query: str
    reason: str


class MoodRecommendRequestSchema(BaseModel):
    model_config = ConfigDict(extra="forbid")

    prompt: str = Field(..., min_length=2, max_length=400, description="User mood or activity prompt")
    personalize: bool = Field(default=False, description="Apply Lab 6 user taste personalization")
    user_top_genres: list[str] = Field(default_factory=list, max_length=12)
    recent_artists: list[str] = Field(default_factory=list, max_length=12)

    @field_validator("prompt")
    @classmethod
    def validate_prompt(cls, v: str) -> str:
        cleaned = _clean_text(v)
        if len(cleaned) < 2:
            raise ValueError("Запит має містити щонайменше 2 значущі символи.")
        return cleaned

    @field_validator("user_top_genres")
    @classmethod
    def validate_genres(cls, v: list[str]) -> list[str]:
        return _clean_str_list(v)

    @field_validator("recent_artists")
    @classmethod
    def validate_artists(cls, v: list[str]) -> list[str]:
        return _clean_str_list(v)


class MoodRecommendResponseSchema(BaseModel):
    model_config = ConfigDict(extra="forbid")

    usable: bool
    mood: str
    mood_label_uk: str
    energy: float = Field(..., ge=0.0, le=1.0)
    target_bpm: int = Field(..., ge=0, le=240)
    confidence: float = Field(..., ge=0.0, le=1.0)
    confidence_note: str
    explanation: str
    model_version: str
    provider_used: str
    recommended_seeds: list[RecommendedSeedSchema] = Field(default_factory=list)
    playlist_queries: list[str] = Field(default_factory=list)
    personalization_applied: bool = False
    personalization_delta: str | None = None
    fallback_used: bool = False
    request_id: str
    latency_ms: int = Field(..., ge=0)


class TrackAnalyzeRequestSchema(BaseModel):
    model_config = ConfigDict(extra="forbid")

    title: str = Field(..., min_length=1, max_length=180, description="Track title")
    artist: str = Field(default="", max_length=140, description="Track artist")
    lyrics_excerpt: str = Field(default="", max_length=2400, description="Optional lyrics excerpt")
    personalize: bool = Field(default=False)
    user_top_genres: list[str] = Field(default_factory=list, max_length=12)
    recent_artists: list[str] = Field(default_factory=list, max_length=12)

    @field_validator("title")
    @classmethod
    def validate_title(cls, v: str) -> str:
        cleaned = _clean_text(v)
        if not cleaned:
            raise ValueError("Назва треку не може бути порожньою.")
        return cleaned

    @field_validator("artist")
    @classmethod
    def validate_artist(cls, v: str) -> str:
        return _clean_text(v)

    @field_validator("lyrics_excerpt")
    @classmethod
    def validate_lyrics(cls, v: str) -> str:
        return _clean_text(v)

    @field_validator("user_top_genres")
    @classmethod
    def validate_genres(cls, v: list[str]) -> list[str]:
        return _clean_str_list(v)

    @field_validator("recent_artists")
    @classmethod
    def validate_artists(cls, v: list[str]) -> list[str]:
        return _clean_str_list(v)


class TrackAnalyzeResponseSchema(BaseModel):
    model_config = ConfigDict(extra="forbid")

    usable: bool
    title: str
    artist: str
    mood: str
    mood_label_uk: str
    energy: float = Field(..., ge=0.0, le=1.0)
    estimated_bpm: int = Field(..., ge=0, le=240)
    valence: float = Field(..., ge=0.0, le=1.0)
    confidence: float = Field(..., ge=0.0, le=1.0)
    confidence_note: str
    summary: str
    best_listening_context: str
    tags: list[str] = Field(default_factory=list)
    similar_seeds: list[RecommendedSeedSchema] = Field(default_factory=list)
    playlist_queries: list[str] = Field(default_factory=list)
    model_version: str
    provider_used: str
    personalization_applied: bool = False
    personalization_delta: str | None = None
    fallback_used: bool = False
    request_id: str
    latency_ms: int = Field(..., ge=0)


class HealthResponseSchema(BaseModel):
    ok: bool
    service: str
    version: str
    provider_mode: str
    model_version: str
    fallback_enabled: bool
    request_id: str


class ErrorResponseSchema(BaseModel):
    ok: bool = False
    error: str
    code: str
    request_id: str
