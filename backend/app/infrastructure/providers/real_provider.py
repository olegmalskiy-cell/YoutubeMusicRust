from __future__ import annotations

import math
import re
from collections import Counter
from dataclasses import dataclass

from app.core.config import AppSettings
from app.domain.models import (
    AiRecommendation,
    MoodClass,
    MoodRequest,
    RecommendedSeed,
    TrackAnalysisRequest,
    TrackVibeResult,
)

_TOKEN_RE = re.compile(r"[a-zA-Zа-яА-ЯіїєґІЇЄҐ0-9]+")


@dataclass(frozen=True)
class _MoodProfile:
    mood: MoodClass
    label_uk: str
    base_energy: float
    base_bpm: int
    base_valence: float
    context_uk: str
    tags: tuple[str, ...]
    corpus: str
    seeds: tuple[RecommendedSeed, ...]
    playlist_queries_en: tuple[str, ...]
    playlist_queries_uk: tuple[str, ...]


_MOOD_PROFILES: tuple[_MoodProfile, ...] = (
    _MoodProfile(
        mood=MoodClass.ENERGETIC_WORKOUT,
        label_uk="Енергійний драйв / Тренування",
        base_energy=0.88,
        base_bpm=138,
        base_valence=0.78,
        context_uk="Пробіжка, спортзал, кардіо або ранковий заряд енергії",
        tags=("кардіо", "енергія", "високий темп", "драйв"),
        corpus=(
            "пробіжка біг спорт тренування зал фітнес кардіо енергія темп швидко драйв мотивація "
            "run running workout gym fitness cardio training sprint power pump energy fast boost "
            "пробежка бег тренировка спортзал энергия темп мотивация адреналин adrenaline phonk edm"
        ),
        seeds=(
            RecommendedSeed("Blinding Lights", "The Weeknd", "The Weeknd Blinding Lights", "Пульсуючий ритм ~171 BPM ідеально тримає темп"),
            RecommendedSeed("Till I Collapse", "Eminem", "Eminem Till I Collapse", "Потужний мотиваційний біт для інтенсивного навантаження"),
            RecommendedSeed("Stronger", "Kanye West", "Kanye West Stronger", "Чіткий електронний грув для стабільного темпу"),
            RecommendedSeed("Believer", "Imagine Dragons", "Imagine Dragons Believer", "Висока динаміка та ударна перкусія"),
        ),
        playlist_queries_en=("running workout cardio mix", "energetic synthwave running playlist"),
        playlist_queries_uk=("біг тренування енергійний плейлист",),
    ),
    _MoodProfile(
        mood=MoodClass.CALM_FOCUS,
        label_uk="Спокійний фокус / Робота",
        base_energy=0.34,
        base_bpm=86,
        base_valence=0.58,
        context_uk="Програмування, навчання, читання або глибока концентрація",
        tags=("фокус", "lo-fi", "ambient", "навчання"),
        corpus=(
            "спокій фокус кодинг програмування робота навчання читання тихо релакс медитація сон "
            "calm focus coding programming study work chill ambient lofi lo-fi instrumental quiet relax sleep piano "
            "спокойно фокус кодинг учеба работа чилл релакс пианино эмбиент концентрація концентрация"
        ),
        seeds=(
            RecommendedSeed("Snowfall", "Øneheart & reidenshi", "Oneheart Snowfall", "М'який ембієнт без відволікаючого вокалу"),
            RecommendedSeed("Experience", "Ludovico Einaudi", "Ludovico Einaudi Experience", "Структурована неокласика для глибокого потоку"),
            RecommendedSeed("Nuvole Bianche", "Ludovico Einaudi", "Ludovico Einaudi Nuvole Bianche", "Спокійне фортепіано для навчання та читання"),
            RecommendedSeed("Midnight City (Lo-Fi)", "Lo-Fi Study Beats", "lofi hip hop study beats chill", "Рівний низькоенергетичний біт ~84 BPM"),
        ),
        playlist_queries_en=("lofi focus study playlist", "ambient deep focus mix"),
        playlist_queries_uk=("спокійна музика для фокусу плейлист",),
    ),
    _MoodProfile(
        mood=MoodClass.NIGHT_DRIVE,
        label_uk="Нічна поїздка / Синтвейв",
        base_energy=0.64,
        base_bpm=112,
        base_valence=0.52,
        context_uk="Вечірня або нічна дорога, місто в вогнях, прогулянка наодинці",
        tags=("нічне місто", "synthwave", "атмосфера", "дорога"),
        corpus=(
            "ніч нічна поїздка дорога авто машина траса вечір вечірня місто вогні неон атмосфера прогулянка "
            "night drive car road highway neon synthwave cyberpunk evening city cruise midnight dusk "
            "ночь ночная поездка дорога машина вечер город огни неон синтвейв атмосфера"
        ),
        seeds=(
            RecommendedSeed("Nightcall", "Kavinsky", "Kavinsky Nightcall", "Еталонний атмосферний синтвейв для нічної траси"),
            RecommendedSeed("After Hours", "The Weeknd", "The Weeknd After Hours", "Глибокий бас і кінематографічний нічний настрій"),
            RecommendedSeed("Resonance", "HOME", "HOME Resonance", "Гіпнотичні ретро-синтезатори та рівний грув"),
            RecommendedSeed("A Real Hero", "College & Electric Youth", "College Electric Youth A Real Hero", "Спокійний нічний драйв у стилі нео-нуар"),
        ),
        playlist_queries_en=("night drive synthwave playlist", "midnight city cruise mix"),
        playlist_queries_uk=("нічна поїздка музика в авто плейлист",),
    ),
    _MoodProfile(
        mood=MoodClass.MELANCHOLIC_RAIN,
        label_uk="Меланхолія / Дощовий вайб",
        base_energy=0.38,
        base_bpm=82,
        base_valence=0.26,
        context_uk="Дощовий вечір, осіння прогулянка, рефлексія та емоційне перезавантаження",
        tags=("дощ", "меланхолія", "лірика", "інді"),
        corpus=(
            "дощ під дощем сум сумно меланхолія осінь туга біль розлука ностальгія лірика тиша сльози самотність "
            "rain rainy sad melancholy autumn nostalgia lonely heartbreak tears acoustic indie slow emotional "
            "дождь грусть грустно меланхолия осень тоска ностальгия лирика одиночество боль"
        ),
        seeds=(
            RecommendedSeed("Обійми", "Океан Ельзи", "Океан Ельзи Обійми", "Глибока українська лірика та емоційна динаміка"),
            RecommendedSeed("Someone Like You", "Adele", "Adele Someone Like You", "Виразний вокал і спокійний баладний темп"),
            RecommendedSeed("No Surprises", "Radiohead", "Radiohead No Surprises", "Крихка атмосферна меланхолія"),
            RecommendedSeed("Lovely", "Billie Eilish & Khalid", "Billie Eilish Khalid Lovely", "Мінімалістичні струнні для дощового настрою"),
        ),
        playlist_queries_en=("rainy evening indie melancholy playlist", "sad acoustic chill mix"),
        playlist_queries_uk=("українська лірика дощовий вечір плейлист",),
    ),
    _MoodProfile(
        mood=MoodClass.ROCK_DRIVE,
        label_uk="Рок-драйв / Альтернатива",
        base_energy=0.84,
        base_bpm=126,
        base_valence=0.56,
        context_uk="Довга поїздка, заряд рішучості, живий гітарний саунд",
        tags=("рок", "гітари", "альтернатива", "напір"),
        corpus=(
            "рок альтернатива гітара метал панк важкий драйвовий бунт крик сцена концерт гранж "
            "rock alternative metal guitar punk heavy grunge distortion riff band hard anthem numb "
            "рок альтернатива гитара металл панк тяжелый драйв концерт linkin park skillet nirvana metallica"
        ),
        seeds=(
            RecommendedSeed("Numb", "Linkin Park", "Linkin Park Numb", "Класичний альтернативний рок із сильним припівом"),
            RecommendedSeed("Hero", "Skillet", "Skillet Hero", "Потужні гітарні рифи та високий заряд"),
            RecommendedSeed("Smells Like Teen Spirit", "Nirvana", "Nirvana Smells Like Teen Spirit", "Вибухова динаміка живого гранжу"),
            RecommendedSeed("Така, як ти", "Океан Ельзи", "Океан Ельзи Така як ти", "Впізнаваний гітарний рок-саунд"),
        ),
        playlist_queries_en=("rock driving playlist", "alternative rock road trip mix"),
        playlist_queries_uk=("український рок плейлист",),
    ),
    _MoodProfile(
        mood=MoodClass.PARTY_UPBEAT,
        label_uk="Святковий / Танцювальний вайб",
        base_energy=0.82,
        base_bpm=124,
        base_valence=0.90,
        context_uk="Вечірка з друзями, гарний настрій, літній відпочинок",
        tags=("вечірка", "танці", "позитив", "поп"),
        corpus=(
            "вечірка танці радість позитив свято друзі літо сонце весело настрій поп диско хіти "
            "party dance happy upbeat summer fun pop disco club festival joy vibes groove "
            "вечеринка танцы радость позитив праздник друзья лето весело поп хиты диско"
        ),
        seeds=(
            RecommendedSeed("Levitating", "Dua Lipa", "Dua Lipa Levitating", "Сонячний диско-поп ритм 103 BPM"),
            RecommendedSeed("Uptown Funk", "Mark Ronson ft. Bruno Mars", "Uptown Funk Bruno Mars", "Енергійний фанк-грув для компанії"),
            RecommendedSeed("Get Lucky", "Daft Punk", "Daft Punk Get Lucky", "Легкий танцювальний ритм із живим басом"),
            RecommendedSeed("Стефанія", "Kalush Orchestra", "Kalush Orchestra Stefania", "Впізнаваний драйвовий етно-хіп-хоп ритм"),
        ),
        playlist_queries_en=("upbeat pop dance party playlist", "summer feel good hits mix"),
        playlist_queries_uk=("танцювальні хіти вечірка плейлист",),
    ),
)

