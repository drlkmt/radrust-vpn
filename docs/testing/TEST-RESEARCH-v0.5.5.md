# Исследование тестируемости и покрытия RadRust VPN v0.5.5

**Дата:** 28 декабря 2026. **Baseline:** main 3671f7562144b00923a6083e545b4194539cb82f, tag v0.5.5. **Режим:** только исследование и проектирование тестов; production-код, существующие тесты, зависимости и конфигурация не изменялись. **Реестр кандидатов:** [v0.5.5-test-gaps.json](v0.5.5-test-gaps.json) — 52 кандидата: 31 P0, 19 P1, 2 P2.

## 1. Главные выводы

1. Чистые переносимые модули покрыты строками хорошо: diagnostics 97.46%, ports 97.00%, topology 96.65%, health 96.52%, protocol 93.73%, util 90.32%, invite 73.40%. Это сильная основа, но line coverage не равно обнаружению ошибок: mutation/fuzz/branch-покрытие не измерялись, а важные ветви Windows-only кода вообще вне инструментария.
2. Общий измеренный показатель — **72.09% строк (3626 всего, 1012 missed)** и 62.76% функций. Он относится только к переносимым lib-тестам WSL. В него как 0% входят server/storage/tls, поскольку они тестируются главным образом Windows-only integration; нельзя читать 72% как покрытие продукта.
3. Совсем не имеют автоматического UI-покрытия: gui_backend.rs, radrust-gui.rs, topology_view.rs (кроме палитры theme_tests), main.rs, tun.rs, web.rs, бинарники, web JS/CSS/HTML. 5 QUIC integration и e2e проверяют важные real-world сценарии, но выполняют малую долю обработчиков ошибок и ветвей.
4. Наибольший риск пропустить ошибку: async lifecycle/гонки клиента (RTT timeout, reconnect, диагностика/аудит, отмена), серверные negative paths/backpressure/chunk multi-transfer/PortCheck auth, Windows FFI cleanup, все взаимодействия GUI/клавиатуры/DPI/visual regression, CLI/web parsing/auth. Туда должна идти основная часть будущих тестов и минимальных test seams.
5. Документация DEVELOPMENT устарела: там ещё 54 Windows/13 WSL тестов и coverage 55.91%. Фактически 61 Windows и 37 переносимых; актуальные числа зафиксированы здесь.

## 2. Измеренное покрытие

Команда scripts\dev.cmd coverage (WSL cargo-llvm-cov, только --lib) прошла: 37/37. Инструмент показывает Regions/Functions/Lines; Branches для Rust не заполнены (0/0), поэтому **branch coverage = не измерено**, а не 0%.

| Файл | Regions | Missed regions | Regions % | Functions (missed) | Lines (missed) | Lines % |
|---|---:|---:|---:|---:|---:|---:|
| diagnostics.rs | 538 | 12 | 97.77% | 32 (2) | 394 (10) | 97.46% |
| health.rs | 1157 | 81 | 93.00% | 72 (1) | 891 (31) | 96.52% |
| invite.rs | 119 | 40 | 66.39% | 12 (6) | 94 (25) | 73.40% |
| ports.rs | 310 | 6 | 98.06% | 19 (1) | 200 (6) | 97.00% |
| protocol.rs | 513 | 32 | 93.76% | 19 (1) | 383 (24) | 93.73% |
| server.rs | 762 | 762 | 0% | 82 (82) | 747 (747) | 0% |
| storage.rs | 67 | 67 | 0% | 15 (15) | 47 (47) | 0% |
| tls.rs | 95 | 95 | 0% | 11 (11) | 92 (92) | 0% |
| topology.rs | 969 | 26 | 97.32% | 62 (3) | 716 (24) | 96.65% |
| util.rs | 85 | 7 | 91.76% | 9 (2) | 62 (6) | 90.32% |
| TOTAL | 4615 | 1128 | 75.56% | 333 (124) | 3626 (1012) | 72.09% |

**Границы измерения.** Windows x64 GNU не инструментировался. WSL llvm-cov не запускает client/state/gui_backend/tun/wintun/GUI/web/bin, examples/build.rs не входят. Нет данных о строковом покрытии серверных обработчиков, даже косвенно исполняемых Windows integration. Низкий invite.rs объясним ветвями legacy/tamper/format errors; оставшиеся линии protocol/topology/health надо разобрать по lcov перед назначением unit-тестов, а не просто добивать процент.

**Инструменты:** cargo-nextest и cargo-llvm-cov есть; cargo-mutants, cargo-fuzz, cargo-tarpaulin отсутствуют. Node v26.15.1 есть; браузерная автоматизация не проверялась. Miri/loom/TSan не проверялись. Ничего не устанавливалось.

## 3. Инвентаризация тестов

Фактический Windows список: **61** = client 8, diagnostics 6, health 8, invite 1, ports 4, protocol 6, state 3, topology 11, util 2, wintun_embedded 5, theme_tests 2, QUIC integration 5. Переносимых WSL — 37. Источник истины — вывод cargo test/nextest, а не regex по атрибутам (часть тестов подключается include/cfg).

