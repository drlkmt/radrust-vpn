use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use clap::{Args, Parser, Subcommand};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use radrust::invite::Invite;
use radrust::protocol::MAX_NAME_CHARS;
use radrust::server::{self, HubConfig};
use radrust::state::Snapshot;
use radrust::storage::{self, ClientProfile, RuntimeFile, ServerStateFile};
use radrust::tls::TlsIdentity;
use radrust::util::{random_bytes, sanitize_name};

#[derive(Parser)]
#[command(
    name = "radrust-cli",
    version,
    about = "RadRust VPN — самостоятельный защищённый виртуальный LAN на Rust",
    long_about = "RadRust VPN создаёт зашифрованную виртуальную локальную сеть поверх QUIC.\nОдин узел запускает хаб (server), остальные подключаются по секретному инвайту.\nТрафик передаётся через Wintun-адаптер. Это независимая реализация, не совместимая с Radmin VPN."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Команды самостоятельно размещаемого хаба (VPN-сервера)
    Server {
        #[command(subcommand)]
        action: ServerAction,
    },
    /// Запустить VPN-клиент и локальную панель управления
    Up(UpArgs),
    /// Показать состояние запущенного VPN-клиента
    Status(StatusArgs),
    /// Проверить окружение: Wintun, права администратора, платформу
    Doctor,
    /// Показать лицензии встроенных компонентов
    Licenses,
}

#[derive(Subcommand)]
enum ServerAction {
    /// Создать удостоверение хаба, сеть и секретный инвайт
    Init(ServerInitArgs),
    /// Запустить хаб и принимать подключения
    Run(ServerRunArgs),
    /// Напечатать секретный инвайт существующей сети
    Invite(ServerInviteArgs),
}

#[derive(Args)]
struct ServerInitArgs {
    /// Название виртуальной сети
    #[arg(long, default_value = "RadRust Network")]
    name: String,
    /// Локальный UDP-адрес, который слушает хаб
    #[arg(long, default_value = "0.0.0.0:42801")]
    listen: SocketAddr,
    /// Адрес, доступный клиентам (обязателен для wildcard-listen)
    #[arg(long)]
    endpoint: Option<String>,
    /// Каталог для конфигурации и приватного ключа хаба
    #[arg(long, default_value = "./radrust-server")]
    state: PathBuf,
}

#[derive(Args)]
struct ServerRunArgs {
    /// Каталог, созданный командой `radrust server init`
    #[arg(long, default_value = "./radrust-server")]
    state: PathBuf,
    /// Необязательный переопределённый локальный UDP-адрес
    #[arg(long)]
    listen: Option<SocketAddr>,
}

#[derive(Args)]
struct ServerInviteArgs {
    /// Каталог, созданный командой `radrust server init`
    #[arg(long, default_value = "./radrust-server")]
    state: PathBuf,
}

#[derive(Args)]
struct UpArgs {
    /// Секретный инвайт `rrv1...` для первого запуска или смены сети
    #[arg(long)]
    invite: Option<String>,
    /// Каталог профиля клиента
    #[arg(long, default_value = "./radrust-client")]
    state: PathBuf,
    /// Видимое имя устройства в сети
    #[arg(long)]
    name: Option<String>,
    /// Порт локальной панели на 127.0.0.1 (0 — без панели)
    #[arg(long)]
    ui_port: Option<u16>,
    /// Не создавать Wintun-адаптер (только список участников и RTT, без IP-трафика)
    #[arg(long)]
    no_tun: bool,
    /// Не запускать локальную веб-панель
    #[arg(long)]
    no_ui: bool,
}

#[derive(Args)]
struct StatusArgs {
    /// Каталог профиля работающего клиента
    #[arg(long, default_value = "./radrust-client")]
    state: PathBuf,
    /// Вывести полный снимок состояния в JSON
    #[arg(long)]
    json: bool,
}

#[tokio::main]
async fn main() {
    radrust::tls::init_crypto();
    let cli = Cli::parse();
    let result = match cli.command {
        Command::Server { action } => run_server_command(action).await,
        Command::Up(args) => run_up(args).await,
        Command::Status(args) => run_status(args).await,
        Command::Doctor => run_doctor(),
        Command::Licenses => run_licenses(),
    };
    if let Err(err) = result {
        eprintln!("Ошибка: {err:#}");
        std::process::exit(1);
    }
}

async fn run_server_command(action: ServerAction) -> Result<()> {
    match action {
        ServerAction::Init(args) => server_init(args),
        ServerAction::Run(args) => server_run(args).await,
        ServerAction::Invite(args) => {
            let state: ServerStateFile = storage::read_json(&storage::server_file(&args.state))
                .with_context(|| {
                    format!(
                        "не найден хаб в {}. Сначала выполните `radrust server init --state ...`",
                        args.state.display()
                    )
                })?;
            Invite::decode(&state.invite)?;
            println!("{}", state.invite);
            Ok(())
        }
    }
}