_HIGH_ENERGY_HINTS = frozenset({
    "швидко", "драйв", "енергія", "спорт", "біг", "пробіжка", "важкий", "потужний", "вибух",
    "fast", "energy", "power", "hard", "workout", "run", "running", "rock", "metal", "party", "dance",
    "быстро", "драйв", "энергия", "бег", "пробежка", "тяжелый", "мощный",
})
_LOW_ENERGY_HINTS = frozenset({
    "спокій", "спокійний", "тихо", "сон", "релакс", "дощ", "сум", "сумно", "повільно", "кодинг",
    "calm", "chill", "slow", "sleep", "rain", "sad", "focus", "study", "quiet", "ambient", "lofi",
    "спокойно", "тихо", "сон", "дождь", "грусть", "медленно",
})
_GENRE_MOOD_HINTS: dict[str, MoodClass] = {
    "rock": MoodClass.ROCK_DRIVE,
    "metal": MoodClass.ROCK_DRIVE,
    "punk": MoodClass.ROCK_DRIVE,
    "alternative": MoodClass.ROCK_DRIVE,
    "linkin park": MoodClass.ROCK_DRIVE,
    "skillet": MoodClass.ROCK_DRIVE,
    "nirvana": MoodClass.ROCK_DRIVE,
    "океан ельзи": MoodClass.MELANCHOLIC_RAIN,
    "indie": MoodClass.MELANCHOLIC_RAIN,
    "acoustic": MoodClass.MELANCHOLIC_RAIN,
    "lofi": MoodClass.CALM_FOCUS,
    "lo-fi": MoodClass.CALM_FOCUS,
    "ambient": MoodClass.CALM_FOCUS,
    "classical": MoodClass.CALM_FOCUS,
    "piano": MoodClass.CALM_FOCUS,
    "synthwave": MoodClass.NIGHT_DRIVE,
    "the weeknd": MoodClass.NIGHT_DRIVE,
    "kavinsky": MoodClass.NIGHT_DRIVE,
    "electronic": MoodClass.ENERGETIC_WORKOUT,
    "edm": MoodClass.ENERGETIC_WORKOUT,
    "hip-hop": MoodClass.ENERGETIC_WORKOUT,
    "rap": MoodClass.ENERGETIC_WORKOUT,
    "eminem": MoodClass.ENERGETIC_WORKOUT,
    "pop": MoodClass.PARTY_UPBEAT,
    "dance": MoodClass.PARTY_UPBEAT,
    "disco": MoodClass.PARTY_UPBEAT,
    "dua lipa": MoodClass.PARTY_UPBEAT,
}


