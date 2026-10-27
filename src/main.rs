use chrono::Utc;
use crossbeam_channel::{bounded, tick, unbounded, Receiver, Sender};
use defer_lite::defer;
use game_server::{Broadcast, TickableNpcSynchronization};
use parking_lot::{Mutex, MutexGuard, RwLock, RwLockReadGuard};
use protocol::{BufferSize, DisconnectReason, MAX_BUFFER_SIZE};
use serde::de::IgnoredAny;
use serde::Deserialize;
use std::cell::Cell;
use std::fs::{File, OpenOptions};
use std::io::{Error, Write};
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use std::{env, panic, process};

use crate::channel_manager::{ChannelManager, ReceiveResult};
use crate::game_server::GameServer;
use crate::protocol::Channel;

mod channel_manager;
mod card_assault;
mod database;
mod game_server;
mod http;
mod persistence;
mod protocol;
mod session_monitor;

thread_local! {
    pub static PROCESSED_CLIENT_ADDR: Cell<Option<SocketAddr>> = const { Cell::new(None) };
    pub static PROCESSED_CLIENT_GUID: Cell<Option<u32>> = const { Cell::new(None) };
}

pub fn log_info(message: &str) {
    let client = if let Some(addr) = PROCESSED_CLIENT_ADDR.get() {
        format!(" [client={}]", addr)
    } else {
        "".to_string()
    };
    let guid = if let Some(guid) = PROCESSED_CLIENT_GUID.get() {
        format!(" [guid={}]", guid)
    } else {
        "".to_string()
    };
    let line = format!("{}{}{}\t{}", Utc::now().to_rfc3339(), client, guid, message);
    println!("{}", line);
    LOG_FILE.lock().write_line(&line);
}

struct RotatingLog {
    path: PathBuf,
    max_bytes: u64,
    max_files: usize,
    file: Option<File>,
    written: u64,
}

impl RotatingLog {
    fn new() -> Self {
        let dir = env::var("CWA_LOG_DIR").unwrap_or_else(|_| "logs".to_string());
        let max_mb: u64 = env::var("CWA_LOG_MAX_MB")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(20)
            .max(1);
        let max_files: usize = env::var("CWA_LOG_MAX_FILES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(5)
            .max(1);
        let _ = std::fs::create_dir_all(&dir);
        let mut log = RotatingLog {
            path: Path::new(&dir).join("server.log"),
            max_bytes: max_mb.saturating_mul(1024 * 1024),
            max_files,
            file: None,
            written: 0,
        };
        log.open();
        log
    }

    fn open(&mut self) {
        match OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        {
            Ok(f) => {
                self.written = f.metadata().map(|m| m.len()).unwrap_or(0);
                self.file = Some(f);
            }
            Err(_) => self.file = None,
        }
    }

    fn numbered(&self, n: usize) -> PathBuf {
        self.path.with_file_name(format!("server.log.{}", n))
    }

    fn rotate(&mut self) {
        self.file = None;
        let _ = std::fs::remove_file(self.numbered(self.max_files));
        for i in (1..self.max_files).rev() {
            let dst = self.numbered(i + 1);
            let _ = std::fs::remove_file(&dst);
            let _ = std::fs::rename(self.numbered(i), dst);
        }
        let _ = std::fs::remove_file(self.numbered(1));
        let _ = std::fs::rename(&self.path, self.numbered(1));
        self.written = 0;
        self.open();
    }

    fn write_line(&mut self, line: &str) {
        if self.file.is_none() {
            self.open();
            if self.file.is_none() {
                return;
            }
        }
        let bytes = line.len() as u64 + 1;
        if self.written > 0 && self.written.saturating_add(bytes) > self.max_bytes {
            self.rotate();
        }
        if let Some(f) = self.file.as_mut() {
            if writeln!(f, "{}", line).is_ok() {
                let _ = f.flush();
                self.written = self.written.saturating_add(bytes);
            }
        }
    }
}

static LOG_FILE: LazyLock<Mutex<RotatingLog>> = LazyLock::new(|| Mutex::new(RotatingLog::new()));

static DEBUG_ENABLED: LazyLock<bool> = LazyLock::new(|| {
    env::var("RUST_LOG")
        .map(|value| value.to_lowercase() == "debug")
        .unwrap_or_default()
});

pub fn log_debug(message: &str) {
    if *DEBUG_ENABLED {
        log_info(message);
    }
}

pub static DB_RUNTIME_THREADS: std::sync::OnceLock<usize> = std::sync::OnceLock::new();

pub static DB_RUNTIME: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
    let worker_threads = DB_RUNTIME_THREADS.get().copied().unwrap_or(3).max(1);
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(worker_threads)
        .enable_all()
        .thread_name("cwa-persist")
        .build()
        .expect("Failed to build shared persistence runtime")
});

