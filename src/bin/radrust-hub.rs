//! Dedicated, self-initializing hosting binary for a RadRust virtual LAN.
//!
//! First run generates the hub identity, network key and invite, stores them
//! in `--state`, and starts serving immediately. Later runs reuse the same
//! network and print the same invite. No client/Wintun code path is executed.
//! Supports Windows x64 and Linux x64 (portable std/tokio/QUIC server core).

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use clap::Parser;

use radrust::invite::Invite;
use radrust::protocol::MAX_NETWORK_NAME_CHARS;
use radrust::server::{self, HubConfig};
use radrust::storage::{self, ServerStateFile};
use radrust::tls::TlsIdentity;
use radrust::util::{random_bytes, sanitize_name};

#[derive(Parser, Debug)]
#[command(
    name = "radrust-hub",
    version,
    about = "RadRust Hub — выделенный бинарник для хостинга собственной виртуальной сети",
    long_about = "RadRust Hub запускает самостоятельно размещаемый VPN-хаб для Windows x64 и Linux x64.\nПри первом запуске с указанным --state он создаёт TLS-удостоверение и комнату, затем сразу начинает принимать клиентов. Повторный запуск использует ту же сеть.\n\nЭто хаб независимой сети RadRust. Он не эмулирует серверы Famatech и не принимает клиентов оригинального Radmin VPN."
)]
struct Args {
    /// Каталог состояния хаба; здесь хранятся ключи и сеть
    #[arg(long, default_value = "./radrust-hub-state")]
    state: PathBuf,

    /// Название сети (используется только при первом создании)
    #[arg(long, default_value = "RadRust Network")]
    name: String,

    /// Локальный UDP-адрес для приёма подключений (по умолчанию 0.0.0.0:42801 при создании)
    #[arg(long)]
    listen: Option<SocketAddr>,

    /// Внешний HOST:PORT, доступный клиентам; если не указан — определяется локальный IPv4
    #[arg(long)]
    endpoint: Option<String>,

    /// Максимальное число одновременно подключённых участников (применяется при каждом запуске)
    #[arg(long, default_value_t = 253)]
    max_peers: usize,
}

#[tokio::main]
async fn main() {
    radrust::tls::init_crypto();
    let args = Args::parse();
    if let Err(err) = run(args).await {
        eprintln!("Ошибка RadRust Hub: {err:#}");
        std::process::exit(1);
    }
}

