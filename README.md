# RadRust VPN

[![CI](https://github.com/drlkmt/radrust-vpn/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/drlkmt/radrust-vpn/actions/workflows/ci.yml)
[![Release](https://github.com/drlkmt/radrust-vpn/actions/workflows/release.yml/badge.svg)](https://github.com/drlkmt/radrust-vpn/actions/workflows/release.yml)
[![Latest release](https://img.shields.io/github/v/release/drlkmt/radrust-vpn?style=flat-square&color=6F61A8)](https://github.com/drlkmt/radrust-vpn/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-2EE6A6?style=flat-square)](LICENSE)

**RadRust VPN** — VPN для собственных комнат: нативный клиент для Windows и Linux (GUI и CLI) с общим виртуальным IP и отдельный сервер `radrust-hub`, который вы запускаете на своём Linux VPS или Windows-ПК. Один сервер обслуживает одну комнату, один клиент может состоять в нескольких комнатах. Не совместим с Radmin VPN/Famatech.

![Главный экран RadRust VPN](docs/screenshots/roster-main.png)

## За 30 секунд

1. **Скачайте файлы** со страницы [GitHub Releases](https://github.com/drlkmt/radrust-vpn/releases): на сервер — `radrust-hub-v0.10.0-linux-x64.tar.gz` (Linux) или `radrust-hub-v0.10.0-windows-x64.exe` (Windows); на Windows-ПК — `radrust-v0.10.0-windows-x64.exe`; на Linux-ПК — `radrust-vpn-v0.10.0-linux-x64.deb` (или `.tar.gz`). Зачем: клиент и сервер — разные программы, Wintun уже встроен в Windows-клиент, а Linux-пакет устанавливает helper.
2. **Поднимите сервер** по инструкции [Linux VPS](#linux-vps-рекомендуется) или [Windows-хост](#windows-хост-или-локальный-тест). Зачем: без запущенного хаба клиентам некуда подключаться.
3. **Откройте UDP-порт 42801** в облачной панели и брандмауэре сервера. Зачем: RadRust общается по UDP, закрытый порт не пропустит подключение.
4. **Запустите клиент** (на Windows — от имени администратора; на Linux — после установки `.deb` с helper) и нажмите «Добавить сеть». Зачем: для виртуального адаптера Wintun на Windows нужны права администратора, на Linux — установленный `radrust-tun-helper` с `cap_net_admin`.
5. **Введите адрес и имя**, нажмите «Добавить и войти». Зачем: адрес — это `--endpoint` сервера; после подключения вы увидите себя и остальных участников.

## Что скачать

Все файлы и контрольные суммы лежат на странице [Releases](https://github.com/drlkmt/radrust-vpn/releases/tag/v0.10.0) (текущая версия **v0.10.0**).

| Файл | Кому и зачем |
|---|---|
| `radrust-v0.10.0-windows-x64.exe` | Windows-клиент с GUI. Обычному участнику нужен только этот файл. |
| `radrust-vpn-v0.10.0-linux-x64.deb` | Linux-клиент x86-64: GUI, CLI и `radrust-tun-helper` (рекомендуется для Ubuntu/Debian). |
| `radrust-vpn-v0.10.0-linux-x64.tar.gz` | Тот же Linux-клиент (GUI, CLI, helper) без установки пакета. |
| `radrust-hub-v0.10.0-linux-x64.tar.gz` / `radrust-hub-v0.10.0-linux-x64` | Сервер комнаты для Linux VPS x86-64 (статический бинарник, зависимости не нужны). |
| `radrust-hub-v0.10.0-windows-x64.exe` | Тот же сервер для Windows. |
| `radrust-cli-v0.10.0-windows-x64.exe` | Опциональный консольный клиент; для GUI не нужен. |
| `SHA256SUMS-v0.10.0.txt` | SHA-256 всех файлов релиза — для проверки скачанного. |

## Поднять сервер

### Linux VPS (рекомендуется)

Нужен сервер с публичным IPv4 или доменом, доступ по SSH и возможность открыть входящий **UDP**-порт. Готовый бинарник статический — компилировать ничего не нужно.

```bash
# 1. Получить бинарник, unit и установщик из репозитория
sudo apt update && sudo apt install -y git   # если git ещё не установлен
git clone --depth 1 https://github.com/drlkmt/radrust-vpn.git
cd radrust-vpn
sudo sh deploy/install-linux-hub.sh

# 2. Указать свой публичный адрес и название комнаты
sudo nano /etc/systemd/system/radrust-hub.service
# В строке ExecStart замените:
#   --endpoint vpn.example.com:42801  ->  --endpoint 203.0.113.10:42801
#   --name "Friends"                  ->  --name "Друзья"

# 3. Запустить службу
sudo systemctl daemon-reload
sudo systemctl enable --now radrust-hub
systemctl status radrust-hub --no-pager
journalctl -u radrust-hub -n 30 --no-pager
```

**Зачем каждый шаг:**
- `git clone` и установщик кладут готовый бинарник в `/opt/radrust/radrust-hub`, создают системного пользователя `radrust`, каталог состояния `/var/lib/radrust-hub` (права `0700`) и systemd-службу. Сборка на сервере не нужна.
- Правка `ExecStart` задаёт `--endpoint` — публичный IP или домен с портом, который увидят клиенты, — и `--name` — название комнаты. Если меняете порт, поменяйте его и в `--listen`, и в `--endpoint`.
- `daemon-reload` перечитывает изменённый unit, `enable --now` включает автозапуск и сразу запускает сервер, `status`/`journalctl` показывают состояние и строку **«АДРЕС СЕТИ ДЛЯ КЛИЕНТОВ»** — этот адрес сообщите участникам.
- Откройте **UDP 42801** в панели облачного провайдера и на самом сервере: `sudo ufw allow 42801/udp` (для firewalld: `sudo firewall-cmd --permanent --add-port=42801/udp && sudo firewall-cmd --reload`). Правило TCP не поможет — транспорт RadRust использует UDP.

<details>
<summary>Разовый запуск без systemd</summary>

```bash
cd radrust-vpn
./bin/linux-x64/radrust-hub --name "Друзья" --listen 0.0.0.0:42801 --endpoint 203.0.113.10:42801 --state ./radrust-hub-state
```

Процесс работает, пока открыт терминал (для временной сессии используйте `tmux`/`screen`, для постоянной — systemd выше). `203.0.113.10` — пример: укажите свой публичный IP или домен.
</details>

### Windows-хост или локальный тест

1. Скачайте `radrust-hub-v0.10.0-windows-x64.exe` со страницы Releases.
2. В PowerShell **от имени администратора** разрешите входящий UDP-порт (зачем: иначе Windows Firewall заблокирует подключения; если выбрали другой порт, замените `42801` в правиле, `--listen` и `--endpoint`):

   ```powershell
   New-NetFirewallRule -DisplayName "RadRust Hub UDP 42801" -Direction Inbound -Protocol UDP -LocalPort 42801 -Action Allow
   ```

3. Запустите сервер (зачем: окно должно оставаться открытым — это и есть работающий хаб):

   ```powershell
   .\radrust-hub-v0.10.0-windows-x64.exe --name "Друзья" --listen 0.0.0.0:42801 --endpoint 203.0.113.10:42801 --state .\radrust-hub-state
   ```

4. Если Windows-ПК находится за роутером, пробросьте на него **UDP 42801** и укажите в `--endpoint` внешний IP/домен и порт. Для локального теста на одном ПК роутер и firewall не нужны:

   ```powershell
   .\radrust-hub-v0.10.0-windows-x64.exe --name "Тест" --listen 127.0.0.1:42801 --endpoint 127.0.0.1:42801 --state .\room-test
   ```

   В клиенте тогда введите `127.0.0.1:42801`.

### Флаги сервера и важные правила

| Флаг | Что делает | Зачем |
|---|---|---|
| `--name "Друзья"` | Название комнаты (применяется при первом создании). | Чтобы участники понимали, куда подключаются. |
| `--listen 0.0.0.0:42801` | UDP-адрес, на котором сервер ждёт подключения. | `0.0.0.0` — все сетевые интерфейсы; для локального теста — `127.0.0.1:42801`. |
| `--endpoint 203.0.113.10:42801` | Внешний `HOST:PORT`, который клиенты вводят в «Добавить сеть». | Должен быть доступен из интернета; за NAT/elastic IP задавайте явно. Можно опустить, только если публичный IPv4 назначен прямо на интерфейс сервера. |
| `--state ./radrust-hub-state` | Каталог с `server.json`: ключи и сертификат комнаты. | Повторный запуск с тем же каталогом поднимает ту же комнату; храните бэкап и **не публикуйте** `server.json`. |

- **Один запущенный хаб = одна комната.** Несколько комнат — несколько процессов/служб с разными портами, `--name` и `--state`. Не запускайте два сервера с одним и тем же `--state`.
- **Комната открытая:** пароля и ролей нет, подключиться может любой, кто знает адрес и порт. Трафик шифруется QUIC/TLS 1.3; клиент запоминает сертификат сервера при первом подключении (TOFU), поэтому первый ввод адреса делайте по доверенному каналу. Подробнее — в [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).
- Ограничить число участников можно флагом `--max-peers N` (по умолчанию 253).

## Подключить Windows-клиент

1. Скачайте `radrust-v0.10.0-windows-x64.exe` и при желании сверьте SHA-256 из `SHA256SUMS-v0.10.0.txt` (зачем: сборка пока без подписи Authenticode, SmartScreen может предупредить о неизвестном издателе):

   ```powershell
   Get-FileHash .\radrust-v0.10.0-windows-x64.exe -Algorithm SHA256
   ```

2. Запустите EXE **от имени администратора** (ПКМ → «Запуск от имени администратора»). Зачем: только с правами администратора создаётся адаптер Wintun для реального IP-трафика. Без прав клиент работает в режиме участников/RTT/диагностики без IP-трафика.
3. Нажмите **«Добавить сеть»**, введите адрес, напечатанный хабом (например `203.0.113.10:42801` или `vpn.example.com:42801`), имя и нажмите **«Добавить и войти»**. Зачем: адрес должен совпадать с `--endpoint` сервера; без порта подставится стандартный UDP-порт 42801. При первом подключении сертификат сервера закрепляется в профиле клиента.

![Форма «Добавить сеть»](docs/screenshots/roster-add.png)

**Что должно получиться:** комната в статусе «в сети», ваш виртуальный IP вида `10.66.0.x`, второй участник появляется в списке.

- **ЛКМ по строке участника** копирует его IP. Кнопка `•••` или ПКМ открывает «Проверить ping» и «Проверить пересылку пакетов» — это прикладные проверки RadRust (не ICMP и не проверка Wintun/ОС), результат показывается прямо под строкой.
- **«Топология» в тулбаре** открывает окно 920×660: граф P2P/relay, здоровье сети, проверка TCP-порта выбранного участника. Для TCP нужны права администратора и активный Wintun на обоих концах; без них проверка честно сообщает «недоступна».
- **Несколько комнат:** нажмите «Добавить сеть» ещё раз. Wintun-адаптер для IP-трафика получает первая подключённая комната; остальные одновременно дают участников, RTT и диагностику без собственного адаптера. Чтобы сделать основной другую комнату, отключите текущую и подключите нужную первой.

![Топология комнаты](docs/screenshots/roster-topology.png)

## Linux-клиент (x64, из исходников и `.deb`)

Linux-клиент поддерживает GUI, CLI и системный TUN через `radrust-tun-helper`; `.deb` и tar.gz-архив входят в релиз v0.10.0. Установка из скачанного пакета: `sudo apt install ./radrust-vpn-v0.10.0-linux-x64.deb`. Сборка из исходников:

```bash
# зависимости сборки (Ubuntu/Debian):
sudo apt install -y gcc pkg-config libx11-dev libxkbcommon-dev libxkbcommon-x11-0 libwayland-dev libgl1-mesa-dev libegl1-mesa-dev
# из корня репозитория (в WSL или Linux):
bash scripts/package-linux.sh
# появится target/linux-package/radrust-vpn_<версия>_amd64.deb
sudo apt install ./target/linux-package/radrust-vpn_*_amd64.deb
radrust            # GUI без root, через helper
radrust-cli doctor # покажет Linux TUN и готовность helper
```

Пакет устанавливает `/usr/libexec/radrust-vpn/radrust-tun-helper` с файловой capability `cap_net_admin+ep`; GUI запускается от обычного пользователя, а helper создаёт TUN-интерфейс `radrust0` с подсетью `10.66.0.0/16` и MTU 1200. Профиль и настройки GUI хранятся в `$XDG_DATA_HOME/radrust-vpn/gui` (или `~/.local/share/radrust-vpn/gui`), переопределение — `RADRUST_GUI_DATA`. Без helper доступен режим без IP-трафика (`radrust-cli up --no-tun`).

macOS-код хаба, TUN/utun-helper и GUI остаётся в репозитории и проверяется в CI, но macOS-сборки пока не публикуются: выпуск для macOS временно приостановлен, релизный workflow формирует только Windows- и Linux-ассеты.

## Если что-то не работает

| Симптом | Причина и решение |
|---|---|
| Клиент не подключается, статус «не подключена»/ошибка | Сервер не запущен, неверный адрес/порт или закрыт UDP. Проверьте `systemctl status radrust-hub`, `journalctl -u radrust-hub -n 30`, правило в облаке и брандмауэре, совпадение порта в `--endpoint` и адресе клиента. |
| Сервер запущен, но снаружи недоступен | Он за NAT/роутером, а `--endpoint` указан внутренний. Укажите публичный IP или домен и пробросьте UDP-порт на сервер. |
| Комната подключилась, но нет IP-трафика | Windows: клиент запущен не от администратора, wintun.dll отсутствует рядом с EXE или адаптер занят другой комнатой. Linux: не установлен `radrust-tun-helper` с `cap_net_admin`. Исправьте права/установите пакет и подключите нужную комнату первой. |
| Ping проходит, проверка пересылки — нет | На другом конце старый клиент или firewall/антивирус фильтрует экспериментальный IPv4 protocol 253. Обновите клиентов; при этом TCP/UDP могут работать. |
| Проверка TCP сообщает «недоступна» или порт не найден | Нужен активный VPN-адаптер/helper на обоих концах. Если сервис слушает только `127.0.0.1`, он не виден через VPN — привяжите его к `0.0.0.0` или виртуальному IP. |
| Сервер остановился после закрытия SSH | Запуск был в терминале без systemd/tmux. Используйте службу из раздела Linux или `tmux`/`screen`. |
| Linux: `Permission denied` при запуске | У бинарника нет права на выполнение: `chmod +x radrust-hub-v0.10.0-linux-x64` (у распакованного архива право уже сохранено). Нужна архитектура x86-64. |
| Windows-клиент не открывается | При запуске клиент проверяет последнюю версию на GitHub. Если интернета или доступа к GitHub нет, обычное окно не запустится — включите доступ к GitHub и повторите. |

## Что важно знать

- **Комнаты открытые.** Пароля, ролей, кика и аудита нет. Трафик между клиентами и хабом шифруется QUIC/TLS 1.3, но при relay его видит хаб. Не публикуйте `server.json` и передавайте адрес только доверенным людям.
- **Платформы:** GUI — Windows x64 (Wintun встроен) и Linux x64 (системный TUN через helper; `.deb`/tar.gz в релизе); сервер — Linux x64 (статический ELF) и Windows x64; macOS-код (хаб, TUN/utun-helper и GUI) есть в репозитории и проверяется в CI, но релизные сборки для macOS временно не выпускаются. Транспорт работает по IPv4, IPv6 не поддерживается.
- **P2P — best-effort.** Клиенты стараются соединиться напрямую; при симметричном NAT или закрытых UDP-портах трафик автоматически идёт через сервер (relay).
- **Wintun встроен** в Windows-клиент (официальный 0.14.1), отдельный DLL класть рядом не нужно. Лицензия доступна в GUI: «Настройки» → «О программе» → «Лицензия Wintun». На Linux GUI (и в macOS-коде) используется экран «Лицензии компонентов» и системный TUN.
- **Обновления:** Windows-клиент при каждом запуске проверяет GitHub и предлагает обновиться; на Linux обязательного self-update пока нет — обновление через пакет/страницу релизов. Установщика, трея и автозапуска нет; независимый security-аудит не проводился.

## Разработка и документация

Для разработки из исходников: `scripts\dev.cmd doctor`, `scripts\dev.cmd verify`, `scripts\dev.cmd release` — подробности в [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md).

Полезные ссылки: [архитектура и протокол](docs/ARCHITECTURE.md), [дизайн GUI](docs/DESIGN.md), [Penpot-дизайн и регламент изменений](design/penpot/README.md), [проверка релиза «Список» v5](docs/VERIFICATION-ROSTER-v1.md), [история изменений](CHANGELOG.md), [процесс выпуска](docs/RELEASING.md), [лицензия MIT](LICENSE), [лицензия Wintun](bin/WINTUN-LICENSE.txt).

Утверждённый дизайн — часть репозитория: `design/penpot/radrust-vpn-0.8.0.penpot` и `design-system.json`. Любое изменение внешнего вида сначала согласуется в Penpot, затем фиксируется через `scripts/design/freeze_design.py` и `update_ui_lock.py --ref CB-xxx`; проверка — `python scripts/design/verify_design.py` или `scripts\dev.cmd design-check` (входит в `verify`).