#[macro_export]
macro_rules! info {
    () => {
        $crate::log_info("");
    };
    ($($arg:tt)*) => {{
        $crate::log_info(&format!($($arg)*))
    }};
}

#[macro_export]
macro_rules! debug {
    () => {
        $crate::log_debug("");
    };
    ($($arg:tt)*) => {{
        $crate::log_debug(&format!($($arg)*))
    }};
}

#[derive(Debug)]
pub enum ConfigError {
    Io(Error),
    Deserialize(serde_yaml::Error),
    ConstraintViolated(String),
    Database(String),
    ParseError(String),
}

impl From<Error> for ConfigError {
    fn from(value: Error) -> Self {
        ConfigError::Io(value)
    }
}

impl From<serde_yaml::Error> for ConfigError {
    fn from(value: serde_yaml::Error) -> Self {
        ConfigError::Deserialize(value)
    }
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConfigError::Io(e) => write!(f, "IO Error: {}", e),
            ConfigError::Deserialize(e) => write!(f, "Deserialize Error: {}", e),
            ConfigError::ConstraintViolated(msg) => write!(f, "Constraint Violated: {}", msg),
            ConfigError::Database(msg) => write!(f, "Database Error: {}", msg),
            ConfigError::ParseError(msg) => write!(f, "Parse Error: {}", msg),
        }
    }
}

