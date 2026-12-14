# Інтелектуальний (AI / Audio DSP) компонент

## 1. Архітектура AI-конвеєра (3 незалежні етапи)
Інтелектуальна підсистема розділена на 3 чіткі модулі відповідно до принципів чистої архітектури:

1. **Етап 1 — Підготовка та видобування ознак (`src-tauri/src/audio/analyzer.rs`):**
   - `DspAnalyzer` приймає аудіопотік (`push_interleaved_f32` / `push_interleaved_i16`) фіксованими вікнами `HOP_MS = 20 мс` без heap-алокацій.
   - **Детекція BPM:** біквадратний ФНЧ басу (`BASS_LPF_CUTOFF_HZ = 150 Hz`), ковзне вікно 500 мс, детектор піків onset (`ONSET_PEAK_RATIO = 1.45`, `ONSET_REFRACTORY_MS = 260 мс`), діапазон `72..176 BPM`.
   - **12-класна хромаграма та Krumhansl–Schmuckler:** 48 резонаторів Goertzel (MIDI `36..83`, `65.41..987.77 Hz`, децимація 4×, вікно `240 мс`), кореляція Пірсона з мажорним (`KS_MAJOR`) та мінорним (`KS_MINOR`) профілями → відображення у колесо **Camelot (`1A..12B`)**.
   - **Mid/Side вокальна мапа та гучність:** `pack_rms_vocal_bin()` стискає RMS (-48..0 dBFS з компенсацією гучності) та вокальний індекс у 1 байт на 0.5 с (до 1200 бінів = 1.2 КБ на 10-хвилинний трек) і кешує в SQLite (`rms_map_v1:<track_id>`).

2. **Етап 2 — Інтелектуальне прийняття рішень (`src-tauri/src/audio/mod.rs`):**
   - **5-факторний куратор DJ-сету (`score_dj_transition_5factor`):**
     1. *BPM Lock Compatibility:* узгодження в межах ±4% / ±6% / ±8% з підтримкою напівтемпу та подвійного темпу (`1x / 2x / 0.5x`), штраф за стрибки > 25 BPM.
     2. *Camelot Harmonic Wheel:* `exact` (-0.48), `adjacent` (-0.38), `relative` (-0.32), `energy` (-0.24/-0.12), `clash` (+0.52).
     3. *Vibe Arc & Energy/Timbre Continuity:* керування енергетичною хвилею (`energy_build`, `peak`, `chill`, `balanced`) та спектральним центроїдом.
     4. *Artist Cooldown:* запобігання повторам одного виконавця поспіль у ковзному вікні.
     5. *Podcast / Spoken-Word Guard:* автоматичне переміщення подкастів у кінець черги та вимкнення overlap-переходу (`podcast_and_spoken_word_tracks_auto_skip_automix_overlap`).
   - **Планувальник переходу (`compute_automix_cue_plan`):** квантування по тактах 4/4, уникання вокального накладання (`out_last_vocal_secs`, `in_first_vocal_secs`), вибір 1 з 4 архетипів (`harmonic_beatmatch`, `phrase_handoff`, `smart_clash_dip`, `outro_tail_glide`) та нормалізація гучності.

3. **Етап 3 — Перетворення результату для UI та обробка невпевненості:**
   - Функція `is_valid_live_acoustic_cue()` перевіряє достовірність даних (`CHROMA_MIN_FRAMES = 32` ≈ 7.7 с активного сигналу, `MIN_SIGNAL_MS = 300 мс`).
   - Якщо дані неповні або трек є розмовним/тихим, система не вигадує хибний BPM/ключ, а безпечно переходить у режим `phrase_handoff` / чистий перехід без overlap (`tempo_ratio = 1.0`, `bars = 0`).
