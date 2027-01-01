# Среда разработки RadRust VPN

Состояние на **26 декабря 2026 года**. Этот документ описывает подготовленное окружение, ежедневные команды и проверенный baseline. Контекст и инварианты продукта — в [AGENTS.md](../AGENTS.md), пользовательская документация — в [README.md](../README.md).

## Что установлено и зачем

### Windows: нативная сборка клиента и GUI

| Компонент | Версия / расположение | Назначение |
|---|---|---|
| Rust stable, GNU ABI | rustc/cargo **1.101.0** (2026-12-22), `stable-x86_64-pc-windows-gnu`, `%USERPROFILE%\.cargo\bin` | Воспроизводимый ABI существующих релизов; `build.rs` встраивает иконку через `windres` именно в GNU-сборке |
| rustfmt, clippy, rust-analyzer, rust-src, llvm-tools | компоненты установленного toolchain | Форматирование, статический анализ, IDE, исходники std, инструменты покрытия |
| WinLibs MinGW-w64 POSIX/UCRT | GCC **16.2.0**, binutils **2.47**, GDB **18.1**, `windres`, `dlltool`; user-scope WinGet | C-компилятор и линкер для `ring` и GNU-target Rust, сборка ресурса иконки, отладка |
| Git for Windows | **2.56.1.windows.2**, `C:\Program Files\Git\cmd` | Локальная история, diff, ветки, hooks |
| cargo-nextest | **0.9.154** | Быстрый параллельный запуск тестов; совместим с артефактами GNU-target |
| cargo-audit | **0.23.0** | Проверка `Cargo.lock` по базе RustSec |
| cargo-llvm-cov | **0.9.4** | Установлен и на Windows, но инструментирование проекта идёт в WSL (см. ниже) |
| Visual Studio Code | **1.151.1** | Редактор |
| PowerShell | Windows PowerShell 5.1; `CurrentUser` policy = `RemoteSigned` | Скрипты проекта; `dev.cmd` обходит политику только для дочернего процесса |

Расширения VS Code: `rust-lang.rust-analyzer 0.3.3162`, `vadimcn.vscode-lldb 1.12.3`, `tamasfe.even-better-toml 0.21.2`, `editorconfig.editorconfig 0.18.2`, `ms-vscode.powershell 2025.4.0`, `usernamehw.errorlens 3.30.0`. Старые расширения пользователя не удалялись.

В **пользовательский PATH** добавлены `%USERPROFILE%\.cargo\bin`, каталог WinLibs `mingw64\bin`, `C:\Program Files\Git\cmd` и путь nextest. Уже открытые процессы и родительский DSH не наследуют изменение автоматически: новые терминалы увидят его сами, а `scripts\dev.cmd` и `dev.ps1` добавляют пути только в собственный процесс. Перезапуск DSH/входа в Windows подхватит PATH для всех новых процессов.

### WSL Ubuntu 26.04.1 LTS: Linux-сервер и покрытие

- Rust/cargo **1.101.0** установлен внутри WSL в `~/.cargo` и `~/.rustup` (rustup обновлён до **1.29.4**), вместе с rustfmt, clippy, rust-analyzer.
- Установлены цели `x86_64-unknown-linux-gnu` и `x86_64-unknown-linux-musl`.
- Через apt установлены `musl-tools`, `pkg-config`, `gdb` 17.1; GCC 15.2 и `make` уже были.
- В WSL установлен `cargo-llvm-cov 0.9.4` и компонент `llvm-tools-preview`. Linux-дистрибутив Rust содержит `profiler_builtins`, поэтому покрытие измеряется здесь.
- WSL-сборки идут в `target-wsl/`, Windows — в `target/`; состояния сборки не смешиваются.

### Что добавлено в репозиторий