fn main() {
    let default_hook = panic::take_hook();
    panic::set_hook(Box::new(move |panic_info| {
        let msg = format!("PANIC: {}", panic_info);
        eprintln!("{}", msg);
        log_info(&msg);

        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open("logs/crash.log")
        {
            let _ = writeln!(f, "[{}] {}", Utc::now(), msg);
        }
        default_hook(panic_info);
        process::exit(1);
    }));

    let config_dir = Path::new("config");
    let server_options =
        Arc::new(load_server_options(config_dir).expect("Unable to read server options"));
    server_options.validate();

    let _ = DB_RUNTIME_THREADS.set(server_options.db_runtime_threads.max(1));

    DB_RUNTIME.spawn(http::start(
        server_options.bind_ip,
        server_options.https_port,
        config_dir,
        Path::new("config/custom_assets"),
        PathBuf::from(".asset_cache"),
    ));
    let socket = UdpSocket::bind(SocketAddr::new(
        server_options.bind_ip,
        server_options.udp_port,
    ))
    .expect("couldn't bind to socket");

    let channel_manager = RwLock::new(ChannelManager::new(server_options.max_sessions));

    let game_server = DB_RUNTIME.block_on(async {
        match GameServer::new_with_api(config_dir).await {
            Ok(server) => {
                info!("Successfully loaded game data via the persistence API");
                server
            }
            Err(e) => {
                info!("Failed full load via the persistence API: {}. Trying catalog-only mode.", e);
                match GameServer::new_catalog_only(config_dir).await {
                    Ok(server) => {
                        info!("Loaded catalog-only game data via the persistence API");
                        server
                    }
                    Err(e) => {
                        info!("Failed to load via the persistence API: {}. Falling back to YAML files.", e);
                        GameServer::new(config_dir).unwrap()
                    }
                }
            }
        }
    });

    let channel_manager_arc = Arc::new(channel_manager);
    let socket_arc = Arc::new(socket);
    let game_server_arc = Arc::new(game_server);
    let bridge_game=game_server_arc.clone();
    DB_RUNTIME.spawn(async move {
        if let Err(e)=card_assault::bridge::serve(bridge_game).await {
            info!("Card Assault world bridge could not start: {}",e);
        }
    });

    let (client_enqueue, client_dequeue) = bounded(server_options.max_sessions);
    let mut threads = spawn_receive_threads(
        server_options.receive_threads,
        &channel_manager_arc,
        &socket_arc,
        client_enqueue.clone(),
        MAX_BUFFER_SIZE,
        &server_options,
        &game_server_arc,
    );
    threads.append(&mut spawn_process_threads(
        server_options.process_threads,
        &channel_manager_arc,
        &socket_arc,
        client_enqueue.clone(),
        client_dequeue,
        server_options.clone(),
        &game_server_arc,
    ));

    let chunk_tick_dequeue = tick(Duration::from_millis(
        server_options.chunk_tick_period_millis,
    ));
    spawn_chunk_tick_threads(
        &channel_manager_arc,
        chunk_tick_dequeue,
        client_enqueue.clone(),
        &server_options,
        &game_server_arc,
    );

    let matchmaking_tick_dequeue = tick(Duration::from_millis(
        server_options.matchmaking_tick_period_millis,
    ));
    spawn_matchmaking_tick_thread(
        &channel_manager_arc,
        matchmaking_tick_dequeue,
        client_enqueue.clone(),
        &server_options,
        &game_server_arc,
    );

    let mainigame_tick_dequeue = tick(Duration::from_millis(
        server_options.minigame_tick_period_millis,
    ));
    spawn_minigame_tick_threads(
        &channel_manager_arc,
        mainigame_tick_dequeue,
        client_enqueue.clone(),
        &server_options,
        &game_server_arc,
    );

    let cleanup_tick_dequeue = tick(Duration::from_millis(
        server_options.channel_cleanup_period_millis,
    ));
    spawn_cleanup_thread(
        &channel_manager_arc,
        &socket_arc,
        cleanup_tick_dequeue,
        client_enqueue.clone(),
        &server_options,
        &game_server_arc,
    );

    session_monitor::spawn(game_server_arc.clone(), channel_manager_arc.clone(), socket_arc.clone());

    let database_sync_dequeue = tick(Duration::from_millis(5000));
    spawn_database_sync_thread(database_sync_dequeue, &game_server_arc);

    {
        let channel_manager = channel_manager_arc.clone();
        let client_enqueue = client_enqueue.clone();
        let server_options = server_options.clone();
        let game_server = game_server_arc.clone();
        thread::spawn(move || {
            let timer = tick(Duration::from_secs(30));
            let mut sent_days = std::collections::BTreeMap::new();
            loop {
                timer.recv().expect("Daily reset tick channel disconnected");
                let mut broadcasts = game_server::handlers::daily::refresh_online(&game_server, &mut sent_days);
                broadcasts.extend(game_server::handlers::world_reward::retry_online(&game_server));
                channel_manager.read().broadcast(client_enqueue.clone(), broadcasts, &server_options);
            }
        });
    }

    let fixture_tick_dequeue = tick(Duration::from_millis(500));
    {
        let channel_manager = channel_manager_arc.clone();
        let client_enqueue = client_enqueue.clone();
        let server_options = server_options.clone();
        thread::spawn(move || loop {
            if fixture_tick_dequeue.recv().is_err() {
                break;
            }
            let broadcasts = crate::game_server::handlers::housing::drain_fixture_batches();
            if !broadcasts.is_empty() {
                channel_manager.read().broadcast(
                    client_enqueue.clone(),
                    broadcasts,
                    &server_options,
                );
            }

            let highscore_broadcasts =
                crate::game_server::handlers::housing::drain_highscore_batches();
            if !highscore_broadcasts.is_empty() {
                channel_manager.read().broadcast(
                    client_enqueue.clone(),
                    highscore_broadcasts,
                    &server_options,
                );
            }
        });
    }

    if std::env::var("CWA_CARD_ASSAULT_ENABLED").as_deref() == Ok("1") {
        let channel_manager = channel_manager_arc.clone();
        let client_enqueue = client_enqueue.clone();
        let server_options = server_options.clone();
        let game_server = game_server_arc.clone();
        thread::spawn(move || {
            let timer = tick(Duration::from_millis(500));
            while timer.recv().is_ok() {
                let mut broadcasts = crate::card_assault::redemption::process_pending(&game_server);
                broadcasts.extend(crate::card_assault::inventory_view::refresh_pending(&game_server));
                if !broadcasts.is_empty() {
                    channel_manager.read().broadcast(client_enqueue.clone(), broadcasts, &server_options);
                }
            }
        });
    }

    let player_count_dequeue = tick(Duration::from_millis(60_000));
    thread::spawn(move || loop {
        if player_count_dequeue.recv().is_err() {
            break;
        }
        let online = crate::game_server::handlers::uchat_handler::ONLINE_PLAYERS.count();
        info!("Players online: {}", online);
    });

    for thread in threads {
        thread.join().expect("Thread exited with error");
    }
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerOptions {
    #[serde(default)]
    pub comment: IgnoredAny,
    #[serde(default = "default_bind_ip")]
    pub bind_ip: IpAddr,
    pub udp_port: u16,
    pub https_port: u16,
    pub crc_length: u8,
    pub allow_packet_compression: bool,
    pub receive_threads: u16,
    pub process_threads: u16,

    #[serde(default = "default_db_runtime_threads")]
    pub db_runtime_threads: usize,
    pub max_sessions: usize,
    pub process_packets_per_cycle: u8,
    pub send_packets_per_cycle: u8,
    pub packet_recency_limit: u16,
    pub max_received_packets_queued: usize,
    pub max_unacknowledged_packets_queued: usize,
    pub max_defragmented_packet_bytes: u32,
    pub default_millis_until_resend: u64,
    pub max_round_trip_entries: usize,
    pub desired_resend_pct: u8,
    pub max_millis_until_resend: u64,
    pub chunk_tick_period_millis: u64,
    pub chunk_tick_threads: u16,
    pub matchmaking_tick_period_millis: u64,
    pub minigame_tick_period_millis: u64,
    pub minigame_tick_threads: u16,
    pub channel_cleanup_period_millis: u64,
    pub channel_inactive_timeout_millis: u64,
    pub min_client_version: Option<String>,
    pub max_client_version: Option<String>,
}

impl ServerOptions {
    fn validate(&self) {
        if self.crc_length > 4 || self.crc_length < 1 {
            panic!("crc_length must be between 1 and 4 (inclusive)");
        }

        if self.desired_resend_pct >= 100 {
            panic!("desired_resend_pct must be less than 100")
        }
    }

    fn allows_client_version(&self, client_version: &String) -> bool {
        if let Some(min) = &self.min_client_version {
            if client_version < min {
                return false;
            }
        }

        if let Some(max) = &self.max_client_version {
            if client_version > max {
                return false;
            }
        }

        true
    }
}

fn default_bind_ip() -> IpAddr {
    std::net::Ipv4Addr::UNSPECIFIED.into()
}

fn default_db_runtime_threads() -> usize {
    3
}

fn load_server_options(config_dir: &Path) -> Result<ServerOptions, ConfigError> {
    let mut file = File::open(config_dir.join("server.yaml"))?;
    Ok(serde_yaml::from_reader(&mut file)?)
}

fn spawn_receive_threads(
    threads: u16,
    channel_manager: &Arc<RwLock<ChannelManager>>,
    socket: &Arc<UdpSocket>,
    client_enqueue: Sender<SocketAddr>,
    initial_buffer_size: BufferSize,
    server_options: &Arc<ServerOptions>,
    game_server: &Arc<GameServer>,
) -> Vec<JoinHandle<()>> {
    (0..threads)
        .map(|_| {
            let channel_manager = channel_manager.clone();
            let socket = socket.clone();
            let client_enqueue = client_enqueue.clone();
            let server_options = server_options.clone();
            let game_server = game_server.clone();

            thread::spawn(move || loop {
                receive_once(
                    initial_buffer_size,
                    &channel_manager,
                    &socket,
                    &client_enqueue,
                    &server_options,
                    &game_server,
                );
            })
        })
        .collect()
}

fn receive_once(
    initial_buffer_size: BufferSize,
    channel_manager: &Arc<RwLock<ChannelManager>>,
    socket: &Arc<UdpSocket>,
    client_enqueue: &Sender<SocketAddr>,
    server_options: &Arc<ServerOptions>,
    game_server: &Arc<GameServer>,
) {
    let mut buf = [0; MAX_BUFFER_SIZE as usize];
    if let Ok((len, src)) = socket.recv_from(&mut buf) {
        let recv_data = &buf[0..len];

        loop {
            let read_handle = channel_manager.read();
            let receive_result =
                read_handle.receive(client_enqueue.clone(), &src, recv_data, server_options);
            if receive_result == ReceiveResult::CreateChannelFirst {
                info!("Creating channel for {}", src);
                drop(read_handle);

                let new_channel = Channel::new(
                    src,
                    initial_buffer_size,
                    server_options.packet_recency_limit,
                    Duration::from_millis(server_options.default_millis_until_resend),
                    server_options.max_round_trip_entries,
                    server_options.desired_resend_pct,
                    Duration::from_millis(server_options.max_millis_until_resend),
                );
                let mut write_handle = channel_manager.write();

                match write_handle.insert(&src, new_channel) {
                    Ok(possible_previous_channel) => {
                        if let Some(previous_channel) = possible_previous_channel {
                            info!("Client {} reconnected, dropping old channel", src);
                            if let Some(guid) = write_handle.guid(&src) {
                                let log_out_broadcasts = log_out_and_disconnect(
                                    Some(DisconnectReason::NewConnectionAttempt),
                                    guid,
                                    &[],
                                    previous_channel,
                                    game_server,
                                    socket,
                                    server_options,
                                );
                                write_handle.broadcast(
                                    client_enqueue.clone(),
                                    log_out_broadcasts,
                                    server_options,
                                );
                            }
                        }
                    }
                    Err(err) => {
                        info!(
                            "Could not create channel because maximum of {} channels was reached",
                            err.0
                        );
                        let channel: Mutex<Channel> = err.1.into();
                        disconnect(
                            Some(DisconnectReason::ConnectionRefused),
                            &[recv_data],
                            channel.lock(),
                            socket,
                            server_options,
                        );
                    }
                }
            } else {
                break;
            }
        }
    }
}

fn spawn_process_threads(
    threads: u16,
    channel_manager: &Arc<RwLock<ChannelManager>>,
    socket: &Arc<UdpSocket>,
    client_enqueue: Sender<SocketAddr>,
    client_dequeue: Receiver<SocketAddr>,
    server_options: Arc<ServerOptions>,
    game_server: &Arc<GameServer>,
) -> Vec<JoinHandle<()>> {
    (0..threads)
        .map(|_| {
            let channel_manager = channel_manager.clone();
            let socket = socket.clone();
            let server_options = server_options.clone();
            let game_server = game_server.clone();
            let client_enqueue = client_enqueue.clone();
            let client_dequeue = client_dequeue.clone();

            thread::spawn(move || loop {
                process_once(
                    &channel_manager,
                    &socket,
                    &server_options,
                    &game_server,
                    &client_dequeue,
                    &client_enqueue,
                );
            })
        })
        .collect()
}

fn process_once(
    channel_manager: &Arc<RwLock<ChannelManager>>,
    socket: &Arc<UdpSocket>,
    server_options: &Arc<ServerOptions>,
    game_server: &Arc<GameServer>,
    client_dequeue: &Receiver<SocketAddr>,
    client_enqueue: &Sender<SocketAddr>,
) {
    defer! { PROCESSED_CLIENT_ADDR.set(None) }
    defer! { PROCESSED_CLIENT_GUID.set(None) }

    let src = client_dequeue
        .recv()
        .expect("Tried to dequeue client after queue channel disconnected");
    PROCESSED_CLIENT_ADDR.set(Some(src));

    let mut channel_manager_read_handle = channel_manager.read();
    PROCESSED_CLIENT_GUID.set(channel_manager_read_handle.guid(&src));
    let mut channel_handle =
        if let Some(channel_handle) = lock_channel(&channel_manager_read_handle, &src) {
            channel_handle
        } else {
            return;
        };

    let packets_to_send = channel_manager_read_handle
        .send_next(&mut channel_handle, server_options.send_packets_per_cycle);
    send_packets(&packets_to_send, &src, socket);

    let packets_for_game_server = channel_manager_read_handle.process_next(
        &mut channel_handle,
        server_options.process_packets_per_cycle,
        server_options,
    );

    let mut broadcasts = Vec::new();
    for packet in packets_for_game_server {
        if let Some(guid) = channel_manager_read_handle.guid(&src) {
            let packet_size = packet.len();
            let packet_preview: Vec<u8> = packet.iter().take(48).cloned().collect();
            match game_server.process_packet(guid, packet) {
                Ok(mut new_broadcasts) => broadcasts.append(&mut new_broadcasts),
                Err(err) => {
                    if format!("{}", err).contains("Deserialize") {
                        info!(" DESERIALIZE ERROR for client {}: {}", src, err);
                        debug!(
                            "Packet size: {} bytes",
                            packet_size
                        );
                        if packet_preview.len() >= 2 {
                            let opcode = u16::from_le_bytes([packet_preview[0], packet_preview[1]]);
                            debug!("    OpCode: {} (0x{:x})", opcode, opcode);
                        }
                    } else if {
                        let s = format!("{}", err);
                        s.contains("UnknownOpCode") || s.contains("Unimplemented")
                    } {
                        debug!("Unable to process packet for client {}: {}", src, err);
                    } else {
                        info!("Unable to process packet for client {}: {}", src, err);
                    }
                }
            }
        } else {
            match game_server.authenticate(packet) {
                Ok((guid, client_version, client_ticket)) => {
                    if !server_options.allows_client_version(&client_version) {
                        info!(
                            "Disconnecting client {} that attempted to authenticate with disallowed version {}",
                            channel_handle.addr, client_version
                        );
                        disconnect(
                            Some(DisconnectReason::Application),
                            &[],
                            channel_handle,
                            socket,
                            server_options,
                        );
                        return;
                    }

                    drop(channel_handle);
                    drop(channel_manager_read_handle);

                    let mut channel_manager_write_handle = channel_manager.write();
                    if let Some(existing_channel) =
                        channel_manager_write_handle.authenticate(&src, guid)
                    {
                        info!("Client {} logged in as an already logged-in player {}, disconnecting existing client", src, guid);
                        broadcasts.append(&mut log_out_and_disconnect(
                            Some(DisconnectReason::NewConnectionAttempt),
                            guid,
                            &[],
                            existing_channel,
                            game_server,
                            socket,
                            server_options,
                        ));
                    }

                    match game_server.log_in(guid, Some(client_ticket)) {
                        Ok(mut log_in_broadcasts) => broadcasts.append(&mut log_in_broadcasts),
                        Err(err) => {
                            info!(
                                "Unable to log in player {} on client {}: {}",
                                guid, src, err
                            );
                            if let Some(channel) = channel_manager_write_handle.get_by_addr(&src) {
                                disconnect_or_log_err(
                                    &mut channel.lock(),
                                    DisconnectReason::Application,
                                    socket,
                                );
                            }
                        }
                    };
                    drop(channel_manager_write_handle);

                    channel_manager_read_handle = channel_manager.read();
                    channel_handle = if let Some(channel_handle) =
                        lock_channel(&channel_manager_read_handle, &src)
                    {
                        channel_handle
                    } else {
                        return;
                    };
                }
                Err(err) => {
                    info!("Unable to process login packet for client {}: {}", src, err);
                    disconnect_or_log_err(
                        &mut channel_handle,
                        DisconnectReason::Application,
                        socket,
                    );
                }
            }
        }
    }

    if channel_handle.needs_processing() {
        client_enqueue
            .send(src)
            .expect("Tried to enqueue client after queue channel disconnected");
    }

    drop(channel_handle);
    channel_manager_read_handle.broadcast(client_enqueue.clone(), broadcasts, server_options);
}

fn spawn_chunk_tick_threads(
    channel_manager: &Arc<RwLock<ChannelManager>>,
    chunk_tick_dequeue: Receiver<Instant>,
    client_enqueue: Sender<SocketAddr>,
    server_options: &Arc<ServerOptions>,
    game_server: &Arc<GameServer>,
) {
    let (chunks_enqueue, chunks_dequeue) = unbounded();
    let (done_enqueue, done_dequeue) = unbounded();

    for _ in 0..server_options.chunk_tick_threads {
        let chunks_dequeue = chunks_dequeue.clone();
        let done_enqueue = done_enqueue.clone();
        let client_enqueue = client_enqueue.clone();
        let channel_manager = channel_manager.clone();
        let server_options = server_options.clone();
        let game_server = game_server.clone();

        thread::spawn(move || loop {
            let (instance_guid, chunk, synchronization) = chunks_dequeue
                .recv()
                .expect("Chunk tick channel disconnected");
            let broadcasts = game_server.tick_single_chunk(
                Instant::now(),
                instance_guid,
                chunk,
                synchronization,
            );
            channel_manager
                .read()
                .broadcast(client_enqueue.clone(), broadcasts, &server_options);

            done_enqueue
                .send(())
                .expect("Chunk tick done channel disconnected");
        });
    }

    let game_server = game_server.clone();
    let combat_channel_manager = channel_manager.clone();
    let combat_client_enqueue = client_enqueue.clone();
    let combat_server_options = server_options.clone();

    thread::spawn(move || loop {
        chunk_tick_dequeue
            .recv()
            .expect("Chunk tick channel disconnected");

        let tasks = game_server.enqueue_tickable_chunks(
            TickableNpcSynchronization::Unsynchronized,
            chunks_enqueue.clone(),
        );
        let mut done_signals = 0;
        while done_signals < tasks {
            done_dequeue
                .recv()
                .expect("Chunk tick done channel disconnected");
            done_signals += 1;
        }

        let tasks = game_server.enqueue_tickable_chunks(
            TickableNpcSynchronization::Synchronized,
            chunks_enqueue.clone(),
        );
        let mut done_signals = 0;
        while done_signals < tasks {
            done_dequeue
                .recv()
                .expect("Chunk tick done channel disconnected");
            done_signals += 1;
        }

        let combat_broadcasts = game_server.tick_hostile_npcs(Instant::now());
        if !combat_broadcasts.is_empty() {
            combat_channel_manager.read().broadcast(
                combat_client_enqueue.clone(),
                combat_broadcasts,
                &combat_server_options,
            );
        }
    });
}

fn spawn_matchmaking_tick_thread(
    channel_manager: &Arc<RwLock<ChannelManager>>,
    matchmaking_tick_dequeue: Receiver<Instant>,
    client_enqueue: Sender<SocketAddr>,
    server_options: &Arc<ServerOptions>,
    game_server: &Arc<GameServer>,
) {
    let client_enqueue = client_enqueue.clone();
    let channel_manager = channel_manager.clone();
    let server_options = server_options.clone();
    let game_server = game_server.clone();

    thread::spawn(move || loop {
        matchmaking_tick_dequeue
            .recv()
            .expect("Matchmaking tick channel disconnected");

        let broadcasts = game_server.tick_matchmaking_groups();
        channel_manager
            .read()
            .broadcast(client_enqueue.clone(), broadcasts, &server_options);
    });
}

fn spawn_minigame_tick_threads(
    channel_manager: &Arc<RwLock<ChannelManager>>,
    minigame_tick_dequeue: Receiver<Instant>,
    client_enqueue: Sender<SocketAddr>,
    server_options: &Arc<ServerOptions>,
    game_server: &Arc<GameServer>,
) {
    let (minigames_enqueue, minigames_dequeue) = unbounded();
    let (done_enqueue, done_dequeue) = unbounded();

    for _ in 0..server_options.minigame_tick_threads {
        let minigames_dequeue = minigames_dequeue.clone();
        let done_enqueue = done_enqueue.clone();
        let client_enqueue = client_enqueue.clone();
        let channel_manager = channel_manager.clone();
        let server_options = server_options.clone();
        let game_server = game_server.clone();

        thread::spawn(move || loop {
            let group = minigames_dequeue
                .recv()
                .expect("Minigame tick channel disconnected");
            let broadcasts = game_server.tick_minigame(Instant::now(), group);
            channel_manager
                .read()
                .broadcast(client_enqueue.clone(), broadcasts, &server_options);

            done_enqueue
                .send(())
                .expect("Minigame tick done channel disconnected");
        });
    }

    let game_server = game_server.clone();

    thread::spawn(move || loop {
        minigame_tick_dequeue
            .recv()
            .expect("Minigame tick channel disconnected");

        let tasks = game_server.enqueue_tickable_minigames(minigames_enqueue.clone());
        let mut done_signals = 0;
        while done_signals < tasks {
            done_dequeue
                .recv()
                .expect("Minigame tick done channel disconnected");
            done_signals += 1;
        }
    });
}

fn spawn_cleanup_thread(
    channel_manager: &Arc<RwLock<ChannelManager>>,
    socket: &Arc<UdpSocket>,
    cleanup_tick_dequeue: Receiver<Instant>,
    client_enqueue: Sender<SocketAddr>,
    server_options: &Arc<ServerOptions>,
    game_server: &Arc<GameServer>,
) {
    let channel_inactive_timeout =
        Duration::from_millis(server_options.channel_inactive_timeout_millis);
    let channel_manager = channel_manager.clone();
    let socket = socket.clone();
    let client_enqueue = client_enqueue.clone();
    let server_options = server_options.clone();
    let game_server = game_server.clone();
    thread::spawn(move || loop {
        cleanup_once(
            &cleanup_tick_dequeue,
            channel_inactive_timeout,
            &channel_manager,
            &socket,
            &client_enqueue,
            &server_options,
            &game_server,
        );
    });
}

fn spawn_database_sync_thread(
    database_sync_dequeue: Receiver<Instant>,
    game_server: &Arc<GameServer>,
) {
    let game_server = game_server.clone();
    thread::spawn(move || loop {
        database_sync_once(&database_sync_dequeue, &game_server);
    });
}

fn database_sync_once(database_sync_dequeue: &Receiver<Instant>, game_server: &Arc<GameServer>) {
    database_sync_dequeue
        .recv()
        .expect("Database sync tick channel disconnected");

    if !game_server.has_player_database() {
        return;
    }

    match Ok::<&'static tokio::runtime::Runtime, std::io::Error>(&*crate::DB_RUNTIME) {
        Ok(rt) => {
            if let Err(e) = rt.block_on(game_server.sync_dirty_players()) {
                info!("Database sync error: {}", e);
            }
        }
        Err(e) => {
            info!("Failed to create Tokio runtime for database sync: {}", e);
        }
    }
}

