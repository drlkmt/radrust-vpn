# Встроенный Wintun: один самодостаточный EXE — проверка

Дата: 2026-12-24. Реализовано по согласованному плану. Сетевой протокол, P2P/relay, RTT, комнаты, палитра и иконка не менялись.

## Результат

- Официальный `bin/wintun.dll` v0.14.1 amd64 (427 552 байта, SHA-256 `e5da8447dc2c320edc0fc52fa01885c103de8c118481f683643cacc3220dafce`) вшит байт-в-байт в `radrust.exe` и `radrust-cli.exe`.
- **`radrust.exe` можно распространять одним файлом:** без `wintun.dll`, `vendor`, установщика и даже соседнего файла лицензии. То же для `radrust-cli.exe`.
- Встраивание не требует прав администратора для сборки, но создание Wintun-адаптера по-прежнему требует elevated-процесса. Неадминистративный GUI/CLI работает в режиме «участники и RTT без IP-трафика» и DLL в систему не пишет.
- `radrust-hub.exe` и Linux-хаб Wintun не используют; Linux-бинарник не пересобирался. Windows-хаб пересобран, его размер не вырос (2480128 байт), то есть встроенные данные в сервер не попали.

## Лицензия: важное уточнение

Ранее в обсуждении предполагалось GPL-2.0, но фактически в проекте лежит **WireGuard LLC Prebuilt Binaries License** (`bin/WINTUN-LICENSE.txt`). Она разрешает распространение неизменённого `wintun.dll` вместе с ПО, использующим его только через Permitted API, и запрещает модификацию/извлечение/удаление уведомлений/использование имён для продвижения. Это не юридическая консультация.

Что сделано для аккуратного соблюдения:

- DLL не патчится, не пересобирается, не сжимается и не переупаковывается; внешний EXE также не упаковывался.
- Полный текст лицензии вшит (`include_str!`) и доступен без соседних файлов:
  - GUI: `Справка → О программе → Лицензия Wintun` — прокручиваемое окно, кнопки «Назад»/«Закрыть»; [gui-wintun-license.png](screenshots/gui-wintun-license.png).
  - CLI: `radrust-cli.exe licenses` печатает версию, SHA-256 и весь текст.
- README исправляет прежнее предположение о GPL и описывает условия.

## Реализация

### `src/wintun_embedded.rs`

- `include_bytes!("../bin/wintun.dll")`, `include_str!("../bin/WINTUN-LICENSE.txt")`, константы версии/размера/SHA-256.
- `embedded_is_valid()` и `verify_embedded()` считают SHA-256 через `sha2` и сверяют с официальным релизом.
- Машинный кэш: `%ProgramData%\RadRustVPN\runtime\wintun\0.14.1-<полный SHA-256>\wintun.dll`; путь ProgramData получается через `SHGetKnownFolderPath(FOLDERID_ProgramData)`, а не из подменяемой переменной окружения.
- Каталоги создаются/проверяются с защищённой DACL: `D:P(A;OICI;GA;;;SY)(A;OICI;GA;;;BA)(A;OICI;GRGX;;;BU)` — `SYSTEM`/`Administrators` full, `Users` read/execute, без наследования прав ProgramData. Existing reparse points/junctions отвергаются. Используются Win32 security API (`ConvertStringSecurityDescriptorToSecurityDescriptorW`, `CreateDirectoryW`, `SetNamedSecurityInfoW`), не `icacls`.
- `materialize_in_dir`: валидный кэш переиспользуется; пишется уникальный temp с `create_new`, `sync_all`, проверкой SHA-256 и атомарным rename; при гонке проверяется файл победителя; при занятом повреждённом файле создаётся `wintun-<pid>-<nonce>.dll` в том же защищённом каталоге. Следующий удачный запуск восстанавливает основной `wintun.dll` и best-effort удаляет старые fallback-копии. Temp при ошибках удаляются.
- `PreparedDll`: файл открывается `CreateFileW(GENERIC_READ, FILE_SHARE_READ, OPEN_EXISTING)` без права записи/удаления другими процессами, SHA-256 читается через этот handle; handle удерживается, пока `libloading` вызывает `LoadLibrary`. Это закрывает окно подмены между проверкой и загрузкой.
- `prepare_embedded(allow_admin_ops)`: elevated создаёт/ремонтирует защищённый кэш и извлекает DLL; не-elevated только открывает уже существующий проверенный кэш и ничего не пишет.
- `pin_external` — явный `RADRUST_WINTUN_DLL`; файл тоже pin-ится на чтение, но его байты доверены выбором администратора.

### `src/tun.rs`, CLI, GUI

