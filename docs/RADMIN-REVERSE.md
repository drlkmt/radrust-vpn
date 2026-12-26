# Реверс-анализ установленного Radmin VPN 2.1.2

Дата анализа: 2026-12-23. Объект: `C:\Program Files (x86)\Radmin VPN`, версия файлов `2.1.4952.2`, издатель Famatech Corp.

## 1. Что и как исследовалось

Анализ был **статическим и только читающим**. Оригинальные исполняемые файлы не запускались и не изменялись, сетевые запросы к инфраструктуре Famatech не отправлялись, дампы памяти не снимались. Все сведения ниже — наблюдения из заголовков PE, таблиц импорта/экспорта, RTTI-имён и строк. Имена функций и строки не доказывают достижимость конкретной ветки кода или формат байтов на проводе.

Использованы:

- REA MCP: `inspect_pe_imports`, `inspect_file_strings`, `inspect_artifact`;
- дополнительный локальный триаж печатных ASCII/UTF-16LE-последовательностей из установленных файлов;
- метаданные версий файлов. Доступных Ghidra/IDA/Hopper/Kuna в этой среде нет, поэтому дизассемблирование и декомпиляция не выполнялись. Исходный исполняемый артефакт ради анализа не устанавливался.

REA Evidence этого прохода сохранён в [radmin-reverse-evidence.json](radmin-reverse-evidence.json) (12 записей). Отфильтрованные высокоинформативные строки локального триажа (ASCII и UTF-16LE) сохранены в [radmin-triage-strings.txt](radmin-triage-strings.txt). Исходные файлы остались нетронутыми.

## 2. Ключевые артефакты

| Артефакт | Наблюдение |
|---|---|
| `RvControlSvc.exe` | PE32 x86, 1 619 320 байт, SHA-256 `0e2e6eaacbe8ebe01286cda39a12eaad34a20434d50f4f8bf2fdd91d4d6ef2ad`. |
| `RvRvpnGui.exe` | PE-приложение Qt5, SHA-256 `a9b093c68288aa8b8282feba37a254ddf45d8beabfc9f575cf8b07620825739e`. |
| `RvROLClient.dll` | PE32 x86, 1 686 392 байта, SHA-256 `018eecab36cfd80bd307a385294702c4418b81a26acf63484451f3d7ca8038a9`. |
| `RvUESClient.dll` | PE32 x86, 170 872 байта, SHA-256 `df732e2a0815bc377d035b9f590c528400dc079af4fc7f733a03884527743c5f`. |
| `Driver.1.2\RvNetMP60.sys` | Драйвер виртуального сетевого адаптера NDIS; PDB-путь содержит `RadminVPN.driver.1.2\x64`. |
| `Shelper.dll`, `RvFwHelper.exe`, `RvDownloader.dll`, `ChatLPCx.dll`, `voicex.dll` | Вспомогательные библиотеки поддержки, криптографии/ROL, обновления, WFP-брандмауэра и связи. |

## 3. `RvControlSvc.exe` — локальный агент, а не публичный VPN-сервер

Служба Windows `RvControlSvc` является управляющим процессом на стороне клиента. Таблица импорта (327 функций из 14 DLL) связывает её с:

- `RvROLClient.dll` — десятки функций `ROLClient_*`: `InitDll`, `Register`, `Connect`, `ContinueConnect`, `ListenVpn`, `ManageNetwork2`, `JoinNetwork`, `GetNodes`, `GetNodeRegionSupport`, `SetVirtualAddresses`, `ChatCommand`, `EnumPublicNetworks`, `ShutdownChannel` и др.;
- `WS2_32.dll` — Winsock, перекрытия ввода-вывода, `WSARecv`, `WSAGetOverlappedResult`;
- `IPHLPAPI.DLL` — адаптеры, маршруты, `NotifyRouteChange2`, `CreateIpNetEntry`;
- `fwpuclnt.dll` — WFP-фильтры, субслои, engine;
- `WININET.dll` — HTTP-запросы; `ADVAPI32.dll` — службы, реестр, привилегии, SID/ACL;
- `\\.\pipe\...` API именованных каналов, `SETUPAPI`, `ole32`, `msi.dll`.