fn cleanup_once(
    cleanup_tick_dequeue: &Receiver<Instant>,
    channel_inactive_timeout: Duration,
    channel_manager: &Arc<RwLock<ChannelManager>>,
    socket: &Arc<UdpSocket>,
    client_enqueue: &Sender<SocketAddr>,
    server_options: &Arc<ServerOptions>,
    game_server: &Arc<GameServer>,
) {
    cleanup_tick_dequeue
        .recv()
        .expect("Cleanup tick channel disconnected");
    let mut channel_manager_handle = channel_manager.write();
    let channels_to_disconnect = channel_manager_handle.drain_filter(|channel| {
        if channel.elapsed_since_last_receive() > channel_inactive_timeout {
            disconnect_or_log_err(channel, DisconnectReason::Timeout, socket);
        }
        !channel.connected()
    });

    let mut broadcasts = Vec::new();
    for (possible_guid, channel) in channels_to_disconnect {
        if let Some(guid) = possible_guid {
            broadcasts.append(&mut log_out_and_disconnect(
                None,
                guid,
                &[],
                channel,
                game_server,
                socket,
                server_options,
            ));
        }
    }

    channel_manager_handle.broadcast(client_enqueue.clone(), broadcasts, server_options);
}

fn lock_channel<'a>(
    channel_manager_read_handle: &'a RwLockReadGuard<ChannelManager>,
    addr: &'a SocketAddr,
) -> Option<MutexGuard<'a, Channel>> {
    channel_manager_read_handle
        .get_by_addr(addr)
        .map(|channel| channel.lock())
}

