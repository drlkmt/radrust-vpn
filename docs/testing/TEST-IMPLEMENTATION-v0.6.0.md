# Реализация тестовой системы — волна v0.6.0 (частично)

Основание: docs/testing/TEST-RESEARCH-v0.5.5.md и v0.5.5-test-gaps.json.

## Фактически выполнено

| TR | Статус | Реализация |
|---|---|---|
| TR-015 | implemented | ports::parse_tcp_port_input — pure parser 1..65535 только ASCII цифры; GUI использует его. Тест tcp_port_input_accepts_only_decimal_range: 1/80/25565/65535/00080/00001 и invalid empty/0/000/65536/99999/100000/-1/+1/spaces/dot/letters/fullwidth. |
| TR-001 (partial) | implemented basis | Protocol framing boundary/malformed test: length0/1/MAX/MAX+1/u32MAX, truncated header/body, two sequential frames then EOF, deterministic 2000 итераций случайных байтов через serde обоих control-enums без panic. Property/fuzz полноценно не подключены. |
| TR-014 (partial) | implemented matrix | evaluate_port Cartesian matrix: 7 listener states × 6 TcpProbeOutcome =42 комбинации. Единственные positive — Open+Any и Open+Virtual; NotRun всегда Info и PortNotTested только при известном listener; ID/targets не зависят от имени; сортировка/фильтры counts проверены. |

Рефакторинг: чистая функция parse_tcp_port_input в ports.rs, GUI использует её без изменения UX/текста ошибки. Остальные production-модули не менялись.

## Проверка

- scripts\dev.cmd verify: 64/64 Windows тестов, strict rustfmt/clippy.
- scripts\dev.cmd coverage в WSL: 40/40 переносимых тестов.
- Coverage выросло: строки 72.09% → **73.44%** (3769/4799 регионов? точно lines 1001 missed); health 96.52% → 97.78%; ports 97.00% → 97.40%; protocol 93.73% → 94.75%. Branch coverage инструментом всё ещё не заполняется.

## Что из плана НЕ выполнено (deferred)

- TR-002/003 полный serde/capability matrix: только существующие базовые проверки.
- TR-009 extraction TopologyChunkAssembler и multi-chunk property: inline остаётся, не рефакторилось.
- TR-010 pure LOD filter tests, TR-011/012 every FindingCode new exhaustive table: существующие тесты сохранены, новых полных матриц нет.
- TR-004..008, TR-013 property/model кампании: не добавлены сверх существующих explicit tests.
- Пакет B: server helper extraction, report bucket time injection, chunk publication helper, расширенные QUIC integration, audit.rs extraction/model — не выполнены.
- Пакет C: headless egui, pure geometry/LOD/hitbox/port reducer, contrast composite/golden — не выполнены.
- Пакет D: mutation-style defect controls, cargo-mutants/fuzz/property harness, реальный admin Wintun/TCP — не выполнены.
- Целевые ≥90 Windows/≥55 portable не достигнуты: фактические 64/40.

Это честный снимок частично выполненного большого плана, а не завершение всех 52 TR. Следующая волна должна начинаться с TR-009 extraction, TR-016..027 server/client seams и TR-037..044 headless UI.
