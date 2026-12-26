# Проверка удаления чата — 2026-12-24

> [!NOTE]
> **Исторический этап.** Этот протокол фиксирует состояние сразу после удаления чата. Затем GUI и веб-панель получили фиолетовую тему Twitch-after-dark и новую иконку Neon Bolt, а бинарники были переименованы (`radrust.exe` теперь GUI, `radrust-cli.exe` — консоль), поэтому имена и хеши ниже уже не совпадают с текущими файлами. Функциональные результаты (протокол v2 без chat-кадров, тесты, живой P2P-прогон) остаются в силе. Актуальные артефакты — в [VERIFICATION-RENAME.md](VERIFICATION-RENAME.md).

## Что удалено

- **Нативный GUI:** вкладка «Чат», поле ввода/отправки, история сообщений, `Tab::Chat`, `chat_input` и debug-хук `RADRUST_GUI_DEBUG_CHAT`. Остались три вкладки: «Участники», «Адрес», «Детали».
- **Backend GUI:** `BackendCmd::Chat` и вызовы `ClientState::send_chat`.
- **Протокол:** `ClientControl::Chat`, `ServerControl::Chat`, константы и лимиты чата. `PROTOCOL_VERSION` поднят с 1 до **2**; сервер отвечает `this hub speaks RadRust protocol version 2`.
- **Сервер:** обработка/рассылка чата, счётчик `next_chat`, `sanitize_chat`.
- **Клиент/состояние:** `ClientCommand::Chat`, `send_chat`, `ChatView`, `Snapshot.chats`, `push_chat`, `MAX_CHAT_HISTORY`, `ClientConnection::send_chat`; ответы на `ServerControl::Chat` удалены.
- **Веб-панель:** `POST /api/chat`, пункт навигации «Чат сети», форма, поле `messages`, JS `renderChat`/`updateComposer`-чат и chat CSS. Тексты без Wintun больше не упоминают чат.
- **Тесты/скрипты:** интеграционный тест переименован в `registration_authentication_and_roster`, chat-ассерты удалены; из `scripts/e2e.ps1` удалены `/api/chat` проверки.
- **Документация:** актуальный README и ARCHITECTURE описывают продукт без чата. Старые отчёты проверки и скриншоты с чатом сохранены только как исторические с явными предупреждениями в `docs/screenshots/historical/`.

## Проверка

- `cargo check --all-targets`: без warning-ов и ошибок.
- `cargo test`: **11 unit + 4 integration passed**. Интеграционный тест ростера больше не использует chat API.
- **Живой прогон нового Windows-хаба и двух GUI:** комната `NoChat-Room`, адреса `10.66.0.1` и `10.66.0.2`, оба клиента получили `[p2p] direct link ready`, в GUI только три вкладки, RTT `1 мс`, зелёные полоски и график. Скриншот: [gui-latency.png](screenshots/gui-latency.png).
- **Релизный GUI** отдельно запущен с сохранённой комнатой: окно работает, warning-текст обновлён на «доступны участники без IP-трафика».
- **Обновлённый Linux ELF** (`CF8C5981…0EF904`) скопирован в WSL Ubuntu, запущен, создал state и принял Windows CLI нового релиза: `connected as WinNoChat (10.66.0.1/16)`, протокол v2. Старый клиент v1 был бы отклонён как несовместимый.
- Статическая проверка исходников и web-ассетов: активных chat-символов, endpoint-ов или UI-элементов не осталось (кроме поясняющих комментариев/исторических документов).
- `SHA256SUMS.txt` обновлён; SHA-256 проверены для всех файлов.

## Артефакты на момент проверки удаления чата (до смены темы)

| Файл | Размер | SHA-256 |
|---|---:|---|
| `bin/radrust-gui.exe` | 6 301 184 | `650853E2F618F74C6A6EF24419F8CBBA025ABFAA1115A076960F72C61FDBAB31` |
| `bin/radrust-hub.exe` | 2 480 128 | `5A2F7E04D33DE0EA36FCF9672CDE6930AA5ADDB17A886AE13739877EC52E4081` |
| `bin/radrust.exe` | 3 411 456 | `63FDF7AEB10034A7262620B30759487BD2049FA40CC82C3196F02F267C38F790` |
| `bin/linux-x64/radrust-hub` | 2 966 720 | `CF8C5981C123415A529D6511751A32097296E7A1CD91AA40CA459EDAFE0EF904` |

## Границы проверки

Проверка удаления чата не повторяла полный публичный Wintun/TCP-прогон: изменения касаются только удалённых chat-частей и номера протокола; P2P/relay/RTT и Wintun-код не менялись. WSL-проверка обновлённого ELF ограничена подключением и ростером/протоколом v2. Прежние публичные проверки Wintun остаются в [VERIFICATION-VPS-2026-12-24.md](VERIFICATION-VPS-2026-12-24.md) как исторические.