| Файл / каталог | Роль |
|---|---|
| `AGENTS.md` | Карта архитектуры, инварианты протокола/дизайна, правила релиза и безопасности для будущих кодовых агентов |
| `.cargo/config.toml` | Алиасы Cargo и локальный TMP/TEMP для сборочных скриптов |
| `scripts/dev.ps1`, `scripts/dev.cmd`, `scripts/dev.sh` | Единая обвязка: диагностика, форматирование, lint, тесты, сборка, аудит, покрытие, WSL |
| `.vscode/` | Рекомендуемые расширения, rust-analyzer/clippy, задачи и два debug-профиля CodeLLDB |
| `.editorconfig`, `.gitattributes`, `rustfmt.toml` | Единые переводы строк, отступы, форматирование и корректная обработка бинарников |
| `.gitignore` | Игнорирует `target`, `target-wsl`, локальный scratch, отчёты покрытия и приватное состояние хаба |
| `.dev-tmp/.gitkeep` | Заранее существующий каталог для TMP/TEMP сборочных скриптов; содержимое игнорируется |
| локальный Git-репозиторий | Ветка `main`, baseline исходного состояния и последующие осмысленные коммиты; remote не добавлялся |

Исходные файлы `bin/`, `dist/` и `vendor/` не заменялись результатами новых сборок. Приватный `bin/radrust-hub-state/server.json` в Git не попал.

## Ежедневные команды

Выполняйте из каталога `radrust-vpn`. Самый надёжный entrypoint в текущем окружении — `scripts\dev.cmd`: он вызывает Windows PowerShell с bypass только для этого дочернего процесса и возвращает его код выхода.

```powershell
.\scripts\dev.cmd doctor       # окружение, версии, SHA-256 Wintun
.\scripts\dev.cmd check        # cargo check --workspace --all-targets --locked
.\scripts\dev.cmd fmt          # rustfmt (меняет исходники)
.\scripts\dev.cmd fmt-check    # только проверка форматирования
.\scripts\dev.cmd lint         # clippy, все цели, предупреждения = ошибки
.\scripts\dev.cmd test         # cargo-nextest: 25 тестов на Windows
.\scripts\dev.cmd test-cargo   # классический cargo test для совместимости
.\scripts\dev.cmd verify       # fmt-check + clippy -D warnings + nextest
.\scripts\dev.cmd build        # debug-бины в target\debug
.\scripts\dev.cmd release      # release-бины в target\release + размеры/SHA-256
.\scripts\dev.cmd e2e          # реальный legacy CLI E2E (собирает target\debug\radrust-cli.exe)
.\scripts\dev.cmd doc          # локальная rustdoc-документация
.\scripts\dev.cmd audit        # RustSec-аудит зафиксированного Cargo.lock
.\scripts\dev.cmd coverage     # покрытие переносимого ядра в WSL
.\scripts\dev.cmd linux doctor # инструменты Ubuntu WSL
.\scripts\dev.cmd linux verify # fmt-check + clippy + 7 переносимых unit-тестов
.\scripts\dev.cmd linux build  # нативный release radrust-hub (GNU host)
.\scripts\dev.cmd linux build-static # статический release radrust-hub (musl)
```

`dev.ps1` можно запускать и напрямую через `powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\dev.ps1 <task>`. `dev.cmd` делает это за вас. В обычном новом терминале с обновлённым PATH работают и прямые `cargo` команды, и алиасы `.cargo/config.toml`: `cargo check-all`, `cargo fmt-check`, `cargo lint`, `cargo nt`, `cargo test-all`.

### Почему TMP/TEMP направлен в `.dev-tmp`

`ring` собирается из C через `cc-rs`/GCC. В ограниченной Windows-сессии дочерний компилятор может не получить запись в системный `%TEMP%`. `.cargo/config.toml` задаёт относительные `TMP`/`TEMP` = `.dev-tmp`, а `dev.ps1` дополнительно создаёт каталог и выставляет их в процессе. Это устраняет ошибку `Cannot create temporary file in ...Temp` без изменения системных ACL и без хранения scratch вне проекта. Cargo и rust-analyzer читают этот config автоматически.

### E2E-тест самообновления (Windows)