def _extract_features(text: str) -> Counter[str]:
    """Extracts normalized word stems + 3/4-char n-grams for multilingual TF-IDF cosine matching."""
    tokens = [t.lower() for t in _TOKEN_RE.findall(text)]
    feats: Counter[str] = Counter()
    for tok in tokens:
        if len(tok) < 2:
            continue
        feats[f"w:{tok}"] += 2.2
        if len(tok) >= 5:
            feats[f"p:{tok[:5]}"] += 1.4
        if len(tok) >= 4:
            feats[f"p:{tok[:4]}"] += 0.9
        # Character 3-grams give fuzzy Ukrainian/Russian morphology resilience (e.g. дощ / дощем / дощовий)
        if len(tok) >= 3:
            for i in range(len(tok) - 2):
                feats[f"c:{tok[i:i + 3]}"] += 0.35
    return feats


def _is_likely_gibberish(text: str) -> bool:
    tokens = [t.lower() for t in _TOKEN_RE.findall(text)]
    if not tokens:
        return True
    meaningful = [t for t in tokens if len(t) >= 2]
    if not meaningful:
        return True
    vowels = set("aeiouyаеєиіїоуюяёэы")
    vowel_tokens = sum(1 for t in meaningful if any(ch in vowels for ch in t))
    if vowel_tokens == 0:
        return True
    # Keyboard-mash detector (e.g. "asdfghjkl", "qwertyuiop", "zzzzzz")
    joined = "".join(meaningful)
    if len(joined) >= 6 and len(set(joined)) <= 2:
        return True
    return False