| Модуль | Размер файла с тестами | Прямые тесты | Риск |
|---|---:|---:|---|
| client.rs | 2370 строк | 8 pure retry/address/reply; transport косвенно | критичный async |
| server.rs | 1023 строки | 0 unit; только 5 Windows QUIC integration; WSL coverage 0 | критичный |
| state.rs | 977 строк | 3: typed commands/RTT/диагностика/cleanup | высокий |
| topology.rs | 984 строки | 11 сильных pure | средний остаток |
| health.rs | 1088 строк | 8 табличных; GUI presentation/port lifecycle вне | средний |
| ports.rs | 434 строки | 4 (2 Windows): pure/registry + реальный listener | средний FFI cleanup |
| protocol.rs | 672 строки | 6 roundtrip/capability/chunk size; malformed мало | высокий parser/error |
| diagnostics.rs | 618 строк | 6 parser/rate/aggregator | низкий-средний |
| gui_backend.rs | 719 строк | 0; косвенно runtime | критичный actor |
| radrust-gui/topology_view/theme | 2833+~1000+282 | только theme_tests 2 | очень высокий UI |
| main.rs/web.rs | 559+293 | CLU e2e legacy, web частично; unit0 | высокий |
| tun.rs/wintun_embedded.rs | 516+626 | только embedded DLL/hash/ACL/materialize 5; FFI Wintun не исполняется | очень высокий |
| storage.rs/tls.rs/invite.rs | ~343 production | invite1; storage/tls 0, часть покрыта QUIC happy path | высокий negative/fault |
| web HTML/CSS/JS | ~935 строк | браузерных нет | средний-высокий |

## 4. Качество существующих тестов

**Сильно:** табличные health проверяют конкретные severity/коды/пороги; topology — spoof/duplicate/regressing, freshness, route-specific RTT, counts, layout253; ports реально открывает TcpListener и проверяет GetExtendedTcpTable; protocol — старый RegisterOk и предельный base64 chunk; integration реально поднимает QUIC/TLS, auth/roster, relay spoof/capacity; theme_tests — контраст/семантику токенов.

**Слепые зоны.** Большинство тестов — happy path и отдельные границы, но не систематически каждая error-ветвь: malformed frame lengths, EOF/partial read, write/flush fail, channel closed/full, timeout/cancel во всех await, poisoned mutex. Health использует готовые samples; уже был разрыв producer→wire→aggregator→health. UI assertions почти отсутствуют; реальные скриншоты снимались вручную/хуками и не регрессионные тесты, а pixel snapshot не проверит действие кнопки. Server/storage/tls coverage0 не значит «не тестируются»: integration их исполняет, но нет измерения и прямых unit на редкие ветви. Sleep/loopback потенциально flaky; нет mutation/fuzz/property/branch. RADRUST_GUI_DEBUG_* — инструмент ручного QA, не база production-тестов; нужны нормальные внутренние конструкторы/seams.

## 5. UI-матрица

| Экран/элемент | Что проверять | Сейчас | Кандидаты |
|---|---|---|---|
| Title bar/minimize/close/drag | normal/minimized/restored/DPI/resize | ручной запуск | TR-045/046 |
| Меню Система/Сеть/Справка | открытие/пункты/disabled/close | theme only | TR-037/039 |
| Карточка пользователя и счётчики | 0/1/N комнат, online/offline/error | нет | TR-037/038 |
| Список комнат, пустое, добавить | collapsed/expanded/starting/reconnecting/error/offline | e2e backend, не GUI | TR-038 |
| Комната: header/•••/ПКМ | enter/leave/cancel/retry/info/copy/forget/topology disabled | нет UI-теста | TR-038 |
| Add/Settings/About/License/Forget/RoomInfo | parsing/error/accept/cancel/focus/Esc/long text/scroll | нет | TR-039 |
| Строка участника | copy850+fade120, RTT/sparkline, route, !, оба diagnostic kinds | нет | TR-038 |
| ПКМ участника и diagnostic strips | running/passed/partial/failed/cancelled/timeout/dismiss/progress | backend частично e2e | TR-025/038 |
| Topology header/back/motion/fit/problems | paused/reduced motion/auto-fit/zoom/pan/stale/fallback/error | ручной QA | TR-040/041 |
| Граф hub/self/peer/edge/particles/badges | 0/1/2/40/80/253, все EdgeState/severity, focus/hover | ручной малый граф v0.5.2 | TR-010/040/041 |
| Health panel | filters/counts/scroll/long cards/tooltips/click→node/edge | ручной скриншот | TR-042 |
| Inspector summary/node/edge/evidence | all states/empty/hover override/pin/clear | ручной скриншот v0.4 | TR-041/042 |
| Active audit | queued/running4/progress/Стоп/stopping/done/error/retry | ручной один прогон без asserts | TR-026/044 |
| TCP port input/button/results | invalid/pending/Unknown/late/in TTL/after TTL/TCP outcomes/No Wintun | unit движка, GUI нет | TR-015/043 |
| Toast/copy feedback | success/error/info/expiry/replaced | нет | TR-038 |
| Web HTML/CSS/JS | statuses/copy/errors/empty/mobile/XSS/console | нет | TR-036 |