`tests/updater_e2e.rs` проверяет реальную транзакцию обновления: `Fake`-транспорт проходит через production `check_latest` и `download_verified_at`, затем настоящий `radrust.exe` запускается как helper (`--apply-update`) и заменяет тестовый EXE через Windows API. Покрыты успешная замена с перезапуском, откат при быстром падении новой версии, отказы валидации и таймауты. Тесты работают во временном `CARGO_TARGET_TMPDIR`, передают helper изолированный `LOCALAPPDATA` через окружение дочернего процесса, используют минимальные PE-фикстуры вместо GUI и не трогают установленный клиент или реальный `%LOCALAPPDATA%\RadRustVPN\updater`. Флаг `--no-error-dialog` у helper только заменяет модальный `MessageBoxW` на stderr для тестов; production-запуск его не передаёт.

### Кроссплатформенный Linux-клиент, helper и `.deb`

Linux-клиент и CLI собираются из WSL/Ubuntu (не смешивая target с Windows):

```bash
bash scripts/dev.sh client-lint   # clippy client/CLI/helper
bash scripts/dev.sh client-test   # lib + CLI + helper + hub_integration
# реальный TUN-тест под root (нужен /dev/net/tun):
sudo -n target-wsl/debug/build/.../src/lib test binary tun::linux::tests::linux_tun_roundtrips_ipv4_packets_and_cleans_up --ignored
# GUI + .deb (в WSL установить gcc pkg-config libx11-dev libxkbcommon-dev libxkbcommon-x11-0 libwayland-dev libgl1-mesa-dev libegl1-mesa-dev):
CARGO_TARGET_DIR=target-wsl bash scripts/package-linux.sh
```

GUI на Linux не запускает Windows self-update gate; обновление идёт через `.deb`/страницу релизов. `radrust-tun-helper` в `.deb` устанавливается root-owned с `cap_net_admin+ep`; GUI остаётся непривилегированным. На macOS helper устанавливается LaunchDaemon-плистом `packaging/macos/com.drlkmt.radrust.tun-helper.plist`; macOS-код собирается и тестируется в CI, но macOS-релизы временно не публикуются (release workflow формирует только Windows/Linux-ассеты).
### VS Code

Откройте папку `radrust-vpn` (не весь родительский workspace) как рабочую. Расширения предложит `.vscode/extensions.json`; rust-analyzer использует `clippy -D warnings`, а `rust-analyzer.exe` доступен в `.cargo\bin`. Задачи: `Terminal → Run Task… → RadRust: …` (`verify` и `test` — группы по умолчанию). Отладка: `RadRust: debug Windows GUI` (изолированный профиль `target/dev-gui-profile`, без прав администратора) и `RadRust: debug hub (loopback dev room)` на `127.0.0.1:42891` с state в `target/dev-hub-state`. Отладочные сборки могут включать тестовые хуки; релизные — нет.

### Покрытие

На Windows target `x86_64-pc-windows-gnu` не может инструментироваться: официальный stable-дистрибутив этого target не содержит `profiler_builtins`. Поэтому `coverage` прозрачно вызывает `cargo-llvm-cov` в Ubuntu WSL. Покрывается только компилируемое там переносное ядро (`--lib`), а Windows-only код, GUI, Wintun, client/server integration в него не входят. Это baseline для отслеживания динамики, а не общий процент покрытия продукта.

## Проверка подготовленной среды

Базовые результаты среды получены локально 26.12.2026 после ремонта lint-замечаний и форматирования; счётчики тестов и покрытия обновлены после добавления действий участника и диагностики.