- Порядок источников: `RADRUST_WINTUN_DLL` → встроенный официальный DLL → ошибка. Автопоиск соседнего `wintun.dll`/`vendor` удалён. При ошибке override встроенная копия молча не подменяет его.
- `wintun_available()` — логическая проверка без записи; `GuiBackend::start` использует `can_wintun = elevated && wintun_available()`. Логируется `wintun_available`, путь-цель кэша и `can_wintun`.
- `Api::load` загружает только проверенный `PreparedDll`; `probe_wintun` расширен флагом `embedded`. `radrust-cli.exe up` проверяет `wintun_available()`.
- `radrust-cli.exe doctor`: для встроенного показывает версию, SHA-256, фактический путь кэша (если существует/загружен) и статус; без прав администратора объясняет, что извлечение будет при elevated-запуске.
- GUI: новое модальное окно лицензии и кнопка в «О программе»; debug-хук `RADRUST_GUI_DEBUG_OPEN=licenses` (только debug). Остальные экраны и палитра не менялись.
- `build.rs`: добавлены `rerun-if-changed` для `bin/wintun.dll` и `bin/WINTUN-LICENSE.txt`; встраивание иконки не менялось. `Cargo.toml`: Windows-only `sha2 = "0.10"` (версия уже была в `Cargo.lock`).

## Фактическая проверка

1. **Сборка и тесты:** `cargo check --all-targets` — без предупреждений; `cargo test -- --test-threads=1` — **16 unit + 4 integration passed** (добавлено 5 unit-тестов встроенного Wintun). Release `cargo build --release --bins` успешно.
2. **Размеры:** GUI вырос с 6 383 104 до **6 846 976** байт (+463 872: DLL, код извлечения/хэширования, лицензия); CLI с 3 417 456 до **3 877 376** байт (+459 920). Windows-хаб остался 2 480 128 байт — встроенные байты в него не попали.
3. **Unit-тесты `wintun_embedded`:** встроенные байты совпадают с официальным размером/хэшем; лицензия содержит `Prebuilt Binaries License`/WireGuard LLC; извлечение в temp даёт байт-в-байт файл; тёплый вызов не переписывает файл (mtime тот же); повреждённый кэш заменяется; 6 параллельных потоков получают валидный DLL; pin-загрузка запрещает запись в файл на время удержания и отвергает неверный хэш.
4. **Изолированный холодный старт (финальный бинарник):** в каталоге `.embed-test\only-cli` находился **только `radrust-cli.exe`** (3 877 376 байт), без DLL/vendor/лицензии. `%ProgramData%\RadRustVPN` предварительно удалён. Elevated-запуск `radrust-cli.exe up` против локального хаба:
   - `[client] connected as EmbedAdmin (10.66.0.1/16) - adapter RadRustVPN, MTU 1200`;
   - `Get-NetAdapter RadRustVPN`: `RadRust Tunnel`, `Status=Up`; IP `10.66.0.1/16`;
   - извлечён `C:\ProgramData\RadRustVPN\runtime\wintun\0.14.1-e5da…\wintun.dll`, размер 427 552, SHA-256 совпал с официальным;
   - `ping 10.66.0.1`: 2/2 ответа TTL=128 (проверка живого адаптера; внешний ICMP/TCP-пир в этом прогоне не поднимался);
   - после остановки elevated-клиента адаптер исчез (`adapter_count=0`), кэш остался.
   Холодный старт с реальным созданием адаптера проверен на финальной release-сборке после очистки тестового кэша.
