use std::{
    collections::BTreeSet,
    fs,
    io::{self, IsTerminal},
    path::Path,
    time::Duration,
};

use clap::{Args, Parser, Subcommand, ValueEnum};
use clex::{
    blacklist, config,
    crypto::load_or_create_identity,
    daemon::{self, ipc},
    pairing::{self, Discovery},
};
use inquire::{InquireError, MultiSelect, Password, Select, Text, validator::Validation};
use shared::{BlacklistRule, PeerId, PeerMode};
use tokio::net::TcpListener;
use zeroize::Zeroizing;

#[derive(Parser)]
#[command(name = "clex", about, version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Start background clipboard synchronization.
    Start,
    /// Stop the running service.
    Stop,
    /// Temporarily suppress clipboard synchronization.
    Pause,
    /// Resume clipboard synchronization.
    Resume,
    /// Show the service state and peer counts.
    Status,
    /// List saved devices, their connection status and direction.
    Peers,
    /// Manage applications excluded from clipboard synchronization.
    Blacklist {
        #[command(subcommand)]
        command: BlacklistCommand,
    },
    #[command(hide = true)]
    Daemon,
    /// Connect saved devices or pair with a new device.
    Connect {
        /// Name of a saved device. Omit to open the device menu.
        name: Option<String>,
        /// Clipboard synchronization direction when pairing with a new device.
        #[arg(long, default_value_t = Mode::Bidirectional, value_enum)]
        mode: Mode,
    },
    /// Disconnect saved devices and retain their keys.
    Disconnect {
        /// Name of a saved device. Omit to choose connected devices.
        name: Option<String>,
    },
}

#[derive(Subcommand)]
enum BlacklistCommand {
    /// Search for applications or processes and add selected matches.
    Add(RuleArgs),
    /// List exclusions.
    List,
    /// Remove an exact saved rule.
    Remove(RuleArgs),
}

#[derive(Args)]
struct RuleArgs {
    #[cfg_attr(target_os = "macos", arg(required_unless_present = "bundle"))]
    #[cfg_attr(not(target_os = "macos"), arg(required = true))]
    query: Option<String>,
    /// Use an exact macOS bundle identifier.
    #[cfg(target_os = "macos")]
    #[arg(long, conflicts_with = "query")]
    bundle: Option<String>,
}

impl RuleArgs {
    fn rule(self) -> io::Result<BlacklistRule> {
        #[cfg(target_os = "macos")]
        if let Some(bundle) = self.bundle {
            return Ok(BlacklistRule::BundleId(nonempty(bundle)?));
        }
        let query = self
            .query
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "a name is required"))?;
        Ok(BlacklistRule::Name(nonempty(query)?))
    }
}

fn nonempty(value: String) -> io::Result<String> {
    let value = value.trim();
    if value.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "blacklist rule cannot be empty",
        ));
    }
    Ok(value.to_owned())
}

#[derive(Clone, Copy, ValueEnum)]
enum Mode {
    Bidirectional,
    SendOnly,
    ReceiveOnly,
}

impl From<Mode> for PeerMode {
    fn from(mode: Mode) -> Self {
        match mode {
            Mode::Bidirectional => Self::Bidirectional,
            Mode::SendOnly => Self::SendOnly,
            Mode::ReceiveOnly => Self::ReceiveOnly,
        }
    }
}

fn main() -> io::Result<()> {
    let directory = config::directory()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(run(Cli::parse().command, &directory));
    runtime.shutdown_timeout(Duration::from_millis(250));
    result
}