fn send_packet(buffer: &[u8], addr: &SocketAddr, socket: &Arc<UdpSocket>) {
    if let Err(err) = socket.send_to(buffer, addr) {
        info!("Unable to send packet to client {}: {}", addr, err);
    }
}

fn send_packets(packets: &[Vec<u8>], addr: &SocketAddr, socket: &Arc<UdpSocket>) {
    packets
        .iter()
        .for_each(|packet| send_packet(packet, addr, socket))
}

fn disconnect_or_log_err(
    channel_handle: &mut MutexGuard<Channel>,
    disconnect_reason: DisconnectReason,
    socket: &Arc<UdpSocket>,
) {
    match channel_handle.disconnect(disconnect_reason) {
        Ok(disconnect_packets) => send_packets(&disconnect_packets, &channel_handle.addr, socket),
        Err(err) => info!(
            "Unable to serialize disconnect packet for client {}: {:?}",
            channel_handle.addr, err
        ),
    }
}

fn disconnect(
    reason_override: Option<DisconnectReason>,
    packets_to_process_first: &[&[u8]],
    mut channel_handle: MutexGuard<Channel>,
    socket: &Arc<UdpSocket>,
    server_options: &Arc<ServerOptions>,
) {
    packets_to_process_first.iter().for_each(|packet| {
        if let Err(err) = channel_handle.receive(packet, server_options) {
            info!(
                "Couldn't deserialize packet while processing disconnect for client {}: {:?}",
                channel_handle.addr, err
            );
        }
    });
    channel_handle.process_all(server_options);

    let disconnect_reason = reason_override
        .or(channel_handle.disconnect_reason)
        .unwrap_or(DisconnectReason::Unknown);
    disconnect_or_log_err(&mut channel_handle, disconnect_reason, socket);
}

fn log_out_and_disconnect(
    reason_override: Option<DisconnectReason>,
    guid: u32,
    packets_to_process_first: &[&[u8]],
    channel: Mutex<Channel>,
    game_server: &Arc<GameServer>,
    socket: &Arc<UdpSocket>,
    server_options: &Arc<ServerOptions>,
) -> Vec<Broadcast> {
    disconnect(
        reason_override,
        packets_to_process_first,
        channel.lock(),
        socket,
        server_options,
    );
    match game_server.log_out(guid) {
        Ok(log_out_broadcasts) => log_out_broadcasts,
        Err(err) => {
            info!("Unable to log out existing player {}: {}", guid, err);
            Vec::new()
        }
    }
}
