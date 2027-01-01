# Выпуск релиза RadRust VPN

Публичные релизы собираются и публикуются GitHub Actions из коммита, отмеченного аннотированным тегом. Локальные файлы в `bin/` и `dist/` — удобные снимки для разработки и прямой раздачи; источником истины для скачивания на GitHub является конкретный успешный запуск [Release workflow](../.github/workflows/release.yml).

## Схема

- `.github/workflows/ci.yml` запускается на push/pull request в `main`: Windows GNU (fmt, clippy `-D warnings`, тесты, release-сборка), Linux musl (переносимое ядро и статический хаб), Linux client (CLI/helper/GUI, тесты, сборка и smoke-проверка `.deb`) и macOS (хаб + сборка/тесты GUI и helper).
- `.github/workflows/release.yml` запускается только тегом `v*.*.*`: проверяет соответствие версии `Cargo.toml`, наличие заметок и то, что тег указывает на текущий `main`; повторяет проверки, собирает версионированные ассеты, создаёт draft, считает SHA-256 и только затем публикует релиз.
- Workflow использует только штатный эфемерный `GITHUB_TOKEN`. Долгоживущие PAT, SSH-ключи и пароли в репозиторий, Secrets или workflow не добавляются.

## Чек-лист нового релиза

1. Убедиться, что `main` зелёный в CI, рабочее дерево чистое.
2. Обновить SemVer в `Cargo.toml`; выполнить `cargo check --locked`, чтобы корневая версия обновилась в `Cargo.lock`, и прогнать `scripts\dev.cmd verify`.
3. Добавить `docs/releases/v<version>.md` и запись в `CHANGELOG.md`. Для prerelease используйте суффикс, например `v0.2.0-rc.1`; он будет опубликован как prerelease.
4. При необходимости осознанно обновить локальные `bin/`, `dist/` и их `SHA256SUMS.txt`. Не коммитить временные файлы, `.e2e`, `.dev-tmp`, `target*`, state или приватные инвентари.
5. Закоммитить изменения и отправить в `main`; дождаться зелёного CI именно на этом коммите.
6. Создать аннотированный тег и отправить **только тег**:

```powershell
git tag -a v0.2.0 -m "RadRust VPN v0.2.0"
git push origin v0.2.0
```

7. Наблюдать workflow `Release`. До завершения `publish` релиз остаётся draft; при падении сборки опубликованного релиза нет. Повторный запуск job может дозагрузить draft. Опубликованный релиз автоматически не перезаписывается.
8. Проверить страницу GitHub Releases, скачать ассеты, сверить `SHA256SUMS-v<version>.txt`. Для Linux: `file radrust-hub-v<version>-linux-x64` и `ldd` должны подтверждать статический ELF. Windows GUI можно запустить с изолированным `RADRUST_GUI_DATA`; для реального IP-трафика нужны права администратора. Для Linux: установить `.deb`, проверить `radrust-cli doctor` (helper с `cap_net_admin`) и отсутствие root-запуска GUI.

## Состав ассетов

- `radrust-v<version>-windows-x64.exe` — GUI;
- `radrust-cli-v<version>-windows-x64.exe` — консольный клиент;
- `radrust-hub-v<version>-windows-x64.exe` — Windows-хаб;
- `radrust-hub-v<version>-linux-x64` и `.tar.gz` — статический Linux-хаб (Linux и macOS);
- `radrust-vpn-v<version>-linux-x64.deb` — Linux GUI + CLI + helper с postinst `cap_net_admin`;
- `radrust-vpn-v<version>-linux-x64.tar.gz` — переносимый Linux-набор (GUI, CLI, helper, desktop entry, README);
- `radrust-hub-v<version>-macos-universal` и `.tar.gz` — универсальный macOS-хаб;
- `SHA256SUMS-v<version>.txt` — контрольные суммы, сгенерированные в publish-job.

## Откат и горячие исправления

- Если тег не прошёл `prepare` или сборка упала до публикации, исправьте причину. Если релиз уже опубликован, не удаляйте и не перезаписывайте его; выпускайте следующий patch `v0.1.1`.
- Если сломан только черновик, его можно удалить и перезапустить workflow на том же теге; код тега менять после публикации нельзя.
- Windows-бинарники пока не подписаны сертификатом. Не добавляйте непроверенные сторонние секреты в попытке это обойти; для будущего подписания потребуется отдельное решение о ключах и защищённом окружении.
- macOS GUI/LaunchDaemon `.pkg` пока не входит в release workflow: для подписи и нотаризации нужны Developer ID Application/Installer, notary credentials и проверка на реальном Mac. До этого macOS-ассеты релиза ограничены хабом.

## Почему в публичной истории один стартовый коммит

До первой публикации локальная история содержала реальные инфраструктурные адреса в старых версиях README. Они удалены из актуальных файлов, а публичная ветка создана заново из очищенного дерева. Локальная резервная ветка `archive/pre-public-local` не предназначена для отправки в GitHub.
