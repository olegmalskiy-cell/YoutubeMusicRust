# API-контракт (Cloud Relay HTTP/WS + Tauri IPC)

## 1. Хмарний Connect Relay Backend (`connect-relay/src/worker.js`)

### 1.1. Перевірка стану сервісу
- **Endpoint:** `GET /health`
- **Відповідь `200 OK` (`application/json`):**
```json
{
  "ok": true,
  "version": 1
}
```
- **Заголовки:** `cache-control: no-store`, `access-control-allow-origin: *`.

### 1.2. Підключення клієнта до кімнати синхронізації
- **Endpoint:** `GET /ws?room=<hex_32_64>&device=<alnum_1_64>`
- **Валідація параметрів:**
  - `room`: `/^[0-9a-fA-F]{32,64}$/` (SHA-256 детермінований ідентифікатор кімнати акаунту)
  - `device`: `/^[A-Za-z0-9_-]{1,64}$/`
  - Максимальний розмір повідомлення: `MAX_PAYLOAD_BYTES = 262144` (256 КБ).
- **Коди помилок:**
  - `426 Upgrade Required` — відсутній заголовок `Upgrade: websocket`.
  - `400 Bad Request` — невалідний `room` або `device` (`{"ok": false, "error": "Invalid room or device parameter"}`).
  - `404 Not Found` — невідомий маршрут (`{"ok": false, "error": "Not found"}`).
  - WS close `1009` — перевищено ліміт корисного навантаження (`payload too large`).
- **Повідомлення WebSocket (E2E-шифровані AES-256-GCM у полі `enc`):**
  - Вхідні: `{"type": "presence", "enc": "<base64>"}`, `{"type": "signal", "to": "<device_id>", "enc": "<base64>"}`.
  - Вихідні: `{"type": "peers_snapshot", "peers": [...]}`, `{"type": "peer_presence", "device_id": "...", "enc": "...", "updated_at": 1730000000000}`, `{"type": "signal", "from": "...", "enc": "..."}`, `{"type": "peer_left", "device_id": "..."}`.

## 2. Основні Tauri IPC-команди (Mobile UI ↔ Rust Core, `src-tauri/src/commands.rs`)
| Команда IPC | Вхідні параметри | Вихідна структура | Призначення |
| :--- | :--- | :--- | :--- |
| `get_home_feed` | `force_refresh: bool` | `HomeFeed` | Головна стрічка та швидкі добірки |
| `search_instant` | `query: String` | `InstantSearchResponse` | Живий пошук треків/артистів |
| `set_dj_set_mode` | `enabled: bool` | `Result<(), String>` | Увімкнення/вимкнення AI DJ-режиму |
| `set_dj_set_vibe` | `vibe: String` | `Result<(), String>` | Вибір арки настрою (`energy_build`, `peak`, `chill`, `balanced`) |
| `remix_dj_queue` | — | `usize` | Перевпорядкування черги 5-факторним куратором |
| `test_transition` | `out_id, in_id` | `AutomixCuePlan` | Тестовий розрахунок та запуск AI-переходу |
| `get_play_history` | `limit: usize` | `Vec<PlayHistoryEntry>` | Локальна історія (зворотний хронологічний порядок) |
| `delete_play_history_entry` / `clear_play_history` | `id: i64` / — | `Result<(), String>` | Видалення записів історії з SQLite |
| `get_listening_stats` | `days: u32` | `ListeningStats` | Агрегована локальна аналітика прослуховувань |
| `get_connect_state` | — | `ConnectStateSnapshot` | Статус підключення до LAN / Cloud Relay |