async fn run(command: Command, directory: &Path) -> io::Result<()> {
    use ipc::Command as Request;
    match command {
        Command::Daemon => daemon::run(directory).await,
        Command::Start => {
            display(daemon::start(directory).await?)?;
            if interactive() {
                select_devices(directory, DeviceMenu::Start, PeerMode::default()).await?;
            }
            Ok(())
        }
        Command::Status => service_command(directory, Request::Status).await,
        Command::Stop => service_command(directory, Request::Stop).await,
        Command::Pause => service_command(directory, Request::Pause).await,
        Command::Resume => service_command(directory, Request::Resume).await,
        Command::Blacklist { command } => run_blacklist(directory, command).await,
        Command::Peers => list_peers(directory).await,
        Command::Connect { name, mode } => {
            if name.is_none() {
                require_terminal()?;
            }
            display(daemon::start(directory).await?)?;
            if let Some(name) = name {
                pairing::set_connected(&directory.join("peers"), &name, true)?;
                reload(directory).await
            } else {
                select_devices(directory, DeviceMenu::Connect, mode.into()).await
            }
        }
        Command::Disconnect { name } => {
            if let Some(name) = name {
                pairing::set_connected(&directory.join("peers"), &name, false)?;
                reload(directory).await
            } else {
                select_devices(directory, DeviceMenu::Disconnect, PeerMode::default()).await
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DeviceMenu {
    Start,
    Connect,
    Disconnect,
}

fn saved_peers(directory: &Path) -> io::Result<Vec<(PeerId, pairing::PeerRecord)>> {
    let mut peers: Vec<_> = pairing::load_peers(&directory.join("peers"))?
        .into_iter()
        .collect();
    peers.sort_by(|(_, first), (_, second)| first.name.cmp(&second.name));
    Ok(peers)
}

async fn select_devices(directory: &Path, menu: DeviceMenu, mode: PeerMode) -> io::Result<()> {
    require_terminal()?;
    let mut peers = saved_peers(directory)?;
    if menu == DeviceMenu::Connect && peers.is_empty() {
        run_pair(directory, mode).await?;
        return reload(directory).await;
    }
    if menu == DeviceMenu::Disconnect {
        peers.retain(|(_, record)| record.connected);
    }
    let mut names: Vec<_> = peers
        .iter()
        .map(|(_, record)| record.name.as_str())
        .collect();
    if menu != DeviceMenu::Disconnect {
        names.push("+ Новое устройство...");
    } else if names.is_empty() {
        println!("Подключённых устройств нет.");
        return Ok(());
    }

    let defaults: Vec<_> = peers
        .iter()
        .enumerate()
        .filter_map(|(index, (_, record))| {
            (menu == DeviceMenu::Start && record.connected).then_some(index)
        })
        .collect();
    let prompt = match menu {
        DeviceMenu::Start => "Устройства для синхронизации",
        DeviceMenu::Connect => "Подключить устройства",
        DeviceMenu::Disconnect => "Отключить устройства",
    };
    let selection = MultiSelect::new(prompt, names)
        .with_default(&defaults)
        .with_help_message("Пробел — отметить, Enter — подтвердить")
        .raw_prompt_skippable();
    let selection = match selection {
        Ok(Some(selection)) => selection,
        Ok(None) | Err(InquireError::OperationInterrupted) => return Ok(()),
        Err(error) => return Err(io::Error::other(error)),
    };
    let selected: BTreeSet<_> = selection.into_iter().map(|item| item.index).collect();
    let changes: Vec<_> = peers
        .iter()
        .enumerate()
        .filter_map(|(index, (id, record))| {
            let connected = match menu {
                DeviceMenu::Start => selected.contains(&index),
                DeviceMenu::Connect if selected.contains(&index) => true,
                DeviceMenu::Disconnect if selected.contains(&index) => false,
                _ => return None,
            };
            (record.connected != connected).then_some((*id, connected))
        })
        .collect();
    if !changes.is_empty() {
        let saved = pairing::set_connections(&directory.join("peers"), &changes);
        let reloaded = reload(directory).await;
        saved.and(reloaded)?;
    } else if menu == DeviceMenu::Connect && selected.iter().any(|&index| index < peers.len()) {
        reload(directory).await?;
    }
    if menu != DeviceMenu::Disconnect && selected.contains(&peers.len()) {
        run_pair(directory, mode).await?;
        reload(directory).await?;
    }
    Ok(())
}

async fn list_peers(directory: &Path) -> io::Result<()> {
    for (id, record) in saved_peers(directory)? {
        let mode = match record.mode {
            PeerMode::Bidirectional => "bidirectional",
            PeerMode::SendOnly => "send-only",
            PeerMode::ReceiveOnly => "receive-only",
        };
        let status = if record.connected {
            match ipc::call(directory, ipc::Command::PeerStatus(id)).await {
                Ok(ipc::Reply::PeerStatus { online: true }) => "connected",
                Ok(ipc::Reply::PeerStatus { online: false }) => "offline",
                Ok(ipc::Reply::Error(message)) => return Err(io::Error::other(message)),
                Ok(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "unexpected peer status reply",
                    ));
                }
                Err(error) if daemon::offline(&error) => "offline",
                Err(error) => return Err(error),
            }
        } else {
            "disconnected"
        };
        println!("{}  {status}  {mode}", record.name);
    }
    Ok(())
}

async fn run_blacklist(directory: &Path, command: BlacklistCommand) -> io::Result<()> {
    match command {
        BlacklistCommand::List => {
            for rule in config::load(directory)?.blacklist {
                match rule {
                    BlacklistRule::Name(name) => println!("{name}"),
                    BlacklistRule::BundleId(id) => println!("--bundle {id}"),
                }
            }
            return Ok(());
        }
        BlacklistCommand::Add(input) => {
            let rules = match input.rule()? {
                BlacklistRule::Name(query) => blacklist::select(&query)?,
                rule @ BlacklistRule::BundleId(_) => vec![rule],
            };
            if rules.is_empty() {
                return Ok(());
            }
            println!("Added {} rule(s)", blacklist::add(directory, rules)?);
        }
        BlacklistCommand::Remove(input) => {
            let removed = blacklist::remove(directory, &input.rule()?)?;
            println!("Removed {} rule(s)", usize::from(removed));
        }
    }
    reload(directory).await
}

async fn reload(directory: &Path) -> io::Result<()> {
    match ipc::call(directory, ipc::Command::Reload).await {
        Ok(reply) => display(reply),
        Err(error) if daemon::offline(&error) => Ok(()),
        Err(error) => Err(error),
    }
}

async fn service_command(directory: &Path, command: ipc::Command) -> io::Result<()> {
    let allow_stopped = matches!(command, ipc::Command::Status | ipc::Command::Stop);
    match ipc::call(directory, command).await {
        Ok(reply) => display(reply),
        Err(error) if daemon::offline(&error) && allow_stopped => display(ipc::Reply::Stopped),
        Err(error) if daemon::offline(&error) => Err(io::Error::new(
            io::ErrorKind::NotConnected,
            "Clex is stopped",
        )),
        Err(error) => Err(error),
    }
}

fn display(reply: ipc::Reply) -> io::Result<()> {
    match reply {
        ipc::Reply::Status {
            paused,
            configured,
            connected,
        } => {
            let state = if paused { "paused" } else { "running" };
            println!("{state} · peers connected {connected}, configured {configured}");
        }
        ipc::Reply::Stopped => println!("stopped"),
        ipc::Reply::Reloaded => {}
        ipc::Reply::PeerStatus { online } => {
            println!("{}", if online { "online" } else { "offline" })
        }
        ipc::Reply::Error(message) => return Err(io::Error::other(message)),
    }
    Ok(())
}

async fn run_pair(config: &Path, mode: PeerMode) -> io::Result<()> {
    require_terminal()?;
    fs::create_dir_all(config)?;
    let identity = load_or_create_identity(&config.join("identity"))?;
    let own_id = identity.verifying_key().to_bytes();
    let hostname = hostname::get()?.to_string_lossy().trim().to_owned();
    if !pairing::valid_hostname(&hostname) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Некорректное имя этого устройства",
        ));
    }

    let discovery = Discovery::start()?;
    let mut peers = discovery.waiting_peers(own_id, Duration::from_millis(1200))?;
    let (socket, code, role) = if peers.is_empty() {
        let listener = TcpListener::bind("0.0.0.0:0").await?;
        let code = pairing::generate_code()?;
        discovery.announce(own_id, listener.local_addr()?.port(), &hostname)?;
        println!("Код подключения: {}", code.as_str());
        let (socket, _) =
            tokio::time::timeout(Duration::from_secs(120), listener.accept()).await??;
        let socket = socket.into_std()?;
        socket.set_nonblocking(false)?;
        (socket, code, pairing::PairingRole::Host)
    } else {
        let peer = if peers.len() == 1 {
            peers.pop()
        } else {
            Select::new("Выберите устройство", peers)
                .prompt_skippable()
                .map_err(io::Error::other)?
        };
        let Some(peer) = peer else {
            return Ok(());
        };
        let socket = peer.connect()?;
        let prompt = format!("Введите 6-значный код с устройства {}", peer.hostname);
        let code = Password::new(&prompt)
            .without_confirmation()
            .with_validator(|code: &str| {
                Ok(
                    if code.len() == 6 && code.bytes().all(|byte| byte.is_ascii_digit()) {
                        Validation::Valid
                    } else {
                        Validation::Invalid("Введите шесть цифр".into())
                    },
                )
            })
            .prompt_skippable()
            .map_err(io::Error::other)?;
        let Some(code) = code else {
            return Ok(());
        };
        (
            socket,
            Zeroizing::new(code),
            pairing::PairingRole::Joiner { expected: peer.id },
        )
    };
    drop(discovery);
    let (peer, remote_hostname) = pairing::handshake(socket, &identity, &hostname, &code, role)?;
    drop(code);
    let peers_dir = config.join("peers");
    loop {
        let name = Text::new("Имя устройства")
            .with_default(&remote_hostname)
            .prompt_skippable()
            .map_err(io::Error::other)?;
        let Some(name) = name else {
            return Ok(());
        };
        let name = name.trim();
        if name.is_empty() || name.chars().any(char::is_control) {
            eprintln!("Введите читаемое имя устройства");
            continue;
        }
        let record = pairing::PeerRecord {
            name: name.to_owned(),
            mode,
            connected: true,
        };
        match pairing::save_peer(&peers_dir, peer, &record) {
            Ok(()) => {
                println!("Устройство сохранено: {name}");
                return Ok(());
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                eprintln!("Имя {name:?} уже занято. Введите другое имя.");
            }
            Err(error) => return Err(error),
        }
    }
}

fn interactive() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}

fn require_terminal() -> io::Result<()> {
    if interactive() {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Требуется интерактивный терминал",
        ))
    }
}