Из широких строк (UTF-16LE) извлекаются, в частности:

- `\\.\pipe\RadminVpnGuiChannel` — вероятный локальный канал GUI ↔ служба;
- `SOFTWARE\Famatech\RadminVPN\1.0`, параметры `ServerAddress`, `ServerPassword`, `FailServers`, `ProxyServers`;
- `fail.radminte.com`, `proxy.radminte.com`, шаблон `https://upload.radminte.com/upload/RVPN/%ls/`;
- `\\.\RVPNNETMP` — устройство драйвера; `Famatech Radmin VPN Ethernet Adapter`;
- строки событий: `Connected to server (%u)`, `Disconnected from server(...)`, `Requested to create network '%ls'`, `Requested to join network '%ls' %hs password`, `Node ... joined network`, `kicked`, роли администратора, `WFP Sub-layer`, `Radmin VPN KillSwitch`.

Вывод: служба принимает намерения пользователя/UI, обращается к внешнему серверному/overlay-слою через ROL и локально применяет результат — настраивает виртуальный адаптер, маршруты и фильтры. Строки вида «Connected to server» и «Requested to create network» показывают клиент-серверный обмен с внешней инфраструктурой, но не дают его формата. Отдельного самостоятельного серверного приложения или документированного режима «хостить сеть» в установке не обнаружено.

## 4. `RvROLClient.dll` — проприетарный overlay/transport SDK

RTTI-имена и строки показывают несколько транспортных реализаций: `CDirectEnetConnector`, `CENETConnector`, `CTcpInConnector`, `CUniversalConnector`, `CTRSConnector`, `CConnectorEventLog`, `TRSConnect!CConnector::m_cs`. В библиотеке присутствуют имена `SHelper_*`: создание клиентских/серверных объектов, `CChannel_EncryptBuffer`/`DecryptBuffer`, `SetKeyEnc`/`SetKeyDec`, RSA-обёртки, генерация пользовательских параметров и ключей, проверка версии протокола сети.

Экспортируемый API включает не только VPN-операции (`ListenVpn`, `JoinNetwork`, `ManageNetwork2`, `SetVirtualAddresses`, `GetNodes`, `ReportIpConflict`, `ChatCommand`), но и общие функции канала/соединения, компрессии, приоритетов, шифрования и обновлений. В библиотеке встроен большой CA-бандл Mozilla для libcurl, строка шаблона `https://%hs/dns-query`, импорт `libcurl.dll`, `RvUESClient.dll`, `DNSAPI`, `WS2_32`. Всё это указывает на сложный SDK с собственным рукопожатием, шифрованием канала, несколькими транспортами и NAT-расширением. Конкретные ключи, константы протокола и порядок сообщений из имён не восстанавливаются.

## 5. `RvUESClient.dll` — STUN/NAT-помощник

Экспорты: `UESC_Init`, `UESC_Shutdown`, `UESC_Free`, `UESC_GetAddress`, `UESC_GetServerErrorPhrase`, `UESC_GetTcpNatType`. RTTI/строки: `CStunSocket`, `TcpNatChecker[...]`, `DirectAddress`, `NatAddress`, `ServerAddress`, `ServerPort`, `Famatech-ROL-UESClient`. Это согласуется с определением внешнего адреса и типа NAT для прямых P2P-соединений/relay в оригинале. Полный серверный протокол здесь также не описан.

## 6. `RvNetMP60.sys` — NDIS miniport

Строки драйвера: `NdisMRegisterMiniportDriver`, `NdisMRegisterDevice`, `\Device\RVPNNETMP`, `\DosDevices\RVPNNETMP`, `NetVRadminMacAddress`, `Radmin VPN Virtual Adapter Driver`, счётчики адаптера. Это подтверждает виртуальный Ethernet-адаптер уровня NDIS, в отличие от L3 Wintun в RadRust.

## 7. Что это значит для совместимого хоста

Получить бинарник, который принимал бы настоящие клиенты Radmin VPN, только по строкам и импортам невозможно. Для этого пришлось бы восстановить как минимум:

1. обнаружение/регистрацию узлов у инфраструктуры Famatech и формат адресов серверов;
2. аутентификацию сети по имени/паролю, выдачу ролей, приглашения и кик;
3. криптографическое рукопожатие и запись каналов ROL (RSA/симметричные ключи, nonce, контроль целостности);
4. протоколы нескольких транспортов, STUN-подобное определение NAT, hole punching и relay;
5. обмен данными виртуального Ethernet и служебными событиями чата/участников.

Без дизассемблера/отладчика, сетевых трасс и, вероятно, значительного объёма работ это небезопасно обещать. Эмуляция чужой инфраструктуры также может нарушать условия её использования. Поэтому в рамках этого прохода **совместимый с оригиналом сервер не создавался**.

Вместо него создан честно независимый выделенный хостинг-бинарник `radrust-hub.exe` для сети RadRust. Он использует открытый протокол проекта, сам создаёт сеть, TLS-удостоверение, ключ и инвайт, принимает клиентов `radrust.exe` и не выдаёт себя за Radmin VPN.

## 8. Ссылки на REA Evidence

| Наблюдение | Evidence ID |
|---|---|
| Полная таблица импорта `RvControlSvc.exe`, SHA-256, 14 DLL / 327 функций | `ev_4ce0109d7aa28ba0037d05a41f426b0d01403401a184199770eaf5d874e1fb86` |
| Сводка импорта `RvROLClient.dll`, 12 DLL / 183 функции | `ev_d1e5d0dbe8cbf0ef3466a0ffdbea00574b122cd39ef1593bd3a56276611d82b5` |
| Сводка артефакта `RvRvpnGui.exe` и SHA-256 | `ev_22c7d4b3e49b670c35c3d3ee3d45b5e16fd610540db964b5b006fe82a252bf33` |
| Печатные строки `RvROLClient.dll` (8 404 последовательности) | родительский Evidence `ev_8cd425feccd8494ca8e534ffbb186a0910fdf6fe43d9514d55d8e3c4e7217196` |
| Печатные строки `RvControlSvc.exe` (3 782 последовательности) | родительский Evidence `ev_1dd5f15f96198830df32b52357a144ad84b01f45364d47ebe66775a735c651ca` |
| Печатные строки `RvUESClient.dll` (765 последовательностей) | родительский Evidence `ev_2b2a0229f8d4d2cf8fe8d575f0b2e2614853d7c4a07f88763b2f96b2a9127c72` |

Полные записи и точные байтовые последовательности находятся в приложенном JSON-бандле. Дополнительный UTF-16LE-триаж выполнялся локально над копиями байтов и не является исполнением оригинала.

## 9. Индикатор связи у участников (дополнение от 2026-12-24)

Для задачи «как в Radmin VPN показывать качество связи до других клиентов» выполнено дополнительное **только читающее** сканирование строк установленного `RvRvpnGui.exe` (файл не запускался и не изменялся). В строках Qt/QML-ресурсов и таблиц meta-object обнаружены:

- классы `CNodeWidget`, `StatusWidget`, `NodeName`, `AddressWidget` и строка формата `26.000.000.000`;
- ресурсы статуса `:/mainwnd/nodewidget/ping_1bar`, `ping_2bar`, `ping_3bar`, `ping_4bar`, `ping_disconnected`, а также `node_applicant` и `node_connecting`;
- строка `ms` рядом с полями виджета и элемент `pingWidget`;
- правила тёмной/светлой темы: `#pingWidget, #versionWidget { font-size: 7pt; }`, цвета шрифта/фона списка узлов.

Это показывает пользовательскую модель оригинала: у каждого узла в списке сети есть компактный статусный виджет с четырьмя градациями полосок связи, отдельным состоянием «отключён» и числом задержки с единицей `ms`. Пороговые значения задержек для `ping_1bar…ping_4bar`, период опроса и точный источник RTT из статических строк не извлекаются. В RadRust сделана собственная реализация той же идеи: 4 полоски, число `мс`, плюс график последних 24 измерений; пороги `≤35 / ≤75 / ≤140 мс` и период ~0,9 с выбраны самостоятельно и не выдаются за константы оригинала. Исходные файлы Radmin VPN не копировались и не использовались как ресурсы приложения.