**Тестируемость UI.** RadRustApp::new жёстко создаёт реальный GuiBackend; UI рисуется вручную через Painter/Rect/Id. Для будущего плана нужны: (a) конструктор с fake backend/моделью/часами; (b) чистые функции геометрии/LOD/layout карточек/port probe state; (c) headless egui Context::run с RawInput и стабильным временем; (d) semantic assertions по состоянию/отправленным командам + golden PNG на фиксированном DPI/шрифтах; (e) отдельные реальные smoke-тесты. Pixel diff не заменяет interaction/oracle.

## 6. Каталог кандидатов

Полные входы/oracles/needed seams — в [JSON](v0.5.5-test-gaps.json).

- **P0 pure modules (TR-001..014):** malformed framing/property/fuzz, полный serde-контракт и capability matrix, границы freshness/metrics, model-based edge states, property loss/registry, каждая health-ветвь и evaluate_port matrix, вынос и проверка chunk assembler. Дешёвые быстрые тесты с максимальной отдачей — делать первыми.
- **P0 server integration (TR-016..021):** auth rejection matrix, relay spoof/malformed packets, watcher lifecycle/rate limits, multi-chunk/mixed viewers/slow queue, end-to-end adversarial PortCheck, timeout/cancel/backpressure. Нужны тестовые seams вокруг handler state/writer без ослабления auth.
- **P0 client/state (TR-024..027):** producer→wire→aggregator RTT model; диагностика progress/timeouts/cancel/counters; Audit FSM generation/stop/backend errors; reconnect cleanup. Вынести pure state machines, управляемые часы/transport boundary.
- **P0 admin/external (TR-034,052):** реальный Wintun data-plane/TCP ports/firewall/NAT — отдельная администраторская матрица, не CI-мок.
- **P1 UI (TR-015,037..045):** headless fake backend/render harness и parsers, затем все экраны/топология/health/port transitions, keyboard/pointer, visual contrast/DPI/goldens.
- **P1 quality infrastructure (TR-047..051):** proptest/fuzz, mutation testing pure modules, coverage изменённых строк/ветвей, детерминированный multi-client loopback. cargo-mutants/fuzz отсутствуют; установка/dev-dependencies — только в будущем плане реализации.
- **P2 редкие/средовые (TR-022,033,046):** shutdown stress, netsh mock/admin, window lifecycle/DPI.

## 7. Предлагаемая целевая модель качества

1. **PR-fast:** pure unit/property/golden + headless UI semantic + QUIC loopback matrix; без sleep/admin/Wintun. Coverage gates на изменённые строки/ветви, запрет новых непокрытых error paths.
2. **Nightly/stress:** fuzz seeds, mutation campaign, concurrency stress, повторяемость integration N раз, большие графы/chunks.
3. **Admin/manual acceptance:** Wintun/TCP/firewall/NAT/antivirus/sleep; фиксировать ОС, сеть, шаги, ожидание/факт.
4. **Метрики:** 100% публичных требований/состояний имеют oracle; branch/mutation score критичных модулей (цели после первого mutation baseline, например ≥80–90% kill для health/topology/ports/protocol); 0 выживших мутантов без объяснения; все FindingCode/edge state/UI element имеют положительный и отрицательный тест; flaky rate стремится к0.
5. **Про 100% ошибок:** недостижимо как формальная гарантия. Максимальное приближение — требовательные oracle, классы/границы, property/fuzz/model-based, fault injection, mutation score, integration/UI и явная residual risk matrix.

## 8. Следующий план реализации (не выполнен здесь)

1. Утвердить P0/метрики, выбрать dev dependencies/инструменты с учётом offline/CI.
2. Пакет A: pure modules + вынос chunk assembler/port parser/LOD filter/audit FSM, тесты TR-001..015,024..026.
3. Пакет B: серверные integration/fault seams TR-016..022,027..030.
4. Пакет C: headless egui harness, fake backend/clock, UI semantics/golden TR-015,037..046.
5. Пакет D: fuzz/mutation/coverage gates, loopback multi-client; отдельно admin matrix TR-034/052.
6. После пакетов переснимать coverage+mutation и фиксировать прирост, не число тестов.

## 9. Ограничения исследования

Проведены существующий coverage-прогон, инвентаризация тестов/инструментов, статический риск-анализ и проектирование кандидатов. Не проводились mutation/fuzz-кампании, Windows instrumentation, браузерная автоматизация, реальный Wintun/TCP или нагрузочный прогон сотен процессов. Исходники и тесты не изменялись; новые файлы — только отчёты docs/testing.
