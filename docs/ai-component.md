# AI Component Specification (`ytm-vibe-clf-v2.0`)

## 1. Model & Algorithm
- **Identifier:** `ytm-vibe-clf-v2.0` (`backend/app/infrastructure/providers/real_provider.py`).
- **Type:** Deterministic local multilingual NLP/ML classifier & audio-parameter estimator (zero paid external API key required to run offline; optional external LLM env variables `AI_API_KEY` / `AI_API_BASE_URL` supported cleanly via `backend/app/core/config.py`).
- **Feature Extraction (`_extract_features`):**
  - Tokenizes Latin + Cyrillic (`a-z`, `а-я`, `і`, `ї`, `є`, `ґ`, `0-9`).
  - Builds weighted sparse vectors combining exact word tokens (`w:<tok>`, weight `2.2`), 5-char and 4-char prefixes (`p:<stem>`, weights `1.4` / `0.9`), and 3-character n-grams (`c:<3gram>`, weight `0.35`) for Ukrainian/Russian inflection resilience (e.g., *дощ / дощем / дощовий*).
- **Vector Space & Similarity (`_build_tfidf_index`, `_score_text`):**
  - Computes smooth inverse document frequency $\text{IDF}(t) = \ln\!\left(\frac{N+1}{\text{df}(t)+1}\right) + 1$ over 6 multilingual music mood prototypes (`energetic_workout`, `calm_focus`, `night_drive`, `melancholic_rain`, `rock_drive`, `party_upbeat`).
  - Normalizes query and prototype vectors to unit L2 length and computes cosine similarity, calibrated for short-query-to-prototype length ratio multiplied by vocabulary coverage `cov_factor = min(1.0, vocab_coverage * 1.35)` and clamped to `[0.0, 0.95]`.
- **Energy & BPM Regressor (`_estimate_energy_bpm`):**
  - Adjusts the matched mood prototype's baseline energy and BPM (`±0.05` energy and `±6 BPM` per matched high/low-energy lexical cue, clamped to `0.12..0.98` energy and `62..186 BPM`).

## 2. Key Parameters
| Parameter | Default Value | Configured In |
| --- | --- | --- |
| `AI_MODEL_VERSION` | `ytm-vibe-clf-v2.0` | `backend/app/core/config.py` |
| `AI_CONFIDENCE_THRESHOLD` | `0.28` | `backend/app/core/config.py` |
| `AI_TIMEOUT_SECS` | `8.0` | `backend/app/core/config.py` |
| Personalization mood boost | `+0.14` per matching genre/artist hint (clamped `<= 0.98`) | `real_provider.py:_apply_personalization` |
| Max returned seeds | `5` (recommend), `4` (analyze-track) | `real_provider.py` |

## 3. Input / Output Contract
- **Recommend Input:** `{ prompt, personalize, user_top_genres[], recent_artists[] }`.
- **Track Analyzer Input:** `{ title, artist, lyrics_excerpt, personalize, user_top_genres[], recent_artists[] }`.
- **Output:** Structured JSON containing `usable`, `mood`, `mood_label_uk`, `energy`, `target_bpm` / `estimated_bpm`, `confidence`, `confidence_note`, `explanation` / `summary`, `recommended_seeds` / `similar_seeds`, `personalization_applied`, `personalization_delta`, `fallback_used`, `model_version`, `provider_used`, `request_id`, and `latency_ms`.

## 4. Honest Interpretation of `confidence`
- `confidence` (`0.0..1.0`) measures **calibrated lexical & n-gram TF-IDF similarity** between the user's input and our 6 music-mood prototypes (plus optional Lab 6 taste boost).
- **It is NOT a guarantee of objective truth or user satisfaction.** Both the backend (`confidence_note`) and mobile UI explicitly present it as an approximate model estimate (*«Це орієнтовний прогноз, а не абсолютна гарантія»*).

## 5. Handling Unusable / Out-of-Domain Inputs
1. **Gibberish / keyboard mash (`_is_likely_gibberish`):** Rejects vowel-less strings (e.g., `"xqzwvplkmnjhgf"`), single-character noise, or repeated-character mashes -> returns `usable: false`, `confidence: 0.08`, empty seed list, and clear rephrasing advice.
2. **Below confidence threshold (`confidence < 0.28`):** Returns `usable: false` with the exact measured similarity percentage and threshold explanation.
3. **Never saved as `"готово"`:** Both `ui/ai-lab.js` and Rust `cache.rs::validate_ready_ai_result` forbid storing `usable: false` responses with status `"готово"`.

## 6. Known AI Limitations
- Fixed 6-class mood taxonomy (cannot distinguish niche sub-genres like *djent* vs *shoegaze* without expanding prototypes or enabling an external LLM).
- Does not decode raw audio waveforms on the backend; track analysis uses metadata + lyrics text (real audio DSP/BPM analysis lives separately in the desktop Rust engine).
- Mixed contradictory prompts (e.g., *"вечірня пробіжка під дощем"*) intentionally produce moderate confidence (`~39%`) because workout and rain cues compete across two prototypes.