async fn run(args: Args) -> Result<()> {
    if args.max_peers == 0 || args.max_peers > 4096 {
        bail!("--max-peers должен быть от 1 до 4096");
    }
    let state_path = storage::server_file(&args.state);
    let existed = state_path.exists();
    let (state, listen): (ServerStateFile, SocketAddr) = if existed {
        let state: ServerStateFile = storage::read_json(&state_path)
            .with_context(|| format!("чтение состояния хаба {}", state_path.display()))?;
        if state.version != 1 {
            bail!("неподдерживаемая версия состояния хаба: {}", state.version);
        }
        if args.endpoint.is_some() {
            eprintln!(
                "[warn] Сеть уже создана: --endpoint и --name игнорируются, чтобы не нарушить сохранённый инвайт."
            );
        }
        let listen = match args.listen {
            Some(addr) => addr,
            None => state
                .listen
                .parse()
                .context("некорректный сохранённый адрес --listen")?,
        };
        (state, listen)
    } else {
        let listen = args
            .listen
            .unwrap_or_else(|| SocketAddr::from((Ipv4Addr::UNSPECIFIED, 42801)));
        let name = sanitize_name(&args.name, MAX_NETWORK_NAME_CHARS);
        if name.is_empty() {
            bail!("--name не может быть пустым");
        }
        let endpoint = match &args.endpoint {
            Some(endpoint) => endpoint.trim().to_string(),
            None if !listen.ip().is_unspecified() => listen.to_string(),
            None => format!("{}:{}", detect_local_ipv4(), listen.port()),
        };
        if !endpoint.contains(':')
            || endpoint.len() > 300
            || endpoint
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
        {
            bail!("--endpoint должен иметь вид HOST:PORT без пробелов");
        }
        let identity = TlsIdentity::generate().context("генерация TLS-удостоверения хаба")?;
        let mut config =
            HubConfig::new(name, random_bytes::<16>(), random_bytes::<32>(), &identity)
                .with_subnet(Ipv4Addr::new(10, 66, 0, 0), 16);
        config.open_join = true;
        let invite = config.invite_token(&endpoint)?;
        let state = ServerStateFile {
            version: 1,
            invite,
            listen: listen.to_string(),
            hub_key_der: URL_SAFE_NO_PAD.encode(&identity.key_der),
        };
        storage::write_json(&state_path, &state)
            .with_context(|| format!("сохранение состояния хаба {}", state_path.display()))?;
        (state, listen)
    };

    let invite = Invite::decode(&state.invite).context("повреждён сохранённый инвайт")?;
    let private_key = URL_SAFE_NO_PAD
        .decode(&state.hub_key_der)
        .context("повреждён приватный ключ хаба")?;
    let mut config = HubConfig::from_invite(&invite, private_key)?;
    config.max_peers = args.max_peers;
    // The hosting CLI is an address-based room: clients only need this
    // machine's IP/domain and port. Legacy invite clients continue to work.
    config.open_join = true;
    let hub = server::bind_hub(config, listen)
        .await
        .with_context(|| format!("не удалось занять UDP-адрес {listen}"))?;
    // The state directory holds the hub's private TLS key. Keep it private
    // on Unix; Windows ACLs already follow the user profile by default.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(metadata) = std::fs::metadata(&args.state) {
            let mut permissions = metadata.permissions();
            permissions.set_mode(0o700);
            let _ = std::fs::set_permissions(&args.state, permissions);
        }
    }

    println!(
        "RadRust Hub {} — CLI-сервер сети (комната по IP/домену)",
        env!("CARGO_PKG_VERSION")
    );
    println!(
        "  Платформа:   {} / {} (Windows GUI подключается по сети)",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    if existed {
        println!("  Состояние:   загружена существующая сеть");
    } else {
        println!("  Состояние:   новая сеть создана и сохранена");
    }
    println!("  Название:    {}", hub.config().network_name);
    println!("  UDP bind:    {}", hub.local_addr);
    println!("  Endpoint:    {}", invite.hub_endpoint);
    println!("  Подсеть:     10.66.0.0/16, IPv4, MTU 1200");
    println!(
        "  Лимит:       до {} участников одновременно",
        hub.config().max_peers
    );
    println!("  Шифрование:  QUIC/TLS 1.3; GUI закрепляет сертификат этого сервера при первом добавлении");
    println!("  Состояние:   {}", state_path.display());
    println!();
    println!("АДРЕС СЕТИ ДЛЯ КЛИЕНТОВ — сообщите его участникам:");
    println!("  {}", invite.hub_endpoint);
    println!();
    println!("В GUI RadRust нажмите «Добавить сеть» и введите этот IP или домен.");
    println!(
        "Порт можно не указывать, если используется стандартный {}.",
        hub.local_addr.port()
    );
    println!("Один запущенный экземпляр radrust-hub = одна комната. Для разных комнат");
    println!("запустите несколько экземпляров с разными --state, --listen и --name.");
    println!("Комната открытая: подключаться может любой, кто знает этот адрес и порт.");
    println!(
        "На сервере должны быть разрешены входящие UDP-пакеты на порт {}.",
        hub.local_addr.port()
    );
    println!("Файл server.json содержит приватный ключ хаба — не передавайте его и не публикуйте.");
    println!("Нажмите Ctrl+C, чтобы остановить хаб.");

    wait_for_shutdown().await?;
    println!("\nОстановка RadRust Hub…");
    hub.shutdown().await;
    println!("Хаб остановлен. Сеть сохранена; запустите бинарник с тем же --state, чтобы поднять её снова.");
    Ok(())
}

#[cfg(unix)]
async fn wait_for_shutdown() -> Result<()> {
    use tokio::signal::unix::{signal, SignalKind};
    let mut terminate = signal(SignalKind::terminate()).context("подписка на SIGTERM")?;
    let mut interrupt = signal(SignalKind::interrupt()).context("подписка на SIGINT")?;
    tokio::select! {
        _ = terminate.recv() => {}
        _ = interrupt.recv() => {}
    }
    Ok(())
}

#[cfg(not(unix))]
async fn wait_for_shutdown() -> Result<()> {
    tokio::signal::ctrl_c()
        .await
        .context("не удалось ожидать Ctrl+C")?;
    Ok(())
}

fn detect_local_ipv4() -> Ipv4Addr {
    let Ok(socket) = std::net::UdpSocket::bind("0.0.0.0:0") else {
        return Ipv4Addr::LOCALHOST;
    };
    if socket.connect("8.8.8.8:80").is_err() {
        return Ipv4Addr::LOCALHOST;
    }
    match socket.local_addr() {
        Ok(addr) => match addr.ip() {
            std::net::IpAddr::V4(ip) => ip,
            _ => Ipv4Addr::LOCALHOST,
        },
        Err(_) => Ipv4Addr::LOCALHOST,
    }
}

// A tiny extension so this binary can request the documented default subnet
// without exposing mutable configuration internals.
trait HubConfigExt {
    fn with_subnet(self, base: Ipv4Addr, prefix_len: u8) -> Self;
}

impl HubConfigExt for HubConfig {
    fn with_subnet(mut self, base: Ipv4Addr, prefix_len: u8) -> Self {
        self.subnet_base = base;
        self.prefix_len = prefix_len;
        self
    }
}