fn server_init(args: ServerInitArgs) -> Result<()> {
    let state_path = storage::server_file(&args.state);
    if state_path.exists() {
        bail!(
            "хаб уже инициализирован в {}. Используйте `radrust server invite --state {}` или укажите другой --state.",
            args.state.display(),
            args.state.display()
        );
    }
    let name = sanitize_name(&args.name, radrust::protocol::MAX_NETWORK_NAME_CHARS);
    if name.is_empty() {
        bail!("название сети не может быть пустым");
    }
    let endpoint = match args.endpoint {
        Some(endpoint) => endpoint.trim().to_string(),
        None if !args.listen.ip().is_unspecified() => args.listen.to_string(),
        None => bail!(
            "--listen {} принимает соединения на всех интерфейсах; укажите --endpoint HOST:PORT, доступный клиентам (например, ваш LAN/VPN-адрес или публичное имя).",
            args.listen
        ),
    };
    if !endpoint.contains(':')
        || endpoint
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
    {
        bail!("--endpoint должен иметь вид HOST:PORT без пробелов");
    }
    let identity = TlsIdentity::generate()?;
    let config = HubConfig::new(
        name.clone(),
        random_bytes::<16>(),
        random_bytes::<32>(),
        &identity,
    );
    let invite = config.invite_token(&endpoint)?;
    let state = ServerStateFile {
        version: 1,
        invite: invite.clone(),
        listen: args.listen.to_string(),
        hub_key_der: URL_SAFE_NO_PAD.encode(&identity.key_der),
    };
    storage::write_json(&state_path, &state)?;
    println!("Хаб RadRust VPN создан.");
    println!("  Сеть:        {name}");
    println!("  Bind:        {}", args.listen);
    println!("  Endpoint:    {endpoint}");
    println!("  Состояние:   {}", state_path.display());
    println!("  Приватный ключ хаба хранится только в этом файле.");
    println!();
    println!("Секретный инвайт (передайте доверенным устройствам):");
    println!("{invite}");
    println!();
    println!(
        "Запуск: radrust server run --state \"{}\"",
        args.state.display()
    );
    println!("Клиент: radrust up --invite <ИНВАЙТ> --name <ИМЯ> --state <КАТАЛОГ>");
    Ok(())
}

async fn server_run(args: ServerRunArgs) -> Result<()> {
    let state: ServerStateFile = storage::read_json(&storage::server_file(&args.state))
        .with_context(|| {
            format!(
                "не найден хаб в {}. Сначала выполните `radrust server init --state ...`",
                args.state.display()
            )
        })?;
    if state.version != 1 {
        bail!(
            "неподдерживаемая версия файла состояния хаба: {}",
            state.version
        );
    }
    let invite = Invite::decode(&state.invite)?;
    let private_key = URL_SAFE_NO_PAD
        .decode(&state.hub_key_der)
        .context("повреждён приватный ключ хаба в файле состояния")?;
    let config = HubConfig::from_invite(&invite, private_key)?;
    let listen: SocketAddr = match args.listen {
        Some(addr) => addr,
        None => state
            .listen
            .parse()
            .context("некорректный сохранённый адрес --listen")?,
    };
    let hub = server::bind_hub(config, listen)
        .await
        .with_context(|| format!("не удалось запустить хаб на {listen}"))?;
    println!("RadRust VPN {} — хаб запущен", env!("CARGO_PKG_VERSION"));
    println!("  Сеть:       {}", hub.config().network_name);
    println!("  UDP listen: {}", hub.local_addr);
    println!("  Приглашение: {}", invite.hub_endpoint);
    println!(
        "  Виртуальные адреса: 10.66.0.0/16, MTU {}, до {} узлов",
        hub.config().mtu,
        hub.config().max_peers
    );
    println!(
        "  Инвайт: radrust server invite --state \"{}\"",
        args.state.display()
    );
    println!("Нажмите Ctrl+C для остановки.");
    tokio::signal::ctrl_c()
        .await
        .context("не удалось ожидать Ctrl+C")?;
    println!("\nОстановка хаба…");
    hub.shutdown().await;
    Ok(())
}

fn default_display_name() -> String {
    let raw = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| "User".to_string());
    let cleaned = sanitize_name(&raw, MAX_NAME_CHARS);
    if cleaned.is_empty() {
        "User".to_string()
    } else {
        cleaned
    }
}