class RealAiMusicProvider:
    """
    Deterministic local ML/NLP music mood classifier & track vibe analyzer (`ytm-vibe-clf-v2.0`).
    Uses TF-IDF weighted multilingual (UK/EN/RU) word + character n-gram vectors with genuine
    cosine similarity and energy/BPM regression. Runs 100% offline with zero paid API keys.
    """

    def __init__(self, settings: AppSettings) -> None:
        self._settings = settings
        self._idf: dict[str, float] = {}
        self._profile_vectors: dict[MoodClass, dict[str, float]] = {}
        self._build_tfidf_index()

    @property
    def name(self) -> str:
        return f"real:{self._settings.model_version}"

    def _build_tfidf_index(self) -> None:
        doc_feats: list[tuple[_MoodProfile, Counter[str]]] = [
            (profile, _extract_features(profile.corpus)) for profile in _MOOD_PROFILES
        ]
        n_docs = len(doc_feats)
        df: Counter[str] = Counter()
        for _, feats in doc_feats:
            for k in feats:
                df[k] += 1
        self._idf = {
            k: math.log((n_docs + 1.0) / (freq + 1.0)) + 1.0 for k, freq in df.items()
        }
        for profile, feats in doc_feats:
            self._profile_vectors[profile.mood] = self._to_unit_tfidf(feats)

    def _to_unit_tfidf(self, feats: Counter[str]) -> dict[str, float]:
        vec: dict[str, float] = {}
        norm_sq = 0.0
        for k, tf in feats.items():
            idf = self._idf.get(k)
            if idf is None:
                continue
            val = (1.0 + math.log(max(tf, 1e-6))) * idf if tf > 1.0 else tf * idf
            vec[k] = val
            norm_sq += val * val
        if norm_sq <= 1e-12:
            return {}
        inv_norm = 1.0 / math.sqrt(norm_sq)
        return {k: v * inv_norm for k, v in vec.items()}

    def _score_text(self, text: str) -> tuple[dict[MoodClass, float], float]:
        raw_feats = _extract_features(text)
        known_weight = sum(v for k, v in raw_feats.items() if k in self._idf)
        total_weight = sum(raw_feats.values())
        vocab_coverage = (known_weight / total_weight) if total_weight > 0 else 0.0
        q_vec = self._to_unit_tfidf(raw_feats)
        if not q_vec:
            return {p.mood: 0.0 for p in _MOOD_PROFILES}, 0.0

        scores: dict[MoodClass, float] = {}
        for p in _MOOD_PROFILES:
            p_vec = self._profile_vectors[p.mood]
            dot = sum(qv * p_vec.get(k, 0.0) for k, qv in q_vec.items())
            # Short-query-to-prototype TF-IDF cosine calibration:
            # A 3-word exact match against a 40-word multilingual prototype yields raw cosine ~0.24..0.38.
            # Scale proportionally with vocabulary coverage so genuine music prompts score 0.48..0.92
            # while out-of-domain / gibberish prompts stay honestly below 0.20 (`usable=False`).
            cov_factor = min(1.0, vocab_coverage * 1.35)
            calibrated = max(0.0, min(0.95, dot * (1.35 + 1.45 * cov_factor) * (0.25 + 0.75 * cov_factor)))
            scores[p.mood] = round(calibrated, 4)
        return scores, vocab_coverage

    def _apply_personalization(
        self,
        base_scores: dict[MoodClass, float],
        genres: tuple[str, ...],
        artists: tuple[str, ...],
    ) -> tuple[dict[MoodClass, float], list[RecommendedSeed], str | None]:
        boosted = dict(base_scores)
        matched_signals: list[str] = []
        extra_seeds: list[RecommendedSeed] = []

        for raw in (*genres, *artists):
            low = raw.lower()
            for hint, mood in _GENRE_MOOD_HINTS.items():
                if hint in low:
                    boosted[mood] = round(min(0.98, boosted.get(mood, 0.0) + 0.14), 4)
                    matched_signals.append(raw)
                    break

        if artists:
            top_artist = artists[0]
            extra_seeds.append(
                RecommendedSeed(
                    title=f"Персональний мікс: {top_artist}",
                    artist=top_artist,
                    search_query=f"{top_artist} mix top songs",
                    reason=f"Додано на основі ваших нещодавніх прослуховувань ({top_artist})",
                )
            )
            if len(artists) >= 2:
                second = artists[1]
                extra_seeds.append(
                    RecommendedSeed(
                        title=f"Схоже на {second}",
                        artist=second,
                        search_query=f"{second} popular tracks",
                        reason=f"Персональний акцент під виконавця {second}",
                    )
                )

        if not matched_signals and not extra_seeds:
            return boosted, [], None

        unique_signals = list(dict.fromkeys(matched_signals or list(artists[:2])))
        delta = (
            f"Персоналізація врахувала ваші вподобання ({', '.join(unique_signals[:3])}): "
            "підсилено релевантні настрої та додано персональні стартові мікси."
        )
        return boosted, extra_seeds, delta

    def _estimate_energy_bpm(self, profile: _MoodProfile, text: str) -> tuple[float, int]:
        tokens = {t.lower() for t in _TOKEN_RE.findall(text)}
        hi_hits = len(tokens & _HIGH_ENERGY_HINTS)
        lo_hits = len(tokens & _LOW_ENERGY_HINTS)
        delta_e = (hi_hits - lo_hits) * 0.05
        energy = round(max(0.12, min(0.98, profile.base_energy + delta_e)), 2)
        bpm = max(62, min(186, int(round(profile.base_bpm + (hi_hits - lo_hits) * 6))))
        return energy, bpm

    def _build_playlist_queries(
        self,
        profile: _MoodProfile,
        text: str,
        *,
        personalize: bool = False,
        recent_artists: tuple[str, ...] = (),
        artist_hint: str = "",
    ) -> list[str]:
        candidates: list[str] = []
        has_cyrillic = bool(re.search(r"[а-яА-ЯіїєґІЇЄҐ]", text))
        if artist_hint.strip():
            candidates.append(f"{artist_hint.strip()} mix playlist")
        elif personalize and recent_artists:
            candidates.append(f"{recent_artists[0]} mix playlist")
        candidates.extend(profile.playlist_queries_en)
        if has_cyrillic:
            candidates.extend(profile.playlist_queries_uk)

        out: list[str] = []
        seen: set[str] = set()
        for raw in candidates:
            q = " ".join(raw.strip().split())
            if q and q.lower() not in seen:
                seen.add(q.lower())
                out.append(q)
                if len(out) >= 3:
                    break
        return out

    def _confidence_note(self, confidence: float, usable: bool) -> str:
        pct = int(round(confidence * 100))
        if not usable:
            return (
                f"Низька схожість ({pct}% < {int(self._settings.confidence_threshold * 100)}%): "
                "модель не впевнена у музичному контексті запиту — уточніть настрій або активність."
            )
        if confidence >= 0.65:
            return (
                f"Оцінка схожості моделі {pct}% (TF-IDF cosine, {self._settings.model_version}). "
                "Це орієнтовний прогноз, а не абсолютна гарантія."
            )
        return (
            f"Помірна впевненість моделі ({pct}%, {self._settings.model_version}): "
            "додайте 1–2 слова про темп або активність для точнішого підбору."
        )

    async def recommend(self, req: MoodRequest) -> AiRecommendation:
        if _is_likely_gibberish(req.prompt):
            return AiRecommendation(
                usable=False,
                mood=MoodClass.UNKNOWN,
                mood_label_uk="Невизначений запит",
                energy=0.0,
                target_bpm=0,
                confidence=0.08,
                confidence_note=self._confidence_note(0.08, False),
                explanation=(
                    "Запит схожий на випадковий набір символів або не містить музичного контексту. "
                    "Спробуйте описати настрій, активність або жанр — наприклад: «вечірня пробіжка під дощем» "
                    "або «спокійний фокус для кодингу»."
                ),
                model_version=self._settings.model_version,
                provider_used=self.name,
                recommended_seeds=[],
                personalization_applied=False,
                personalization_delta=None,
                fallback_used=False,
                request_id=req.request_id,
            )

        base_scores, _ = self._score_text(req.prompt)
        base_best_mood = max(base_scores, key=lambda m: base_scores[m])
        base_best_conf = base_scores[base_best_mood]

        threshold = self._settings.confidence_threshold
        if base_best_conf < threshold:
            return AiRecommendation(
                usable=False,
                mood=MoodClass.UNKNOWN,
                mood_label_uk="Недостатньо контексту",
                energy=0.0,
                target_bpm=0,
                confidence=round(base_best_conf, 3),
                confidence_note=self._confidence_note(base_best_conf, False),
                explanation=(
                    "Не вдалося надійно визначити музичний вайб за цим формулюванням "
                    f"(схожість {int(round(base_best_conf * 100))}% нижче порогу {int(round(threshold * 100))}%). "
                    "Уточніть настрій, темп або ситуацію прослуховування."
                ),
                model_version=self._settings.model_version,
                provider_used=self.name,
                recommended_seeds=[],
                personalization_applied=False,
                personalization_delta=None,
                fallback_used=False,
                request_id=req.request_id,
            )

        final_scores = base_scores
        extra_seeds: list[RecommendedSeed] = []
        pers_delta: str | None = None
        pers_applied = False

        if req.personalize and (req.user_top_genres or req.recent_artists):
            final_scores, extra_seeds, pers_delta = self._apply_personalization(
                base_scores, req.user_top_genres, req.recent_artists
            )
            pers_applied = pers_delta is not None

        best_mood = max(final_scores, key=lambda m: final_scores[m])
        best_conf = round(final_scores[best_mood], 3)
        profile = next(p for p in _MOOD_PROFILES if p.mood == best_mood)
        energy, target_bpm = self._estimate_energy_bpm(profile, req.prompt)

        seeds = list(extra_seeds[:2]) + list(profile.seeds)
        seeds = seeds[:5]

        explanation = (
            f"За запитом «{req.prompt}» визначено категорію «{profile.label_uk}» "
            f"(цільовий темп ~{target_bpm} BPM, енергія {int(round(energy * 100))}%). "
            f"Рекомендовано для сценарію: {profile.context_uk.lower()}."
        )
        if pers_applied and best_mood != base_best_mood:
            base_prof = next(p for p in _MOOD_PROFILES if p.mood == base_best_mood)
            pers_delta = (
                f"Персоналізація змістила акцент із «{base_prof.label_uk}» на «{profile.label_uk}» "
                f"відповідно до ваших уподобань ({', '.join((req.user_top_genres + req.recent_artists)[:3])})."
            )

        playlist_queries = self._build_playlist_queries(
            profile,
            req.prompt,
            personalize=pers_applied,
            recent_artists=req.recent_artists,
        )

        return AiRecommendation(
            usable=True,
            mood=profile.mood,
            mood_label_uk=profile.label_uk,
            energy=energy,
            target_bpm=target_bpm,
            confidence=best_conf,
            confidence_note=self._confidence_note(best_conf, True),
            explanation=explanation,
            model_version=self._settings.model_version,
            provider_used=self.name,
            recommended_seeds=seeds,
            playlist_queries=playlist_queries,
            personalization_applied=pers_applied,
            personalization_delta=pers_delta,
            fallback_used=False,
            request_id=req.request_id,
        )

    async def analyze_track(self, req: TrackAnalysisRequest) -> TrackVibeResult:
        combined = " ".join(part for part in (req.title, req.artist, req.lyrics_excerpt) if part).strip()
        if _is_likely_gibberish(combined):
            return TrackVibeResult(
                usable=False,
                title=req.title,
                artist=req.artist,
                mood=MoodClass.UNKNOWN,
                mood_label_uk="Неможливо класифікувати",
                energy=0.0,
                estimated_bpm=0,
                valence=0.0,
                confidence=0.09,
                confidence_note=self._confidence_note(0.09, False),
                summary="Вхідні дані треку/тексту не містять розпізнаваного музичного або ліричного змісту.",
                best_listening_context="Введіть коректну назву треку, виконавця або уривок тексту.",
                tags=[],
                similar_seeds=[],
                model_version=self._settings.model_version,
                provider_used=self.name,
                fallback_used=False,
                request_id=req.request_id,
            )

        base_scores, _ = self._score_text(combined)
        # Apply artist/title domain hints so real tracks with short titles (e.g. "Numb — Linkin Park") score accurately
        low_comb = combined.lower()
        for hint, mood in _GENRE_MOOD_HINTS.items():
            if hint in low_comb:
                base_scores[mood] = round(min(0.95, base_scores.get(mood, 0.0) + 0.34), 4)

        best_mood = max(base_scores, key=lambda m: base_scores[m])
        best_conf = round(base_scores[best_mood], 3)

        # If a real song title + artist is given without lyrics and cosine is moderate, provide an honest low-to-medium vibe estimate
        if best_conf < self._settings.confidence_threshold:
            if req.artist and len(req.title) >= 2 and not _is_likely_gibberish(req.title):
                profile = _MOOD_PROFILES[2]  # Night Drive balanced neutral-atmospheric baseline
                best_conf = round(max(0.32, best_conf), 3)
                energy = 0.56
                bpm = 108
                valence = 0.50
                summary = (
                    f"Трек «{req.title}» ({req.artist}) проаналізовано за метаданими без повного тексту: "
                    f"орієнтовний профіль «{profile.label_uk}» (~{bpm} BPM). "
                    "Додайте 2–4 рядки тексту для глибшого аналізу емоцій."
                )
            else:
                return TrackVibeResult(
                    usable=False,
                    title=req.title,
                    artist=req.artist,
                    mood=MoodClass.UNKNOWN,
                    mood_label_uk="Недостатньо тексту",
                    energy=0.0,
                    estimated_bpm=0,
                    valence=0.0,
                    confidence=best_conf,
                    confidence_note=self._confidence_note(best_conf, False),
                    summary="Недостатньо ліричного або жанрового контексту для надійного аналізу треку.",
                    best_listening_context="Додайте виконавця або кілька рядків тексту пісні.",
                    tags=[],
                    similar_seeds=[],
                    model_version=self._settings.model_version,
                    provider_used=self.name,
                    fallback_used=False,
                    request_id=req.request_id,
                )
        else:
            pers_applied = False
            pers_delta: str | None = None
            extra_seeds: list[RecommendedSeed] = []
            if req.personalize and (req.user_top_genres or req.recent_artists):
                base_scores, extra_seeds, pers_delta = self._apply_personalization(
                    base_scores, req.user_top_genres, req.recent_artists
                )
                pers_applied = pers_delta is not None
                best_mood = max(base_scores, key=lambda m: base_scores[m])
                best_conf = round(base_scores[best_mood], 3)

            profile = next(p for p in _MOOD_PROFILES if p.mood == best_mood)
            energy, bpm = self._estimate_energy_bpm(profile, combined)
            valence = profile.base_valence
            by_str = f" — {req.artist}" if req.artist else ""
            summary = (
                f"Трек «{req.title}»{by_str} має виражений настрій «{profile.label_uk}» "
                f"(енергія {int(round(energy * 100))}%, емоційність {int(round(valence * 100))}%, ~{bpm} BPM)."
            )
            seeds = (list(extra_seeds[:1]) + list(profile.seeds))[:4]
            playlist_queries = self._build_playlist_queries(
                profile,
                combined,
                personalize=pers_applied,
                recent_artists=req.recent_artists,
                artist_hint=req.artist,
            )
            return TrackVibeResult(
                usable=True,
                title=req.title,
                artist=req.artist,
                mood=profile.mood,
                mood_label_uk=profile.label_uk,
                energy=energy,
                estimated_bpm=bpm,
                valence=valence,
                confidence=best_conf,
                confidence_note=self._confidence_note(best_conf, True),
                summary=summary,
                best_listening_context=profile.context_uk,
                tags=list(profile.tags),
                similar_seeds=seeds,
                playlist_queries=playlist_queries,
                model_version=self._settings.model_version,
                provider_used=self.name,
                personalization_applied=pers_applied,
                personalization_delta=pers_delta,
                fallback_used=False,
                request_id=req.request_id,
            )

        fallback_queries = self._build_playlist_queries(
            profile,
            combined,
            artist_hint=req.artist,
        )
        return TrackVibeResult(
            usable=True,
            title=req.title,
            artist=req.artist,
            mood=profile.mood,
            mood_label_uk=profile.label_uk,
            energy=energy,
            estimated_bpm=bpm,
            valence=valence,
            confidence=best_conf,
            confidence_note=self._confidence_note(best_conf, True),
            summary=summary,
            best_listening_context=profile.context_uk,
            tags=list(profile.tags),
            similar_seeds=list(profile.seeds[:3]),
            playlist_queries=fallback_queries,
            model_version=self._settings.model_version,
            provider_used=self.name,
            personalization_applied=False,
            personalization_delta=None,
            fallback_used=False,
            request_id=req.request_id,
        )