| Проверка | Результат |
|---|---|
| `scripts\dev.cmd doctor` | все обязательные инструменты найдены; SHA-256 `bin/wintun.dll` совпал с закреплённым |
| `scripts\dev.cmd verify` на Windows | **успешно**: rustfmt-check, clippy `-D warnings` для всех целей, nextest **54/54** (49 unit + 5 integration, 6 бинарников); сюда входят 8 тестов действий участника/диагностики, 2 теста дизайн-системы, 9 тестов топологии/протокола и 10 тестов здоровья/listener |
| Классический `cargo test --workspace --all-targets --no-fail-fast` | **успешно**: 47 + 2 + 5 = **54 теста** (lib, theme_tests GUI, 5 integration) |
| `scripts\dev.cmd e2e` | **успешно**: debug CLI-хаб + два клиента, ростер, HTTP/токен, штатное отключение |
| `scripts\dev.cmd release` | **успешно** для всех трёх Windows EXE в `target\release`, включая LTO и встраивание иконки; `bin/`/`dist/` не тронуты |
| `scripts\dev.cmd linux verify` в WSL | **успешно**: fmt-check, clippy `-D warnings` переносимых целей, **31/31** Linux unit-тестов (диагностика, агрегатор/валидация/раскладка топологии, negotiated capability) |
| `scripts\dev.cmd coverage` в WSL | **успешно**: 13 тестов; **55.91% строк** переносимого ядра: diagnostics.rs **97.46%**, protocol 91.93%, util 90.32%, invite 73.40%; server/storage/tls 0% без Windows integration-теста. Прирост дал новый переносимый модуль диагностики |
| `scripts\dev.cmd linux build-static` в WSL | **успешно**: собран `target-wsl/x86_64-unknown-linux-musl/release/radrust-hub`; `file` = ELF64 static-pie linked stripped, `ldd` = statically linked, SHA-256 `d31ef20a…5a845ba`; поставленный `bin/` не заменялся |
| `scripts\dev.cmd audit` | **найдено**: 1 vulnerability и 1 unmaintained warning; разбор ниже |

### Что показал аудит зависимостей

`cargo audit` просмотрел 343 crate-зависимости из `Cargo.lock` по 1691 advisory:

1. **RUSTSEC-2026-0620 — `curve25519-dalek 4.1.3`** (pull-through `ed25519-dalek 2.2.0`), категория crypto-failure, исправлено в `>=5.1.0`. Официальный advisory: ошибка только AVX-512 backend; для версии 4.1.3 он включается лишь при сборке **nightly** на CPU с AVX-512. Наши Windows GUI/CLI и Linux hub собраны stable 1.101.0, поэтому этот backend не активируется. Практический вывод: не собирать криптоклиент nightly/`-C target-cpu=native` до обновления; в бэклоге — обновить `ed25519-dalek` до ветки на `curve25519-dalek >=5.1.0` (актуальный `ed25519-dalek 3.0.0`) и перепроверить P2P-подписи/тесты. Автоматически менять криптографическую зависимость в рамках настройки среды не стали.
2. **RUSTSEC-2026-0192 — `ttf-parser 0.25.1` помечен unmaintained**, тянется через `owned_ttf_parser → ab_glyph → epaint → egui 0.31.1`. Это предупреждение о сопровождении, не подтверждённая уязвимость; исправленной версии в текущей линии нет. Следить при обновлении egui.

Поэтому `scripts\dev.cmd audit` сейчас честно завершается кодом 1; это не ошибка установки, а известный остаточный риск. Игнорировать advisory в конфиге аудита без устранения причины не стали.

## Полезные переменные и ограничения

- `RADRUST_P2P=off` — принудительно проверить relay-ветку клиента. `RADRUST_GUI_DATA` — отдельный профиль GUI для тестовых запусков. `RADRUST_WINTUN_DLL` — осознанный override DLL. `RADRUST_WSL_DISTRO` — другое имя WSL-дистрибутива для `dev.ps1`; `RADRUST_LINUX_TARGET_DIR` — отдельный каталог Linux-сборки.
- `radrust-gui.exe`/`radrust-cli.exe` — старые имена из исторических отчётов. Актуальные цели: GUI `radrust.exe`, консоль `radrust-cli.exe`.
- Integration-тест `tests/hub_integration.rs` помечен `#![cfg(windows)]` и использует Windows-клиент; на Linux он пуст, а Cargo при `--test` дополнительно пытается собирать Windows-only бины. Поэтому Linux-обвязка запускает только переносимые unit-тесты. Расширение Linux-покрытия требует отдельного рефакторинга тестов/манифеста, а не обходного флага.
- Локальная Git-идентичность задана только в этом репозитории (`RadRust Maintainer <dev@radrust.local>`), глобальные настройки Git не менялись. Remote не настроен; при публикации добавьте свой remote и проверьте, что приватные state-файлы не попали в индекс.
- Никакие службы RadRust на VPS или Windows-адаптеры Wintun в рамках подготовки среды не изменялись. Проверялись локальные сборки/тесты, WSL и временные loopback-порты E2E.