async fn run_up(args: UpArgs) -> Result<()> {
    let profile_path = storage::profile_file(&args.state);
    let previous = if profile_path.exists() {
        Some(storage::load_profile(&args.state)?)
    } else {
        None
    };
    let profile: ClientProfile = match (&args.invite, &previous) {
        (Some(raw), _) => {
            Invite::decode(raw).context("--invite не является корректным инвайтом RadRust")?;
            let name = args
                .name
                .clone()
                .or_else(|| previous.as_ref().map(|p| p.display_name.clone()))
                .unwrap_or_else(default_display_name);
            let name = sanitize_name(&name, MAX_NAME_CHARS);
            if name.is_empty() {
                bail!("--name не может быть пустым");
            }
            let ui_port = if args.no_ui {
                0
            } else {
                args.ui_port
                    .or_else(|| previous.as_ref().map(|p| p.ui_port).filter(|p| *p != 0))
                    .unwrap_or(42800)
            };
            ClientProfile {
                version: 1,
                invite: raw.trim().to_string(),
                display_name: name,
                ui_port,
                no_tun: args.no_tun,
                last_ip: previous.as_ref().and_then(|p| p.last_ip.clone()),
            }
        }
        (None, Some(existing)) => {
            let mut updated = existing.clone();
            if let Some(name) = &args.name {
                let cleaned = sanitize_name(name, MAX_NAME_CHARS);
                if cleaned.is_empty() {
                    bail!("--name не может быть пустым");
                }
                updated.display_name = cleaned;
            }
            if args.no_ui {
                updated.ui_port = 0;
            } else if let Some(port) = args.ui_port {
                updated.ui_port = port;
            }
            if args.no_tun {
                updated.no_tun = true;
            }
            updated
        }
        (None, None) => bail!(
            "профиль не найден в {}. Для первого запуска укажите --invite <ТОКЕН> и --name <ИМЯ>.",
            args.state.display()
        ),
    };
    if profile.version != 1 {
        bail!("неподдерживаемая версия профиля: {}", profile.version);
    }
    let decoded = Invite::decode(&profile.invite)?;
    if !profile.no_tun && !radrust::tun::wintun_available() {
        bail!(
        "Wintun недоступен: встроенная копия повреждена, а RADRUST_WINTUN_DLL не указывает на существующий файл. Запустите с --no-tun для режима без IP-трафика."
        );
    }
    storage::save_profile(&args.state, &profile)?;
    eprintln!(
        "Сеть «{}» · хаб {} · узел {} · режим {}",
        decoded.network_name,
        decoded.hub_endpoint,
        profile.display_name,
        if profile.no_tun {
            "без TUN (только участники, без IP-трафика)"
        } else {
            "Wintun L3 VPN"
        }
    );
    if !profile.no_tun && !radrust::tun::is_elevated() {
        eprintln!("[warn] Процесс не запущен от имени администратора: создание Wintun-адаптера завершится ошибкой. Запустите терминал elevated или используйте --no-tun.");
    }
    radrust::client::run_client(profile, args.state).await
}