5. **ACL кэша:** effective права извлечённого DLL — `NT AUTHORITY\SYSTEM FullControl`, `BUILTIN\Administrators FullControl`, `BUILTIN\Users ReadAndExecute, Synchronize`; каталоги `protected=True`. Попытка обычного пользователя открыть `wintun.dll` на запись завершилась `Отказано в доступе`. Неадминистративный `doctor` до первого elevated-запуска сообщил «встроен в EXE…», не создал `C:\ProgramData\RadRustVPN`.
6. **Тёплый старт:** повторный elevated-запуск использовал тот же кэш; `LastWriteTimeUtc` файла не изменился (`17:08:07.800` до/после), адаптер создан, выдан `10.66.0.2/16`.
7. **Самовосстановление кэша:** elevated-скрипт записал в основной `wintun.dll` строку `corrupted-cache` → следующий `doctor` восстановил файл, SHA-256 снова официальный, статус `DLL loaded`. Затем файл испорчен и удерживался открытым с `FileShare.Read` (без write/delete): `doctor` загрузил валидную fallback-копию `wintun-11216-08f7cede2b297dd7.dll` (427 552 байта) из того же защищённого каталога; основной файл остался повреждённым. Следующий обычный elevated-запуск восстановил основной `wintun.dll` (SHA-256 официальный) и удалил fallback: в каталоге остался только `wintun.dll:427552`.
8. **`RADRUST_WINTUN_DLL`:** с явным официальным `radrust-vpn\bin\wintun.dll` `doctor` показал этот путь и `DLL loaded`; с несуществующим путём — `RADRUST_WINTUN_DLL указывает на отсутствующий файл …`, `loaded=false`, без тихого перехода на встроенный. После снятия переменной снова используется встроенный кэш.
9. **Изолированный GUI:** в `.embed-test\only-gui` только `radrust.exe` (6 846 976 байт). Elevated-запуск: процесс `radrust`, `Responding=True`, заголовок `RadRust VPN`; stderr: `elevated=true wintun_available=true wintun_dll=Some("C:\ProgramData\…\wintun.dll") can_wintun=true exe=Some("…\only-gui\radrust.exe")`. Рядом с EXE файлов не появилось. Непосредственное создание адаптера из GUI в этом прогоне не выполнялось (оно проверено тем же `WintunDevice::create` через CLI); GUI-путь до `can_wintun` и загрузки подтверждён.
10. **Лицензия в GUI:** debug-сборка с `RADRUST_GUI_DEBUG_OPEN=licenses` открыла модальное окно «Лицензия Wintun»: версия, официальный SHA-256, прокручиваемый текст `Prebuilt Binaries License`, кнопки «Назад»/«Закрыть». Снимок [gui-wintun-license.png](screenshots/gui-wintun-license.png). Release GUI использует тот же код модального окна.
11. **CLI:** `radrust-cli.exe licenses` печатает версию/хэш и полный текст; `doctor` без администратора показывает «встроен в EXE — официальный Wintun 0.14.1 amd64», SHA-256 и объясняет необходимость elevated для извлечения. Elevated `doctor` показал фактический путь кэша и `DLL loaded` (до первого создания адаптера `WintunGetRunningDriverVersion` возвращает ошибку 2 — драйвер ставится при первом `WintunCreateAdapter`, это отражено в статусе).
12. **Очистка:** после тестов elevated-скрипт удалил созданный тестовый `C:\ProgramData\RadRustVPN`; адаптеров `RadRustVPN` не осталось, клиенты/хабы остановлены. Временные `.embed-test`, `.toolchain` и debug-хук не входят в поставку. `SHA256SUMS.txt` обновлён и сверен.

## Актуальные артефакты

| Файл | Размер | SHA-256 |
|---|---:|---|
| [`bin/radrust.exe`](../bin/radrust.exe) — GUI со встроенным Wintun | 6 846 976 | `8998971F9A1281A86B555DAB25CF03BD0B5878FB713241462FAD195E3E42CD22` |
| [`bin/radrust-cli.exe`](../bin/radrust-cli.exe) — CLI/веб со встроенным Wintun | 3 877 376 | `36CF56E0F351CFF0AC11893D83C00208BAD7C4C41EBBF3D6A8446301A6E4C931` |
| [`bin/radrust-hub.exe`](../bin/radrust-hub.exe) — сервер, пересобран без встроенного Wintun | 2 480 128 | `3FF985F9FC0981A5165CDFB6539B02E4192F0979FB0CD4B789709F769BDB34FE` |
| [`bin/linux-x64/radrust-hub`](../bin/linux-x64/radrust-hub) — не менялся | 2 966 720 | `6DA36857E5E75BFC5EDE61809BD05F387ED4E17C91FC59C15EF9C83C5A6B6FD5` |
| [`bin/wintun.dll`](../bin/wintun.dll) — исходный официальный DLL | 427 552 | `E5DA8447DC2C320EDC0FC52FA01885C103DE8C118481F683643CACC3220DAFCE` |

## Что осталось за рамками проверки

- Внешний Linux TUN-пир и реальный ICMP/TCP через публичный VPS в этом прогоне не переснимались: изменилась только доставка DLL/загрузка, а сам Wintun API, адаптер, маршруты и сетевой код — нет. Здесь подтверждены извлечение из финального одиночного EXE, загрузка DLL, реальное создание адаптера `Up` с IP и локальный ICMP; прежние реальные ICMP/TCP-прогоны остаются в [VERIFICATION-VPS-2026-12-24.md](VERIFICATION-VPS-2026-12-24.md).
- Создание адаптера напрямую из release GUI не выполнялось отдельно: GUI проверен до `can_wintun=true`, а создание адаптера — через CLI тем же кодом `WintunDevice::create`.
- Не проверялось поведение на Windows ARM64/x86: поддерживаются Windows x64 клиенты, встроен официальный amd64 DLL.
- Лицензионные условия Wintun — ответственность распространителя; данный отчёт не является юридической консультацией.
