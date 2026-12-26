# Переименование бинарников — 2026-12-24

> [!NOTE]
> **Исторический этап.** После переименования навигация GUI была переработана в раскрываемый список комнат, поэтому размер и SHA-256 `bin/radrust.exe` изменились. Имена и остальные бинарники остаются актуальными; текущие артефакты и проверки — в [VERIFICATION-ROOMS-ACCORDION.md](VERIFICATION-ROOMS-ACCORDION.md).

## Новые имена

| Роль | Было | Стало |
|---|---|---|
| Нативный оконный GUI (Twitch-after-dark, иконка Neon Bolt, многокомнатный клиент по адресу) | `radrust-gui.exe` | **`radrust.exe`** |
| Консольный клиент + локальная веб-панель + legacy `server/status/doctor` | `radrust.exe` | **`radrust-cli.exe`** |
| CLI-сервер комнаты | `radrust-hub.exe` | `radrust-hub.exe` — без изменений |
| Linux-сервер | `bin/linux-x64/radrust-hub` | без изменений |

Раньше короткое имя `radrust.exe` принадлежало консольно-веб-инструменту, а GUI назывался `radrust-gui.exe`. Теперь короткое и самое заметное имя `radrust.exe` носит основной нативный клиент, а консольный вариант явно помечен суффиксом `-cli`.

## Что изменено в проекте

- `Cargo.toml`: цель `src/main.rs` переименована в `radrust-cli`, цель `src/bin/radrust-gui.rs` — в `radrust`. Исходные файлы и общий crate `radrust` не переименовывались.
- `build.rs`: ресурс иконки теперь линкуется через `cargo:rustc-link-arg-bin=radrust=…`, то есть в новый `radrust.exe` (GUI). В консольный `radrust-cli.exe` ресурс иконки не добавляется.
- `src/main.rs`: Clap `name = "radrust-cli"`; справка теперь показывает `Usage: radrust-cli.exe <COMMAND>`, а `--version` — `radrust-cli 0.1.0`. Сообщение об отсутствии Wintun ссылается на `radrust-cli.exe`.
- `src/tun.rs`: сообщение о `wintun.dll` рядом с консольным EXE обновлено на `radrust-cli.exe`.
- README, ARCHITECTURE, COMPATIBILITY, отчёт по теме и скрипты/примеры команд используют новые имена. Исторический отчёт [VERIFICATION-CHAT-REMOVAL.md](VERIFICATION-CHAT-REMOVAL.md) сохраняет старые артефакты как летопись этапа и явно это оговаривает.
- Из `bin/` удалён старый `radrust-gui.exe`, чтобы не оставить две копии GUI под разными именами.

Протокол, сетевой код, порт, палитра, иконка и логика не менялись — это переименование целей сборки и исполняемых файлов.

## Фактическая проверка

1. `cargo build --release --bins` завершилась успешно. В `target\release` появились ровно три Windows-бинарника:

   ```text
   radrust.exe       6 382 592 байт   — GUI
   radrust-cli.exe   3 411 456 байт   — консоль + веб
   radrust-hub.exe   2 480 128 байт   — сервер
   ```

   `radrust_icon.o` (63 734 байта) собран `build.rs` и слинкован с целью `radrust`.

2. **Консоль:** `bin\radrust-cli.exe --help` печатает `Usage: radrust-cli.exe <COMMAND>` и команды `server`, `up`, `status`, `doctor`, `help`; `bin\radrust-cli.exe --version` → `radrust-cli 0.1.0`.

3. **Сквозной e2e:** `scripts\e2e.ps1 -Exe bin\radrust-cli.exe` полностью прошёл: запуск хаба и двух клиентов, подключение `10.66.0.1`/`10.66.0.2`, ростер, веб-HTML/CSS/logo, токен-защита, `status`, корректное отключение. Веб-панель по-прежнему открывается у `radrust-cli.exe up`.

4. **Новый GUI `radrust.exe`:** запущен из `bin\radrust.exe` с чистым профилем. `ProcessName=radrust`, окно `RadRust VPN` создано, `Responding=True`; stderr backend подтвердил `exe=Some("…\bin\radrust.exe")`. Тема и иконка отображаются как в предыдущем релизе.

5. **Иконка в переименованном EXE:** `Icon.ExtractAssociatedIcon(bin\radrust.exe)` вернул 32×32. Пиксель в центре — белый `(255,255,255)` (молния), на фиолетовом поле у края — `(173,100,252)` (градиент Neon Bolt). `WM_GETICON` окна: `small=3672113`, `big=119343217` — обе runtime-иконки ненулевые.

6. **Тесты:** `cargo test -- --test-threads=1` — **11 unit + 4 integration passed**. Компиляция release без ошибок и warning-ов.

7. `SHA256SUMS.txt` обновлён под новые имена и сверен со всеми пятью файлами. В `bin\` больше нет `radrust-gui.exe`.

## Актуальные артефакты

| Файл | Размер | SHA-256 |
|---|---:|---|
| [`bin/radrust.exe`](../bin/radrust.exe) — нативный GUI | 6 382 592 | `48602192B70165FA4E4F9FF5F28240F607EDC2428FD5AE8261E1735997E933B5` |
| [`bin/radrust-cli.exe`](../bin/radrust-cli.exe) — консоль + веб-панель | 3 411 456 | `438375F07AFF2825DBDAA561C3556BD93D6897663EFFED1AA007480E92FC5E7B` |
| [`bin/radrust-hub.exe`](../bin/radrust-hub.exe) — Windows-сервер | 2 480 128 | `11CA256E700EA580CF9EFA730A7793A2F858E520969F1B73AD4EB3933D168BD5` |
| [`bin/linux-x64/radrust-hub`](../bin/linux-x64/radrust-hub) — Linux-сервер | 2 966 720 | `6DA36857E5E75BFC5EDE61809BD05F387ED4E17C91FC59C15EF9C83C5A6B6FD5` |
| [`bin/wintun.dll`](../bin/wintun.dll) | 427 552 | `E5DA8447DC2C320EDC0FC52FA01885C103DE8C118481F683643CACC3220DAFCE` |

Linux-бинарник не пересобирался: его Cargo-цель `radrust-hub` и исходники серверного ядра не менялись, файл остался тем же (`6DA36857…`).

## Что учесть пользователям и скриптам

- Запускать оконный VPN теперь нужно как **`radrust.exe`** (от администратора — для Wintun).
- Все прежние консольные команды, которые вызывали `radrust.exe up/server/status/doctor`, теперь вызываются через **`radrust-cli.exe`**.
- Если в старой папке остался прежний `radrust-gui.exe` или старый `radrust.exe` (консольный), его следует заменить файлами из актуального `bin/`: иначе легко перепутать роли. В текущей поставке старый `radrust-gui.exe` удалён.
- `radrust-hub.exe` и Linux-хаб называются и работают по-прежнему; новый GUI `radrust.exe` подключается к ним без изменений (протокол v2).