async fn run_status(args: StatusArgs) -> Result<()> {
    let runtime_path = storage::runtime_file(&args.state);
    let runtime: RuntimeFile = storage::read_json(&runtime_path).with_context(|| {
        format!(
            "VPN-клиент не запущен или запущен без веб-панели (нет {})",
            runtime_path.display()
        )
    })?;
    let mut stream = tokio::time::timeout(
        Duration::from_secs(3),
        TcpStream::connect(("127.0.0.1", runtime.ui_port)),
    )
    .await
    .context("таймаут подключения к локальной панели")?
    .context("не удалось подключиться к локальной панели VPN-клиента")?;
    let request = format!(
        "GET /api/status HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nX-RadRust-Token: {}\r\nConnection: close\r\n\r\n",
        runtime.ui_port, runtime.ui_token
    );
    stream.write_all(request.as_bytes()).await?;
    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(3), stream.read_to_end(&mut response))
        .await
        .context("таймаут ответа локальной панели")?
        .context("чтение ответа локальной панели")?;
    let split = response
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| anyhow!("некорректный HTTP-ответ локальной панели"))?;
    let head = std::str::from_utf8(&response[..split])?;
    if !head.starts_with("HTTP/1.1 200") {
        bail!(
            "локальная панель вернула ошибку: {}",
            head.lines().next().unwrap_or("")
        );
    }
    let snapshot: Snapshot =
        serde_json::from_slice(&response[split + 4..]).context("разбор снимка состояния")?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&snapshot)?);
        return Ok(());
    }
    let phase = match snapshot.state.as_str() {
        "connected" => "подключено",
        "connecting" | "starting" => "подключение…",
        "reconnecting" => "переподключение…",
        "error" => "ошибка",
        "disconnected" => "отключено",
        other => other,
    };
    println!("RadRust VPN {} — {phase}", snapshot.product_version);
    println!(
        "  Сеть:      {} ({})",
        snapshot.network_name,
        snapshot.network_id.chars().take(8).collect::<String>()
    );
    println!("  Узел:      {}", snapshot.display_name);
    println!(
        "  Хаб:       {} {}",
        snapshot.hub_endpoint,
        snapshot
            .hub_name
            .as_deref()
            .map(|h| format!("«{h}»"))
            .unwrap_or_default()
    );
    match &snapshot.assigned_ip {
        Some(ip) => println!(
            "  Виртуальный IP: {}/{}  MTU {}",
            ip,
            snapshot.prefix_len.unwrap_or_default(),
            snapshot.mtu
        ),
        None => println!("  Виртуальный IP: не назначен"),
    }
    let tun = if snapshot.tun.ready {
        format!(
            "готов ({}), MTU {}",
            snapshot.tun.adapter_name, snapshot.mtu
        )
    } else if !snapshot.tun.requested {
        "отключён (--no-tun, без IP-трафика)".to_string()
    } else {
        format!(
            "не готов{}",
            snapshot
                .tun
                .error
                .as_deref()
                .map(|e| format!(": {e}"))
                .unwrap_or_default()
        )
    };
    println!("  Wintun:    {tun}");
    println!("  Участники сети ({}):", snapshot.peers.len());
    if snapshot.peers.is_empty() {
        println!("    — пока никого, кроме вас");
    }
    for peer in &snapshot.peers {
        println!("    {:<16} {:<32} онлайн", peer.ip, peer.name);
    }
    let c = &snapshot.counters;
    println!(
        "  Трафик:    TX {} пакетов / {} Б, RX {} пакетов / {} Б, отброшено {}",
        c.tx_packets, c.tx_bytes, c.rx_packets, c.rx_bytes, c.dropped
    );
    println!("  Переподключений: {}", snapshot.reconnects);
    if let Some(error) = &snapshot.last_error {
        println!("  Последняя ошибка: {error}");
    }
    Ok(())
}

fn run_doctor() -> Result<()> {
    println!("RadRust VPN {} — диагностика", env!("CARGO_PKG_VERSION"));
    println!(
        "  ОС:            {} / {}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    println!("  Исполняемый:   {}", std::env::current_exe()?.display());
    let elevated = radrust::tun::is_elevated();
    println!(
        "  Права:         {}",
        if elevated {
            "администратор — Wintun можно создавать"
        } else {
            "обычный пользователь — для Wintun запустите терминал от имени администратора или используйте --no-tun"
        }
    );
    let probe = radrust::tun::probe_wintun();
    if probe.embedded {
        println!(
            "  Wintun DLL:    встроен в EXE — официальный Wintun {} amd64",
            radrust::wintun_embedded::EMBEDDED_WINTUN_VERSION
        );
        println!(
            "  Wintun SHA-256: {}",
            radrust::wintun_embedded::EMBEDDED_WINTUN_SHA256
        );
        if let Some(path) = probe
            .dll_path
            .as_ref()
            .filter(|p| p.exists() || probe.loaded)
        {
            println!("  Wintun файл:   {}", path.display());
        }
    } else {
        println!(
            "  Wintun DLL:    {}",
            probe
                .dll_path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "не найден".to_string())
        );
    }
    println!("  Wintun статус: {}", probe.detail);
    if !probe.loaded && !probe.embedded {
        println!("    Ожидаемые пути:");
        for path in radrust::tun::wintun_candidates() {
            println!("      {}", path.display());
        }
    }
    println!("  Транспорт:     QUIC (TLS 1.3, сертификат хаба закрепляется инвайтом), rustls/ring");
    println!(
        "  Виртуальный LAN: 10.66.0.0/16, L3 IPv4, MTU {}",
        radrust::protocol::DEFAULT_MTU
    );
    println!("  Веб-панель:    только 127.0.0.1, API защищён эфемерным токеном");
    Ok(())
}

fn run_licenses() -> Result<()> {
    println!(
        "RadRust VPN {} — лицензии встроенных компонентов\n",
        env!("CARGO_PKG_VERSION")
    );
    println!(
        "Wintun {} (amd64) — официальный prebuilt DLL встроен в этот исполняемый файл без изменений",
        radrust::wintun_embedded::EMBEDDED_WINTUN_VERSION
    );
    println!(
        "SHA-256: {}\n",
        radrust::wintun_embedded::EMBEDDED_WINTUN_SHA256
    );
    print!("{}", radrust::wintun_embedded::EMBEDDED_WINTUN_LICENSE);
    Ok(())
}
