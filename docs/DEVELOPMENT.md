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
.\scripts\dev.cmd test         # cargo-nextest по всем целям Windows
.\scripts\dev.cmd test-cargo   # классический cargo test для совместимости
.\scripts\dev.cmd verify       # fmt-check + clippy -D warnings + nextest
.\scripts\dev.cmd build        # debug-бины в target\debug
.\scripts\dev.cmd release      # release-бины в target\release + размеры/SHA-256
.\scripts\dev.cmd e2e          # реальный legacy CLI E2E (собирает target\debug\radrust-cli.exe)
.\scripts\dev.cmd doc          # локальная rustdoc-документация
.\scripts\dev.cmd audit        # RustSec-аудит зафиксированного Cargo.lock
.\scripts\dev.cmd coverage     # покрытие переносимого ядра в WSL
.\scripts\dev.cmd linux doctor # инструменты Ubuntu WSL
.\scripts\dev.cmd linux verify # fmt-check + clippy + переносимые unit-тесты хаба
.\scripts\dev.cmd linux build  # нативный release radrust-hub (GNU host)
.\scripts\dev.cmd linux build-static # статический release radrust-hub (musl)
.\scripts\dev.cmd linux client-lint # clippy Linux client/CLI/helper
.\scripts\dev.cmd linux client-test # Linux client/CLI/helper + hub_integration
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
# реальный TUN-тест под root (нужен /dev/net/tun; CI Linux client делает это автоматически):
# найти lib test binary из `cargo test --no-default-features --features client,tun-helper --lib --no-run --message-format=json`
# и запустить его под sudo с `tun::linux::tests::linux_tun_roundtrips_ipv4_packets_and_cleans_up --ignored --nocapture`
# GUI + .deb (в WSL установить gcc pkg-config libx11-dev libxkbcommon-dev libxkbcommon-x11-0 libwayland-dev libgl1-mesa-dev libegl1-mesa-dev):
CARGO_TARGET_DIR=target-wsl bash scripts/package-linux.sh
```

GUI на Linux не запускает Windows self-update gate; обновление идёт через `.deb`/страницу релизов. `radrust-tun-helper` в `.deb` устанавливается root-owned с `cap_net_admin+ep`; GUI остаётся непривилегированным. На macOS helper устанавливается LaunchDaemon-плистом `packaging/macos/com.drlkmt.radrust.tun-helper.plist`; macOS-код собирается и тестируется в CI, но macOS-релизы временно не публикуются (release workflow формирует только Windows/Linux-ассеты).

### VS Code

Откройте папку `radrust-vpn` (не весь родительский workspace) как рабочую. Расширения предложит `.vscode/extensions.json`; rust-analyzer использует `clippy -D warnings`, а `rust-analyzer.exe` доступен в `.cargo\bin`. Задачи: `Terminal → Run Task… → RadRust: …` (`verify` и `test` — группы по умолчанию). Отладка: `RadRust: debug Windows GUI` (изолированный профиль `target/dev-gui-profile`, без прав администратора) и `RadRust: debug hub (loopback dev room)` на `127.0.0.1:42891` с state в `target/dev-hub-state`. Отладочные сборки могут включать тестовые хуки; релизные — нет.

### Покрытие

На Windows target `x86_64-pc-windows-gnu` не может инструментироваться: официальный stable-дистрибутив этого target не содержит `profiler_builtins`. Поэтому `coverage` прозрачно вызывает `cargo-llvm-cov` в Ubuntu WSL. Покрывается только компилируемое там переносное ядро (`--lib`), а Windows-only код, GUI, Wintun, client/server integration в него не входят. Это baseline для отслеживания динамики, а не общий процент покрытия продукта.

## Проверка подготовленной среды

Состояние на 01.01.2027 (после кроссплатформенных изменений и design revision 2). Полный и актуальный прогон выполняют GitHub Actions; локальные счётчики зависят от ОС и набора фич.

| Проверка | Результат |
|---|---|
| `scripts\dev.cmd doctor` | все обязательные инструменты найдены; SHA-256 `bin/wintun.dll` совпал с закреплённым |
| Windows `scripts\dev.cmd verify` / CI `windows-gnu` | **успешно**: rustfmt-check, clippy `-D warnings` по всем целям, `cargo test --workspace --all-targets`, release build; в PR #31/#32/#33 Windows CI зелёный (локально до ограничений политики запуска `cargo.exe` в текущей Windows-сессии проходили nextest-тесты) |
| `scripts\dev.cmd e2e` | **успешно**: debug CLI-хаб + два клиента, ростер, HTTP/токен, штатное отключение |
| `scripts\dev.cmd release` | Собирает Windows EXE в `target\release`; поставленные `bin/`/`dist/` не заменяются |
| Linux hub (`scripts\dev.cmd linux verify`) | **успешно** в CI/WSL: fmt-check, clippy `-D warnings` хаба, **40/40** переносимых unit-тестов, статический musl-хаб (`statically linked`) |
| Linux client/GUI/package (CI `linux-client`) | **успешно**: clippy/тесты client+helper (57 + 1 ignored), GUI (58 lib + 14 GUI), hub_integration (5/5), сборка/установка `.deb`, `cap_net_admin`, `radrust-cli doctor`, Xvfb GUI smoke; реальный TUN-тест под root |
| macOS (`macOS build (not released)`) | **успешно** на PR #31/#32: clippy, тесты GUI/клиента/helper, release-сборка и hub; релизные ассеты macOS временно не публикуются |
| `scripts\dev.cmd audit` | **0 уязвимостей, 2 unmaintained-предупреждения**: `ttf-parser 0.25.1` (RUSTSEC-2026-0192) и `paste 1.0.15` (RUSTSEC-2024-0436); RUSTSEC-2026-0620 для `curve25519-dalek` закрыт обновлением до `ed25519-dalek 3.0.0`/`curve25519-dalek 5.1.1`; разбор ниже |

### Что показал аудит зависимостей

`cargo audit 0.23.0` по `Cargo.lock` просмотрел 421 crate-зависимость по 1728 advisory: **0 уязвимостей**, два предупреждения `unmaintained`:

1. **RUSTSEC-2026-0620 — закрыт.** `ed25519-dalek` обновлён 2.2.0 → 3.0.0, `curve25519-dalek` 4.1.3 → 5.1.1 (исправлено в `>=5.1.0`). Генерация P2P-ключа переведена на `OsRng` + `SigningKey::from_bytes`; Ed25519-подписи и протокол v2 не менялись. P2P regression-тест и клиентские тесты проходят.
2. **RUSTSEC-2026-0192 — `ttf-parser 0.25.1` помечен unmaintained**, тянется через `owned_ttf_parser → ab_glyph → epaint → egui 0.31.1`. Это предупреждение о сопровождении, не подтверждённая уязвимость. По данным crates.io `egui`/`eframe 0.38.1` перешли на `font-types`/`egui_system_font_provider` и не тянут `ttf-parser`, но обновление GUI с 0.31.1 затрагивает design-locked файлы и требует отдельной согласованной визуальной регрессии и обновления lock.
3. **RUSTSEC-2024-0436 — `paste 1.0.15` помечен unmaintained** (нет поддерживаемой замены), присутствует в `Cargo.lock` через `metal → wgpu-hal → wgpu/egui-wgpu → eframe 0.31.1`. На Linux-сборках эта macOS-цепочка не компилируется, но `cargo audit` проверяет lockfile целиком. Уйдёт при отдельном обновлении egui/eframe (0.38.1 уже не использует `ttf-parser`; проверить `wgpu`/`metal` при миграции).

Поэтому `scripts\dev.cmd audit` сейчас честно завершается кодом 1 из-за двух `unmaintained`-предупреждений; это не ошибка установки, а известный остаточный долг. Игнорировать advisory в конфиге аудита без устранения причины не стали.

## Полезные переменные и ограничения

- `RADRUST_P2P=off` — принудительно проверить relay-ветку клиента. `RADRUST_GUI_DATA` — отдельный профиль GUI для тестовых запусков. `RADRUST_WINTUN_DLL` — осознанный override DLL. `RADRUST_WSL_DISTRO` — другое имя WSL-дистрибутива для `dev.ps1`; `RADRUST_LINUX_TARGET_DIR` — отдельный каталог Linux-сборки.
- `radrust-gui.exe`/`radrust-cli.exe` — старые имена из исторических отчётов. Актуальные цели: GUI `radrust.exe`, консоль `radrust-cli.exe`.
- Integration-тест `tests/hub_integration.rs` имеет `cfg(any(windows, unix))` и запускается в Windows и Linux client job; сборка Linux-хаба по-прежнему идёт с `--no-default-features --features hub --lib --bin radrust-hub`, без клиентских бинов. GUI-тесты Linux — `cargo test --no-default-features --features gui,tun-helper --lib --bin radrust`.
- Репозиторий привязан к `https://github.com/drlkmt/radrust-vpn.git`; `main` защищён обязательными checks и изменения идут через PR. Приватные state-файлы (`server.json`, профили, runtime) не должны попадать в индекс.
- Никакие службы RadRust на VPS или Windows-адаптеры Wintun в рамках подготовки среды не изменялись. Проверялись локальные сборки/тесты, WSL и временные loopback-порты E2E.
