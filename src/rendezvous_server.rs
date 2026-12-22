use crate::common::*;
use crate::peer::*;
use hbb_common::{
    allow_err, bail,
    bytes::{Bytes, BytesMut},
    bytes_codec::BytesCodec,
    config,
    futures::future::join_all,
    futures_util::{
        sink::SinkExt,
        stream::{SplitSink, StreamExt},
    },
    log,
    protobuf::{Message as _, MessageField},
    rendezvous_proto::{
        register_pk_response::Result::{TOO_FREQUENT, UUID_MISMATCH},
        *,
    },
    tcp::{Encrypt, FramedStream},
    timeout,
    tokio::{
        self,
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
        sync::{mpsc, Mutex},
        time::{interval, Duration},
    },
    tokio_util::codec::Framed,
    try_into_v4,
    udp::FramedSocket,
    AddrMangle, ResultType,
};
use ipnetwork::Ipv4Network;
use sodiumoxide::crypto::{box_, sign};
use sqlx::Row;
use std::{
    collections::{HashMap, VecDeque},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    sync::Arc,
    time::Instant,
};

#[derive(Clone, Debug)]
enum Data {
    Msg(Box<RendezvousMessage>, SocketAddr),
    Ice(Box<RendezvousMessage>, SocketAddr, Arc<tokio::sync::OwnedSemaphorePermit>),
    RelayServers0(String),
    RelayServers(RelayServers),
}

const REG_TIMEOUT: i64 = 30_000;
type TcpStreamSink = SplitSink<Framed<TcpStream, BytesCodec>, Bytes>;
type WsSink = SplitSink<tokio_tungstenite::WebSocketStream<TcpStream>, tungstenite::Message>;
enum SinkType {
    TcpStream(TcpStreamSink),
    Ws(WsSink),
}
// The negotiated stream key, shared with the connection's read loop: the
// loop decrypts with it, send_to_sink encrypts with it. A sink parked in
// tcp_punch keeps its key, so a later PunchHole/RelayResponse goes out
// encrypted on the same connection.
static NEXT_CONN_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

struct Sink {
    conn_id: u64,
    tx: SinkType,
    key: Arc<Mutex<Option<Encrypt>>>,
}

struct ParkedSink {
    conn_id: u64,
    outbound: mpsc::Sender<RendezvousMessage>,
    ice: Option<IceAttempt>,
    writer: tokio::task::JoinHandle<()>,
}
impl Drop for ParkedSink {
    fn drop(&mut self) {
        self.writer.abort();
    }
}

const PARKED_QUEUE_SIZE: usize = 8;
const PARKED_WRITE_TIMEOUT_MS: u64 = 3000;
const MAX_WEBRTC_SDP_BYTES: usize = 32 * 1024;

const ICE_TTL: Duration = Duration::from_secs(25);
const ICE_PER_SECOND: usize = 32;
const ICE_PER_DIRECTION: usize = 128;
const MAX_ICE_BYTES: usize = 8192;
static ICE_UDP_BUDGET: Lazy<Arc<tokio::sync::Semaphore>> =
    Lazy::new(|| Arc::new(tokio::sync::Semaphore::new(128)));

struct IceBudget {
    window: Instant,
    used_this_second: usize,
    used_total: usize,
}

impl IceBudget {
    fn new() -> Self {
        Self {
            window: Instant::now(),
            used_this_second: 0,
            used_total: 0,
        }
    }

    fn take(&mut self, now: Instant) -> bool {
        if now.duration_since(self.window) >= Duration::from_secs(1) {
            self.window = now;
            self.used_this_second = 0;
        }
        if self.used_this_second >= ICE_PER_SECOND || self.used_total >= ICE_PER_DIRECTION {
            return false;
        }
        self.used_this_second += 1;
        self.used_total += 1;
        true
    }
}

struct IceAttempt {
    peer: String,
    peer_addr: SocketAddr,
    fingerprint: String,
    return_key: Bytes,
    started: Instant,
    outbound: IceBudget,
    inbound: IceBudget,
}

impl IceAttempt {
    fn new(peer: String, peer_addr: SocketAddr, fingerprint: String, return_key: Bytes) -> Self {
        Self {
            peer,
            peer_addr: try_into_v4(peer_addr),
            fingerprint,
            return_key,
            started: Instant::now(),
            outbound: IceBudget::new(),
            inbound: IceBudget::new(),
        }
    }

    fn current(&self, now: Instant, fingerprint: &str) -> bool {
        now.duration_since(self.started) < ICE_TTL && self.fingerprint == fingerprint
    }
}

// Stock 1.5.5 carries the offer fingerprint as the wire session_key.
// Accept a SHA-256 fingerprint from the SDP session or application media,
// not arbitrary session strings. Reject conflicting attributes.
fn offer_fingerprint(offer: &str) -> Option<String> {
    if offer.len() > MAX_WEBRTC_SDP_BYTES {
        return None;
    }
    let json: serde_json::Value =
        serde_json::from_slice(&base64::decode(offer.strip_prefix("webrtc://")?).ok()?).ok()?;
    if json.get("type")?.as_str()? != "offer" {
        return None;
    }
    let mut relevant = true;
    let mut found = None;
    for line in json.get("sdp")?.as_str()?.lines() {
        if let Some(media) = line.strip_prefix("m=") {
            relevant = media.split_ascii_whitespace().next() == Some("application");
        }
        if let Some(fp) = line.strip_prefix("a=fingerprint:").filter(|_| relevant) {
            let hex = fp.strip_prefix("sha-256 ")?;
            if hex.split(':').count() != 32
                || !hex.split(':').all(|x| x.len() == 2 && x.bytes().all(|b| b.is_ascii_hexdigit()))
                || found.is_some_and(|other| other != fp)
            {
                return None;
            }
            found = Some(fp);
        }
    }
    found.map(str::to_owned)
}

// Guard the integer arithmetic in the pinned AddrMangle before decoding
// network-supplied return routes. The caller also checks the exact echo.
fn decode_ice_return(bytes: &[u8]) -> Option<SocketAddr> {
    if bytes.is_empty() || bytes.len() > 18 || bytes.len() == 17 {
        return None;
    }
    if bytes.len() <= 16 {
        let mut padded = [0u8; 16];
        padded[..bytes.len()].copy_from_slice(bytes);
        let n = u128::from_le_bytes(padded);
        let stamp = (n >> 17) & u32::MAX as u128;
        (n >> 49).checked_sub(stamp)?;
        (n & 0xff_ffff).checked_sub(stamp & 0xffff)?;
    }
    let addr = try_into_v4(AddrMangle::decode(bytes));
    (addr.port() != 0).then_some(addr)
}

fn bounded_sdp(sdp: String, enabled: bool) -> String {
    if enabled && sdp.len() <= MAX_WEBRTC_SDP_BYTES {
        sdp
    } else {
        String::new()
    }
}

type Sender = mpsc::UnboundedSender<Data>;
type Receiver = mpsc::UnboundedReceiver<Data>;
static ROTATION_RELAY_SERVER: AtomicUsize = AtomicUsize::new(0);
// v46.2: the console's rotation toggle pushes a fresh RELAY_SERVERS
// list to the running rendezvous loop through this sender, so a
// change takes effect without restarting hbbs. Set once in
// start_with_bind; unset while rendezvous is not running (then the
// push misses and the caller falls back to "applies at restart").
static RELAY_SERVERS_SENDER: std::sync::OnceLock<Sender> = std::sync::OnceLock::new();

/// Push a new relay-servers list (comma-separated, as in
/// RELAY_SERVERS) to the running rendezvous loop. Returns false when
/// rendezvous is not running in this process.
pub(crate) fn push_relay_servers(list: &str) -> bool {
    match RELAY_SERVERS_SENDER.get() {
        Some(tx) => tx.send(Data::RelayServers0(list.to_owned())).is_ok(),
        None => false,
    }
}
type RelayServers = Vec<String>;
const CHECK_RELAY_TIMEOUT: u64 = 3_000;
static ALWAYS_USE_RELAY: AtomicBool = AtomicBool::new(false);
static WEBRTC_FAST_RACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

fn webrtc_fast_race_enabled() -> bool {
    *WEBRTC_FAST_RACE.get_or_init(|| {
        matches!(
            std::env::var("HBBS_WEBRTC_FAST_RACE").as_deref(),
            Ok("1" | "true" | "TRUE" | "yes" | "YES")
        )
    })
}

const MAX_RELAY_UUID_LEN: usize = 128;

// The peer sends this uuid to whatever relay_server names, so keep control bytes out of it.
fn validate_relay_uuid(value: &str) -> Result<(), &'static str> {
    if value.is_empty()
        || value.len() > MAX_RELAY_UUID_LEN
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err("Invalid relay UUID");
    }
    Ok(())
}

// A peer acknowledging a RequestRelay leaves both fields empty.
fn validate_relay_response(uuid: &str, relay_server: &str) -> Result<(), &'static str> {
    if uuid.is_empty() && relay_server.is_empty() {
        return Ok(());
    }
    validate_relay_uuid(uuid)
}

// An online query for about 5000 ids is the largest message a client sends here.
const DEFAULT_MAX_MESSAGE_KB: usize = 64;
// A knob that can be turned to unbounded is not a bound.
const MAX_MESSAGE_KB_CAP: usize = 64 << 10;
// tungstenite's default, so raising MAX_MESSAGE_KB does not widen a frame past it.
const WS_DEFAULT_MAX_FRAME_SIZE: usize = 16 << 20;
// Every connection pays its read buffer up front, and tungstenite's default is 128 KiB.
const WS_BUFFER_SIZE: usize = 8 << 10;
static MAX_MESSAGE: Lazy<usize> =
    Lazy::new(|| max_message_kb(&get_arg("MAX_MESSAGE_KB")) << 10);

fn max_message_kb(arg: &str) -> usize {
    match arg.parse::<usize>() {
        Ok(kb) if kb > 0 => kb.min(MAX_MESSAGE_KB_CAP),
        _ => DEFAULT_MAX_MESSAGE_KB,
    }
}

// Store punch hole requests
use once_cell::sync::Lazy;
use tokio::sync::Mutex as TokioMutex; // differentiate if needed
#[derive(Clone)]
struct PunchReqEntry { tm: Instant, from_ip: String, to_ip: String, to_id: String }
static PUNCH_REQS: Lazy<TokioMutex<VecDeque<PunchReqEntry>>> = Lazy::new(|| TokioMutex::new(VecDeque::new()));
const PUNCH_REQ_DEDUPE_SEC: u64 = 60;
static PUNCH_REQ_MAX: Lazy<usize> =
    Lazy::new(|| get_arg("MAX_PUNCH_REQUESTS").parse().unwrap_or(100_000));

async fn record_punch_req(from_ip: String, to_ip: String, to_id: String) {
    let max = *PUNCH_REQ_MAX;
    if max == 0 { return; }
    let mut lock = PUNCH_REQS.lock().await;
    let mut dup = false;
    for e in lock.iter().rev().take(30) { // only check recent tail subset for speed
        if e.from_ip == from_ip && e.to_id == to_id {
            if e.tm.elapsed().as_secs() < PUNCH_REQ_DEDUPE_SEC { dup = true; }
            break;
        }
    }
    if !dup {
        if lock.len() >= max { lock.pop_front(); }
        lock.push_back(PunchReqEntry { tm: Instant::now(), from_ip, to_ip, to_id });
    }
}

#[derive(Clone)]
struct Inner {
    serial: i32,
    version: String,
    software_url: String,
    mask: Option<Ipv4Network>,
    local_ip: String,
    sk: Option<sign::SecretKey>,
    // Ephemeral X25519 keypair for the secure_tcp key exchange (KX v0),
    // generated fresh at each startup: the public key is authenticated to
    // every client by the persistent Ed25519 server key (see
    // key_exchange_phase1), so it needs no file of its own, and a restart
    // bounds how long a compromised keypair stays useful. The KX
    // implementation is ported from sctgdesk-server (AGPL-3.0).
    secure_tcp_pk_b: box_::PublicKey,
    secure_tcp_sk_b: box_::SecretKey,
}

#[derive(Clone)]
pub struct RendezvousServer {
    tcp_punch: Arc<Mutex<HashMap<SocketAddr, ParkedSink>>>,
    pm: PeerMap,
    tx: Sender,
    relay_servers: Arc<RelayServers>,
    relay_servers0: Arc<RelayServers>,
    rendezvous_servers: Arc<Vec<String>>,
    inner: Arc<Inner>,
}

enum LoopFailure {
    UdpSocket,
    Listener3,
    Listener2,
    Listener,
    ConsoleListener,
}

impl RendezvousServer {
    pub fn start(port: i32, serial: i32, key: &str, rmem: usize) -> ResultType<()> {
        Self::start_with_bind(None, port, serial, key, rmem)
    }

    #[tokio::main(flavor = "multi_thread")]
    pub async fn start_with_bind(
        bind_addr: Option<IpAddr>,
        port: i32,
        serial: i32,
        key: &str,
        rmem: usize,
    ) -> ResultType<()> {
        let (key, sk) = Self::get_server_sk(key)?;
        let nat_port = port - 1;
        let ws_port = port + 2;
        let pm = PeerMap::new().await?;
        log::info!("serial={}", serial);
        let rendezvous_servers = get_servers(&get_arg("rendezvous-servers"), "rendezvous-servers");
        let mut socket = create_udp_listener(bind_addr, port, rmem).await?;
        let (tx, mut rx) = mpsc::unbounded_channel::<Data>();
        // v46.2: let the console push a fresh relay list live.
        let _ = RELAY_SERVERS_SENDER.set(tx.clone());
        let software_url = get_arg("software-url");
        let version = hbb_common::get_version_from_url(&software_url);
        if !version.is_empty() {
            log::info!("software_url: {}, version: {}", software_url, version);
        }
        let mask = get_arg("mask").parse().ok();
        let local_ip = if mask.is_none() {
            "".to_owned()
        } else {
            get_arg_or(
                "local-ip",
                local_ip_address::local_ip()
                    .map(|x| x.to_string())
                    .unwrap_or_default(),
            )
        };
        // Fresh X25519 keypair for this process; see Inner::secure_tcp_pk_b.
        let (secure_tcp_pk_b, secure_tcp_sk_b) = box_::gen_keypair();
        let mut rs = Self {
            tcp_punch: Arc::new(Mutex::new(HashMap::new())),
            pm,
            tx: tx.clone(),
            relay_servers: Default::default(),
            relay_servers0: Default::default(),
            rendezvous_servers: Arc::new(rendezvous_servers),
            inner: Arc::new(Inner {
                serial,
                version,
                software_url,
                sk,
                mask,
                local_ip,
                secure_tcp_pk_b,
                secure_tcp_sk_b,
            }),
        };
        log::info!("mask: {:?}", rs.inner.mask);
        log::info!("local-ip: {:?}", rs.inner.local_ip);
        std::env::set_var("PORT_FOR_API", port.to_string());
        crate::geo_relay::init_geo_db();
        rs.parse_relay_servers(&get_arg("relay-servers"));
        let mut listener = create_tcp_listener(bind_addr, port).await?;
        let mut listener2 = create_tcp_listener(bind_addr, nat_port).await?;
        let mut listener3 = create_tcp_listener(bind_addr, ws_port).await?;
        let mut listener_console = listen_console(bind_addr, nat_port as _).await?;
        log::info!("Listening on tcp/udp {}", listener.local_addr()?);
        log::info!(
            "Listening on tcp {}, extra port for NAT test",
            listener2.local_addr()?
        );
        log::info!("Listening on websocket {}", listener3.local_addr()?);
        log::info!("MAX_MESSAGE_KB={}", *MAX_MESSAGE >> 10);
        let test_addr = get_arg("TEST_HBBS");
        if get_arg("ALWAYS_USE_RELAY").to_uppercase() == "Y" {
            ALWAYS_USE_RELAY.store(true, Ordering::SeqCst);
        }
        log::info!(
            "ALWAYS_USE_RELAY={}",
            if ALWAYS_USE_RELAY.load(Ordering::SeqCst) {
                "Y"
            } else {
                "N"
            }
        );
        if test_addr.to_lowercase() != "no" {
            let test_addr = if test_addr.is_empty() {
                listener.local_addr()?
            } else {
                test_addr.parse()?
            };
            tokio::spawn(async move {
                if let Err(err) = test_hbbs(test_addr).await {
                    if test_addr.is_ipv6() && test_addr.ip().is_unspecified() {
                        let mut test_addr = test_addr;
                        test_addr.set_ip(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
                        if let Err(err) = test_hbbs(test_addr).await {
                            log::error!("Failed to run hbbs test with {test_addr}: {err}");
                            std::process::exit(1);
                        }
                    } else {
                        log::error!("Failed to run hbbs test with {test_addr}: {err}");
                        std::process::exit(1);
                    }
                }
            });
        };
        let main_task = async move {
            loop {
                log::info!("Start");
                match rs
                    .io_loop(
                        &mut rx,
                        &mut listener,
                        &mut listener2,
                        &mut listener3,
                        &mut listener_console,
                        &mut socket,
                        &key,
                    )
                    .await
                {
                    LoopFailure::UdpSocket => {
                        drop(socket);
                        socket = create_udp_listener(bind_addr, port, rmem).await?;
                    }
                    LoopFailure::Listener => {
                        drop(listener);
                        listener = create_tcp_listener(bind_addr, port).await?;
                    }
                    LoopFailure::Listener2 => {
                        drop(listener2);
                        listener2 = create_tcp_listener(bind_addr, nat_port).await?;
                    }
                    LoopFailure::ConsoleListener => {
                        drop(listener_console.take());
                        listener_console = listen_console(bind_addr, nat_port as _).await?;
                    }
                    LoopFailure::Listener3 => {
                        drop(listener3);
                        listener3 = create_tcp_listener(bind_addr, ws_port).await?;
                    }
                }
            }
        };
        let listen_signal = listen_signal();
        tokio::select!(
            res = main_task => res,
            res = listen_signal => res,
        )
    }

    async fn io_loop(
        &mut self,
        rx: &mut Receiver,
        listener: &mut TcpListener,
        listener2: &mut TcpListener,
        listener3: &mut TcpListener,
        listener_console: &mut Option<TcpListener>,
        socket: &mut FramedSocket,
        key: &str,
    ) -> LoopFailure {
        let mut timer_check_relay = interval(Duration::from_millis(CHECK_RELAY_TIMEOUT));
        loop {
            tokio::select! {
                _ = timer_check_relay.tick() => {
                    if self.relay_servers0.len() > 1 {
                        let rs = self.relay_servers0.clone();
                        let tx = self.tx.clone();
                        tokio::spawn(async move {
                            check_relay_servers(rs, tx).await;
                        });
                    }
                }
                Some(data) = rx.recv() => {
                    match data {
                        Data::Msg(msg, addr) => { allow_err!(socket.send(msg.as_ref(), addr).await); }
                        Data::Ice(msg, addr, _permit) => { allow_err!(socket.send(msg.as_ref(), addr).await); }
                        Data::RelayServers0(rs) => { self.parse_relay_servers(&rs); }
                        Data::RelayServers(rs) => { self.relay_servers = Arc::new(rs); }
                    }
                }
                res = socket.next() => {
                    match res {
                        Some(Ok((bytes, addr))) => {
                            if let Err(err) = self.handle_udp(&bytes, addr.into(), socket, key).await {
                                log::error!("udp failure: {}", err);
                                return LoopFailure::UdpSocket;
                            }
                        }
                        Some(Err(err)) => {
                            log::error!("udp failure: {}", err);
                            return LoopFailure::UdpSocket;
                        }
                        None => {
                            // unreachable!() ?
                        }
                    }
                }
                res = listener2.accept() => {
                    match res {
                        Ok((stream, addr))  => {
                            stream.set_nodelay(true).ok();
                            self.handle_listener2(stream, addr).await;
                        }
                        Err(err) => {
                           log::error!("listener2.accept failed: {}", err);
                           return LoopFailure::Listener2;
                        }
                    }
                }
                res = accept_or_pending(listener_console.as_ref()) => {
                    match res {
                        Ok((stream, addr))  => {
                            stream.set_nodelay(true).ok();
                            self.handle_listener2(stream, addr).await;
                        }
                        Err(err) => {
                           log::error!("console listener.accept failed: {}", err);
                           return LoopFailure::ConsoleListener;
                        }
                    }
                }
                res = listener3.accept() => {
                    match res {
                        Ok((stream, addr))  => {
                            stream.set_nodelay(true).ok();
                            self.handle_listener(stream, addr, key, true).await;
                        }
                        Err(err) => {
                           log::error!("listener3.accept failed: {}", err);
                           return LoopFailure::Listener3;
                        }
                    }
                }
                res = listener.accept() => {
                    match res {
                        Ok((stream, addr)) => {
                            stream.set_nodelay(true).ok();
                            self.handle_listener(stream, addr, key, false).await;
                        }
                       Err(err) => {
                           log::error!("listener.accept failed: {}", err);
                           return LoopFailure::Listener;
                       }
                    }
                }
            }
        }
    }

    #[inline]
    async fn handle_udp(
        &mut self,
        bytes: &BytesMut,
        addr: SocketAddr,
        socket: &mut FramedSocket,
        key: &str,
    ) -> ResultType<()> {
        if let Ok(msg_in) = RendezvousMessage::parse_from_bytes(bytes) {
            match msg_in.union {
                Some(rendezvous_message::Union::RegisterPeer(rp)) => {
                    // B registered
                    if !rp.id.is_empty() && rp.id.len() <= MAX_PEER_ID_LEN {
                        log::trace!("New peer registered: {:?} {:?}", &rp.id, &addr);
                        self.update_addr(rp.id, addr, socket).await?;
                        if self.inner.serial > rp.serial {
                            let mut msg_out = RendezvousMessage::new();
                            msg_out.set_configure_update(ConfigUpdate {
                                serial: self.inner.serial,
                                rendezvous_servers: (*self.rendezvous_servers).clone(),
                                ..Default::default()
                            });
                            socket.send(&msg_out, addr).await?;
                        }
                    }
                }
                Some(rendezvous_message::Union::RegisterPk(rk)) => {
                    if rk.uuid.is_empty() || rk.pk.is_empty() {
                        return Ok(());
                    }
                    let id = rk.id;
                    let ip = addr.ip().to_string();
                    if id.len() < 6 || id.len() > MAX_PEER_ID_LEN {
                        return send_rk_res(socket, addr, UUID_MISMATCH).await;
                    } else if !self.check_ip_blocker(&ip, &id).await {
                        log::warn!(
                            "register_pk for {} from {} rejected: too frequent (ip blocker)",
                            id,
                            ip
                        );
                        return send_rk_res(socket, addr, TOO_FREQUENT).await;
                    }
                    let peer = self.pm.get_or(&id).await;
                    let (changed, ip_changed) = {
                        let peer = peer.read().await;
                        if peer.uuid.is_empty() {
                            (true, false)
                        } else {
                            if peer.uuid == rk.uuid {
                                if peer.info.ip != ip && peer.pk != rk.pk {
                                    log::warn!(
                                        "Peer {} ip/pk mismatch: {}/{:?} vs {}/{:?}",
                                        id,
                                        ip,
                                        rk.pk,
                                        peer.info.ip,
                                        peer.pk,
                                    );
                                    drop(peer);
                                    return send_rk_res(socket, addr, UUID_MISMATCH).await;
                                }
                            } else {
                                log::warn!(
                                    "Peer {} uuid mismatch: {:?} vs {:?}",
                                    id,
                                    rk.uuid,
                                    peer.uuid
                                );
                                drop(peer);
                                return send_rk_res(socket, addr, UUID_MISMATCH).await;
                            }
                            let ip_changed = peer.info.ip != ip;
                            (
                                peer.uuid != rk.uuid || peer.pk != rk.pk || ip_changed,
                                ip_changed,
                            )
                        }
                    };
                    let mut req_pk = peer.read().await.reg_pk;
                    if req_pk.1.elapsed().as_secs() > 6 {
                        req_pk.0 = 0;
                    } else if req_pk.0 > 2 {
                        log::warn!(
                            "register_pk for {} from {} rejected: too frequent (peer throttle)",
                            id,
                            ip
                        );
                        return send_rk_res(socket, addr, TOO_FREQUENT).await;
                    }
                    req_pk.0 += 1;
                    req_pk.1 = Instant::now();
                    peer.write().await.reg_pk = req_pk;
                    if ip_changed {
                        let mut lock = IP_CHANGES.lock().await;
                        if let Some((tm, ips)) = lock.get_mut(&id) {
                            if tm.elapsed().as_secs() > IP_CHANGE_DUR {
                                *tm = Instant::now();
                                ips.clear();
                                ips.insert(ip.clone(), 1);
                            } else if let Some(v) = ips.get_mut(&ip) {
                                *v += 1;
                            } else {
                                ips.insert(ip.clone(), 1);
                            }
                        } else {
                            lock.insert(
                                id.clone(),
                                (Instant::now(), HashMap::from([(ip.clone(), 1)])),
                            );
                        }
                    }
                    if changed {
                        self.pm.update_pk(id, peer, addr, rk.uuid, rk.pk, ip).await;
                    }
                    let mut msg_out = RendezvousMessage::new();
                    msg_out.set_register_pk_response(RegisterPkResponse {
                        result: register_pk_response::Result::OK.into(),
                        ..Default::default()
                    });
                    socket.send(&msg_out, addr).await?
                }
                Some(rendezvous_message::Union::PunchHoleRequest(ph)) => {
                    // UDP PunchHoleRequest is intentionally unsupported.
                    // The supported client path sends PunchHoleRequest over TCP/WS.
                }
                Some(rendezvous_message::Union::PunchHoleSent(phs)) => {
                    // Forward UDP PunchHoleSent ONLY to an already-open TCP controller sink (never reflects UDP to arbitrary addresses).
                    let addr_a = try_into_v4(AddrMangle::decode(&phs.socket_addr));
                    if addr_a.port() > 0 && self.tcp_punch.lock().await.contains_key(&addr_a) {
                        allow_err!(self.handle_hole_sent(phs, addr, true).await);
                    }
                }
                Some(rendezvous_message::Union::TestNatRequest(tar)) => {
                    let mut msg_out = RendezvousMessage::new();
                    let mut res = TestNatResponse {
                        port: addr.port() as _,
                        ..Default::default()
                    };
                    if self.inner.serial > tar.serial {
                        let mut cu = ConfigUpdate::new();
                        cu.serial = self.inner.serial;
                        cu.rendezvous_servers = (*self.rendezvous_servers).clone();
                        res.cu = MessageField::from_option(Some(cu));
                    }
                    msg_out.set_test_nat_response(res);
                    socket.send(&msg_out, addr).await?;
                }
                Some(rendezvous_message::Union::LocalAddr(la)) => {
                    // UDP LocalAddr is intentionally unsupported to avoid UDP reflection/amplification
                }
                Some(rendezvous_message::Union::ConfigureUpdate(mut cu)) => {
                    if try_into_v4(addr).ip().is_loopback() && cu.serial > self.inner.serial {
                        let mut inner: Inner = (*self.inner).clone();
                        inner.serial = cu.serial;
                        self.inner = Arc::new(inner);
                        self.rendezvous_servers = Arc::new(
                            cu.rendezvous_servers
                                .drain(..)
                                .filter(|x| {
                                    !x.is_empty()
                                        && test_if_valid_server(x, "rendezvous-server").is_ok()
                                })
                                .collect(),
                        );
                        log::info!(
                            "configure updated: serial={} rendezvous-servers={:?}",
                            self.inner.serial,
                            self.rendezvous_servers
                        );
                    }
                }
                Some(rendezvous_message::Union::SoftwareUpdate(su)) => {
                    if !self.inner.version.is_empty() && su.url != self.inner.version {
                        let mut msg_out = RendezvousMessage::new();
                        msg_out.set_software_update(SoftwareUpdate {
                            url: self.inner.software_url.clone(),
                            ..Default::default()
                        });
                        socket.send(&msg_out, addr).await?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    #[inline]
    async fn handle_tcp(
        &mut self,
        bytes: &[u8],
        sink: &mut Option<Sink>,
        addr: SocketAddr,
        key: &str,
        ws: bool,
        conn_id: u64,
        encrypted: bool,
        candidates: &mut IceBudget,
    ) -> bool {
        if let Ok(msg_in) = RendezvousMessage::parse_from_bytes(bytes) {
            match msg_in.union {
                Some(rendezvous_message::Union::PunchHoleRequest(mut ph)) => {
                    // there maybe several attempt, so sink can be none
                    if let Some(s) = sink.take() {
                        self.park_sink(addr, s).await;
                    }
                    if !encrypted || offer_fingerprint(&ph.webrtc_sdp_offer).is_none() {
                        ph.webrtc_sdp_offer.clear();
                    }
                    allow_err!(self.handle_tcp_punch_hole_request(addr, ph, key, ws).await);
                    return true;
                }
                Some(rendezvous_message::Union::RequestRelay(mut rf)) => {
                    if let Err(err) = validate_relay_uuid(&rf.uuid) {
                        log::warn!(
                            "Drop RequestRelay from {addr}: {err} (length {})",
                            rf.uuid.len()
                        );
                        return false;
                    }
                    // there maybe several attempt, so sink can be none
                    if let Some(s) = sink.take() {
                        self.park_sink(addr, s).await;
                    }
                    if let Some(entry) = self.tcp_punch.lock().await.get_mut(&try_into_v4(addr)) {
                        entry.ice = None;
                    }
                    // Must-login: refuse relay requests from unlogged-in
                    // controllers. The peer honors a forwarded
                    // RequestRelay without any prior punch-hole, so
                    // leaving this open would bypass the punch-hole
                    // gate. The controller's request carries its login
                    // token; refuse_reason is shown verbatim by the
                    // client, like other_failure on punch-hole.
                    let (must_login, controller_device) = Self::login_context(&rf.token).await;
                    if Self::must_login_refused(must_login, &controller_device) {
                        log::info!(
                            "Refusing unauthenticated relay request from {} for peer {} (must-login enabled)",
                            addr, rf.id
                        );
                        let mut msg_out = RendezvousMessage::new();
                        msg_out.set_relay_response(RelayResponse {
                            uuid: rf.uuid.clone(),
                            refuse_reason: Self::MUST_LOGIN_REJECT.to_owned(),
                            ..Default::default()
                        });
                        self.send_to_tcp(msg_out, addr).await;
                        return true;
                    }
                    // The relay this session will use, recorded against
                    // both peers: rf.id is the controlled peer (B); the
                    // controller (A) is its login token's device when
                    // logged in, else the unique peer registered from
                    // its address. Only when B is online (the request
                    // is actually forwarded). B's RelayResponse in
                    // this flow carries no relay_server — B only
                    // acknowledges — so the RelayResponse branch cannot
                    // record it.
                    if !Self::policy_check(&rf.token, &rf.id, rf.conn_type.value(), addr).await {
                        log::info!(
                            "Refusing unauthorized relay request from {} for peer {} (device-group policy)",
                            addr, rf.id
                        );
                        let mut msg_out = RendezvousMessage::new();
                        msg_out.set_relay_response(RelayResponse {
                            uuid: rf.uuid.clone(),
                            refuse_reason: Self::POLICY_REJECT.to_owned(),
                            ..Default::default()
                        });
                        self.send_to_tcp(msg_out, addr).await;
                        return true;
                    }
                    let peer_b = rf.id.clone();
                    let relay_used = rf.relay_server.clone();
                    if let Some(peer) = self.pm.get_in_memory(&rf.id).await {
                        let mut msg_out = RendezvousMessage::new();
                        rf.socket_addr = AddrMangle::encode(addr).into();
                        msg_out.set_request_relay(rf);
                        let peer_addr = peer.read().await.socket_addr;
                        self.tx.send(Data::Msg(msg_out.into(), peer_addr)).ok();
                        if !relay_used.is_empty() {
                            let peer_a = match controller_device {
                                Some(d) => Some(d),
                                None => self.pm.get_id_by_ip(addr.ip()).await,
                            };
                            Self::record_last_relay(&peer_b, peer_a.as_deref(), &relay_used)
                                .await;
                        }
                    }
                    return true;
                }
                Some(rendezvous_message::Union::RelayResponse(mut rr)) => {
                    if let Err(err) = validate_relay_response(&rr.uuid, &rr.relay_server) {
                        log::warn!(
                            "Drop RelayResponse from {addr}: {err} (length {})",
                            rr.uuid.len()
                        );
                        return false;
                    }
                    let addr_b = AddrMangle::decode(&rr.socket_addr);
                    let allow_sdp = encrypted && self.tcp_punch.lock().await
                        .get(&try_into_v4(addr_b)).and_then(|entry| entry.ice.as_ref())
                        .is_some_and(|route| route.started.elapsed() < ICE_TTL
                            && route.peer_addr.ip() == try_into_v4(addr).ip()
                            && route.return_key == rr.socket_addr);
                    rr.socket_addr = Default::default();
                    rr.webrtc_sdp_answer = bounded_sdp(rr.webrtc_sdp_answer, allow_sdp);
                    // The relay this session actually used, recorded
                    // against both peers. rr.id is the controlled peer
                    // (B); the controller (A) is identified by its
                    // address, which B echoed back — only when exactly
                    // one online peer registered from that IP. The value
                    // recorded is the relay B resolved, before the LAN
                    // rewrite below (the rewrite only changes the
                    // address form of the same relay for A).
                    let peer_b = rr.id().to_owned();
                    let relay_used = rr.relay_server.clone();
                    if !peer_b.is_empty() {
                        let pk = self.get_pk(&rr.version, peer_b.clone()).await;
                        rr.set_pk(pk);
                    }
                    let mut msg_out = RendezvousMessage::new();
                    if !rr.relay_server.is_empty() {
                        if self.is_lan(addr_b) {
                            // https://github.com/rustdesk/rustdesk-server/issues/24
                            rr.relay_server = self.inner.local_ip.clone();
                        } else if rr.relay_server == self.inner.local_ip {
                            rr.relay_server = self.get_relay_server(addr.ip(), addr_b.ip());
                        }
                    }
                    msg_out.set_relay_response(rr);
                    if !relay_used.is_empty() && !peer_b.is_empty() {
                        let peer_a = self.pm.get_id_by_ip(addr_b.ip()).await;
                        Self::record_last_relay(&peer_b, peer_a.as_deref(), &relay_used).await;
                    }
                    self.send_to_tcp(msg_out, addr_b).await;
                }
                Some(rendezvous_message::Union::PunchHoleSent(phs)) => {
                    allow_err!(self.handle_hole_sent(phs, addr, false).await);
                }
                Some(rendezvous_message::Union::IceCandidate(ice)) => {
                    if !encrypted {
                        return false;
                    }
                    if candidates.take(Instant::now()) {
                        self.forward_ice(ice, addr, conn_id).await;
                    }
                    return true;
                }
                Some(rendezvous_message::Union::LocalAddr(la)) => {
                    allow_err!(self.handle_local_addr(la, addr, None).await);
                }
                Some(rendezvous_message::Union::TestNatRequest(tar)) => {
                    let mut msg_out = RendezvousMessage::new();
                    let mut res = TestNatResponse {
                        port: addr.port() as _,
                        ..Default::default()
                    };
                    if self.inner.serial > tar.serial {
                        let mut cu = ConfigUpdate::new();
                        cu.serial = self.inner.serial;
                        cu.rendezvous_servers = (*self.rendezvous_servers).clone();
                        res.cu = MessageField::from_option(Some(cu));
                    }
                    msg_out.set_test_nat_response(res);
                    Self::send_to_sink(sink, msg_out).await;
                }
                Some(rendezvous_message::Union::RegisterPk(_)) => {
                    let res = register_pk_response::Result::NOT_SUPPORT;
                    let mut msg_out = RendezvousMessage::new();
                    msg_out.set_register_pk_response(RegisterPkResponse {
                        result: res.into(),
                        ..Default::default()
                    });
                    Self::send_to_sink(sink, msg_out).await;
                }
                Some(rendezvous_message::Union::KeyExchange(ex)) => {
                    // Phase 2 of the secure_tcp key exchange (KX v0): the
                    // client sealed a fresh symmetric key to our X25519
                    // public key. Open it and arm the stream; from here on
                    // this connection is encrypted in both directions.
                    // WebSocket clients never run the exchange (their
                    // secure_tcp skips WS), so one here is a protocol
                    // violation: close the connection.
                    if ws {
                        log::warn!("KeyExchange over WebSocket from {addr}: closing");
                        return false;
                    }
                    if ex.keys.len() != 2 {
                        log::error!("Handshake failed: invalid key exchange message from {addr}");
                        return false;
                    }
                    match Encrypt::decode(&ex.keys[1], &ex.keys[0], &self.inner.secure_tcp_sk_b) {
                        Ok(key) => {
                            if let Some(sink) = sink.as_mut() {
                                sink.key.lock().await.replace(Encrypt::new(key));
                            }
                            log::debug!("KeyExchange symmetric key set for {addr} (KX v0)");
                            return true;
                        }
                        Err(err) => {
                            log::error!("Handshake failed for {addr}: {err}");
                            return false;
                        }
                    }
                }
                _ => {}
            }
        }
        false
    }

    #[inline]
    async fn update_addr(
        &mut self,
        id: String,
        socket_addr: SocketAddr,
        socket: &mut FramedSocket,
    ) -> ResultType<()> {
        let (request_pk, ip_change) = if let Some(old) = self.pm.get_in_memory(&id).await {
            let mut old = old.write().await;
            let ip = socket_addr.ip();
            let ip_change = if old.socket_addr.port() != 0 {
                ip != old.socket_addr.ip()
            } else {
                ip.to_string() != old.info.ip
            } && !ip.is_loopback();
            let request_pk = old.pk.is_empty() || ip_change;
            if !request_pk {
                old.socket_addr = socket_addr;
                old.last_reg_time = Instant::now();
            }
            let ip_change = if ip_change && old.reg_pk.0 <= 2 {
                Some(if old.socket_addr.port() == 0 {
                    old.info.ip.clone()
                } else {
                    old.socket_addr.to_string()
                })
            } else {
                None
            };
            (request_pk, ip_change)
        } else {
            (true, None)
        };
        if let Some(old) = ip_change {
            log::info!("IP change of {} from {} to {}", id, old, socket_addr);
        }
        let mut msg_out = RendezvousMessage::new();
        msg_out.set_register_peer_response(RegisterPeerResponse {
            request_pk,
            ..Default::default()
        });
        socket.send(&msg_out, socket_addr).await
    }

    #[inline]
    async fn handle_hole_sent(
        &mut self,
        phs: PunchHoleSent,
        addr: SocketAddr,
        is_udp: bool,
    ) -> ResultType<()> {
        // punch hole sent from B, tell A that B is ready to be connected
        let addr_a = AddrMangle::decode(&phs.socket_addr);
        log::debug!(
            "{} punch hole response to {:?} from {:?}",
            if is_udp { "UDP" } else { "TCP" },
            &addr_a,
            &addr
        );
        let allow_sdp = self.tcp_punch.lock().await.get(&try_into_v4(addr_a))
            .and_then(|entry| entry.ice.as_ref())
            .is_some_and(|route| route.started.elapsed() < ICE_TTL
                && route.peer == phs.id && route.peer_addr.ip() == try_into_v4(addr).ip()
                && route.return_key == phs.socket_addr);
        let mut msg_out = RendezvousMessage::new();
        let mut p = PunchHoleResponse {
            socket_addr: AddrMangle::encode(addr).into(),
            pk: self.get_pk(&phs.version, phs.id).await,
            relay_server: phs.relay_server.clone(),
            is_udp,
            upnp_port: phs.upnp_port,
            socket_addr_v6: phs.socket_addr_v6,
            webrtc_sdp_answer: bounded_sdp(phs.webrtc_sdp_answer, allow_sdp),
            ..Default::default()
        };
        if let Ok(t) = phs.nat_type.enum_value() {
            p.set_nat_type(t);
        }
        msg_out.set_punch_hole_response(p);
        // Do not suppress a later TCP response when UDP arrives first.
        self.send_to_tcp(msg_out, addr_a).await;
        Ok(())
    }

    #[inline]
    async fn handle_local_addr<'a>(
        &mut self,
        la: LocalAddr,
        addr: SocketAddr,
        socket: Option<&'a mut FramedSocket>,
    ) -> ResultType<()> {
        // relay local addrs of B to A
        let addr_a = AddrMangle::decode(&la.socket_addr);
        log::debug!(
            "{} local addrs response to {:?} from {:?}",
            if socket.is_none() { "TCP" } else { "UDP" },
            &addr_a,
            &addr
        );
        let mut msg_out = RendezvousMessage::new();
        let mut p = PunchHoleResponse {
            socket_addr: la.local_addr.clone(),
            pk: self.get_pk(&la.version, la.id).await,
            relay_server: la.relay_server,
            socket_addr_v6: la.socket_addr_v6,
            ..Default::default()
        };
        p.set_is_local(true);
        msg_out.set_punch_hole_response(p);
        if let Some(socket) = socket {
            socket.send(&msg_out, addr_a).await?;
        } else {
            self.send_to_tcp(msg_out, addr_a).await;
        }
        Ok(())
    }

    /// Message shown verbatim by the client when must-login refuses a
    /// connection. Same bilingual shape as the self-connection refusal.
    const MUST_LOGIN_REJECT: &'static str =
        "未登录，无法连接 / The connection is not allowed. You have not logged in.";
    const POLICY_REJECT: &'static str =
        "无权连接该设备 / No permission to connect to this device.";

    /// Pure must-login decision: refuse only when the switch is on and
    /// the controller's token resolved to no device.
    fn must_login_refused(must_login: bool, controller_device: &Option<String>) -> bool {
        must_login && controller_device.is_none()
    }

    /// Permission bit for a ConnType value: 1 control (DEFAULT and
    /// RDP), 2 file transfer, 4 port forward, 8 terminal, 16 camera.
    /// Unknown values count as control.
    fn conn_perm_bit(conn_type: i32) -> i64 {
        match conn_type {
            1 => 2,
            2 => 4,
            4 => 16,
            5 => 8,
            _ => 1,
        }
    }

    /// Pure authorization decision (v1.1.0 device groups). Admins and
    /// the device owner always pass. Open mode: a device group with
    /// no grants (including ungrouped devices) is unrestricted, as
    /// before this feature. Otherwise — strict mode, or a group that
    /// has grants — the controller must be logged in and hold a grant
    /// covering this connection type.
    fn policy_allowed(
        strict: bool,
        group_has_grants: bool,
        is_admin: bool,
        is_owner: bool,
        logged_in: bool,
        granted_perms: i64,
        conn_bit: i64,
    ) -> bool {
        if is_admin || is_owner {
            return true;
        }
        if !strict && !group_has_grants {
            return true;
        }
        logged_in && granted_perms & conn_bit != 0
    }

    /// Authorization check for one connection attempt: resolves the
    /// controller from its login token and the target device's
    /// owner/group/grants from the account database, then applies
    /// policy_allowed. No API database at all means the feature is
    /// not configured and the attempt proceeds. A database that
    /// exists but cannot be read fails closed (refused), matching
    /// login_context. A target with no devices row is treated as
    /// ungrouped with no owner. Refusals are recorded in op_log on a
    /// best-effort basis (separate short-lived write connection;
    /// failures only log).
    async fn policy_check(token: &str, target_id: &str, conn_type: i32, addr: SocketAddr) -> bool {
        if crate::db::is_pg() {
            // PostgreSQL backend: shared pool, fail closed on error.
            let pool = match crate::db::shared_pool().await {
                Ok(p) => p,
                Err(e) => {
                    log::warn!("policy_check: cannot connect to PostgreSQL: {e}; failing closed");
                    return false;
                }
            };
            return match Self::policy_check_pool(&pool, token, target_id, conn_type).await {
                Ok((allowed, username)) => {
                    if !allowed {
                        Self::record_policy_refusal_pool(&pool, &username, target_id, addr).await;
                    }
                    allowed
                }
                Err(e) => {
                    log::warn!("policy_check: {e}; failing closed");
                    false
                }
            };
        }
        let path = std::env::var("API_DB_PATH").unwrap_or_else(|_| "api_v1.sqlite3".to_owned());
        Self::policy_check_at(token, target_id, conn_type, addr, &path).await
    }

    async fn policy_check_at(
        token: &str,
        target_id: &str,
        conn_type: i32,
        addr: SocketAddr,
        path: &str,
    ) -> bool {
        if !std::path::Path::new(path).exists() {
            return true;
        }
        let pool = match crate::db::connect_sqlite(path, true, false, 1).await {
            Ok(p) => p,
            Err(e) => {
                log::warn!("policy_check: cannot open {path}: {e}; failing closed");
                return false;
            }
        };
        let result = Self::policy_check_pool(&pool, token, target_id, conn_type).await;
        pool.close().await;
        match result {
            Ok((allowed, username)) => {
                if !allowed {
                    Self::record_policy_refusal(path, &username, target_id, addr).await;
                }
                allowed
            }
            Err(e) => {
                log::warn!("policy_check: {e}; failing closed");
                false
            }
        }
    }

    async fn policy_check_pool(
        pool: &crate::db::DbPool,
        token: &str,
        target_id: &str,
        conn_type: i32,
    ) -> Result<(bool, String), String> {
        // Tables may not exist on a database created before v1.1.0
        // whose API process has not run since the upgrade; treat a
        // missing table as "feature not configured" only when the
        // strict switch is also absent. Simplest safe read: any
        // missing-table error below propagates and fails closed,
        // except the settings read which defaults to open.
        let strict = match crate::db::query("select value from settings where key = 'policy_strict'")
            .fetch_optional(pool)
            .await
        {
            Ok(Some(row)) => row.try_get::<String, _>("value").unwrap_or_default() == "1",
            Ok(None) => false,
            Err(e) => return Err(format!("policy_strict query failed: {e}")),
        };
        // Controller identity from the login token.
        let (username, is_admin) = if token.is_empty() {
            (String::new(), false)
        } else {
            match crate::db::query(
                "select ct.username as username, coalesce(u.is_admin, 0) as is_admin from client_tokens ct left join users u on u.username = ct.username where ct.token = ? and coalesce(u.disabled, 0) = 0",
            )
            .bind(token)
            .fetch_optional(pool)
            .await
            {
                Ok(Some(row)) => (
                    row.try_get::<String, _>("username").unwrap_or_default(),
                    row.try_get::<i64, _>("is_admin").unwrap_or(0) != 0,
                ),
                Ok(None) => (String::new(), false),
                Err(e) => return Err(format!("token query failed: {e}")),
            }
        };
        let logged_in = !username.is_empty();
        // Target device owner + group. Multiple rows can share a
        // device_id (reinstalled peers); any row's group counts, and
        // ownership by any row counts — the strictest reading would
        // lock owners out after a reinstall.
        let rows = crate::db::query("select username, group_id from devices where device_id = ?")
            .bind(target_id)
            .fetch_all(pool)
            .await
            .map_err(|e| format!("device query failed: {e}"))?;
        let is_owner = logged_in
            && rows.iter().any(|r| {
                r.try_get::<Option<String>, _>("username")
                    .ok()
                    .flatten()
                    .as_deref()
                    == Some(username.as_str())
            });
        let group_ids: Vec<i64> = rows
            .iter()
            .filter_map(|r| r.try_get::<Option<i64>, _>("group_id").ok().flatten())
            .collect();
        if group_ids.is_empty() {
            let allowed = Self::policy_allowed(
                strict, false, is_admin, is_owner, logged_in, 0,
                Self::conn_perm_bit(conn_type),
            );
            return Ok((allowed, username));
        }
        // Grants on any of the target's groups: whether any grant
        // exists (open-mode gate) and the controller's merged perms
        // (direct user grant + user-group grants).
        let mut group_has_grants = false;
        let mut granted_perms: i64 = 0;
        for gid in &group_ids {
            let any = crate::db::query("select count(*) as c from group_grants where device_group_id = ?")
                .bind(gid)
                .fetch_one(pool)
                .await
                .map_err(|e| format!("grant count query failed: {e}"))?;
            if any.try_get::<i64, _>("c").unwrap_or(0) > 0 {
                group_has_grants = true;
            }
            if logged_in {
                let rows = crate::db::query(
                    "select perms from group_grants where device_group_id = ? and ((subject_type = 'user' and subject = ?) or (subject_type = 'user_group' and subject in (select ug.name from user_groups ug join user_group_members m on m.group_id = ug.id where m.username = ?)))",
                )
                .bind(gid)
                .bind(&username)
                .bind(&username)
                .fetch_all(pool)
                .await
                .map_err(|e| format!("grant query failed: {e}"))?;
                for r in rows {
                    granted_perms |= r.try_get::<i64, _>("perms").unwrap_or(0);
                }
            }
        }
        let allowed = Self::policy_allowed(
            strict,
            group_has_grants,
            is_admin,
            is_owner,
            logged_in,
            granted_perms,
            Self::conn_perm_bit(conn_type),
        );
        Ok((allowed, username))
    }

    async fn record_policy_refusal(path: &str, username: &str, target_id: &str, addr: SocketAddr) {
        let pool = match crate::db::connect_sqlite(path, false, false, 1).await {
            Ok(p) => p,
            Err(e) => {
                log::warn!("record_policy_refusal: cannot open {path}: {e}");
                return;
            }
        };
        Self::record_policy_refusal_pool(&pool, username, target_id, addr).await;
        pool.close().await;
    }

    async fn record_policy_refusal_pool(
        pool: &crate::db::DbPool,
        username: &str,
        target_id: &str,
        addr: SocketAddr,
    ) {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let _ = crate::db::query(
            "insert into op_log(ts, username, ip, action, detail) values(?, ?, ?, 'policy_refuse', ?)",
        )
        .bind(ts)
        .bind(username)
        .bind(addr.ip().to_string())
        .bind(target_id)
        .execute(pool)
        .await;
    }

    /// (must-login enabled, device the login token was issued for) from
    /// the account API database. One read-only connection answers both
    /// questions. Three states: no API database file at all yields
    /// (false, None) — must-login is not configured and the request
    /// proceeds as before. A database file that exists but cannot be
    /// opened, or whose settings/token queries fail, yields
    /// (true, None) — fail closed: both call sites refuse via
    /// must_login_refused, exactly as if must-login were on and the
    /// token invalid. A token whose account is disabled
    /// (users.disabled != 0) resolves to no device, like an unknown
    /// token.
    async fn login_context(token: &str) -> (bool, Option<String>) {
        if crate::db::is_pg() {
            return match crate::db::shared_pool().await {
                Ok(pool) => Self::login_context_pool(token, &pool, "PostgreSQL").await,
                Err(e) => {
                    log::warn!("login_context: cannot connect to PostgreSQL: {e}; failing closed");
                    (true, None)
                }
            };
        }
        let path = std::env::var("API_DB_PATH").unwrap_or_else(|_| "api_v1.sqlite3".to_owned());
        Self::login_context_at(token, &path).await
    }

    async fn login_context_at(token: &str, path: &str) -> (bool, Option<String>) {
        if !std::path::Path::new(path).exists() {
            return (false, None);
        }
        let pool = match crate::db::connect_sqlite(path, true, false, 1).await {
            Ok(p) => p,
            Err(e) => {
                log::warn!("login_context: cannot open {path}: {e}; failing closed");
                return (true, None);
            }
        };
        let result = Self::login_context_pool(token, &pool, path).await;
        pool.close().await;
        result
    }

    async fn login_context_pool(
        token: &str,
        pool: &crate::db::DbPool,
        path: &str,
    ) -> (bool, Option<String>) {
        let must_login = match crate::db::query("select value from settings where key = 'must_login'")
            .fetch_optional(pool)
            .await
        {
            Ok(Some(row)) => match row.try_get::<String, _>("value") {
                Ok(v) => v == "1",
                Err(e) => {
                    log::warn!("login_context: bad must_login value in {path}: {e}; failing closed");
                    return (true, None);
                }
            },
            Ok(None) => false,
            Err(e) => {
                log::warn!("login_context: must_login query failed in {path}: {e}; failing closed");
                return (true, None);
            }
        };
        let device_id = if token.is_empty() {
            None
        } else {
            match crate::db::query(
                "select ct.device_id from client_tokens ct left join users u on u.username = ct.username where ct.token = ? and coalesce(u.disabled, 0) = 0",
            )
            .bind(token)
            .fetch_optional(pool)
            .await
            {
                Ok(row) => match row {
                    Some(row) => match row.try_get::<String, _>("device_id") {
                        Ok(d) => Some(d),
                        Err(e) => {
                            log::warn!(
                                "login_context: bad device_id in {path}: {e}; failing closed"
                            );
                                    return (true, None);
                        }
                    },
                    None => None,
                },
                Err(e) => {
                    log::warn!("login_context: token query failed in {path}: {e}; failing closed");
                    return (true, None);
                }
            }
        };
        (must_login, device_id)
    }

    /// Record the relay a session actually used against the device rows
    /// of both peers (devices.last_relay / last_relay_at). `peer_b` is
    /// the controlled peer's id; `peer_a` is the controller's id when
    /// known (login token, or the unique peer registered from its IP).
    /// A device with no devices row (never heartbeated) is simply not
    /// updated — no upsert. Best-effort: any failure only logs, never
    /// breaking the relay flow.
    async fn record_last_relay(peer_b: &str, peer_a: Option<&str>, relay: &str) {
        if relay.is_empty() || peer_b.is_empty() {
            return;
        }
        if crate::db::is_pg() {
            match crate::db::shared_pool().await {
                Ok(pool) => Self::record_last_relay_pool(peer_b, peer_a, relay, &pool).await,
                Err(e) => log::warn!("record_last_relay: cannot connect to PostgreSQL: {e}"),
            }
            return;
        }
        let path = std::env::var("API_DB_PATH").unwrap_or_else(|_| "api_v1.sqlite3".to_owned());
        Self::record_last_relay_at(peer_b, peer_a, relay, &path).await
    }

    async fn record_last_relay_at(peer_b: &str, peer_a: Option<&str>, relay: &str, path: &str) {
        if relay.is_empty() || peer_b.is_empty() || !std::path::Path::new(path).exists() {
            return;
        }
        let pool = match crate::db::connect_sqlite(path, false, false, 1).await {
            Ok(p) => p,
            Err(e) => {
                log::warn!("record_last_relay: cannot open {path}: {e}");
                return;
            }
        };
        Self::record_last_relay_pool(peer_b, peer_a, relay, &pool).await;
        pool.close().await;
    }

    async fn record_last_relay_pool(
        peer_b: &str,
        peer_a: Option<&str>,
        relay: &str,
        pool: &crate::db::DbPool,
    ) {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        for id in std::iter::once(peer_b).chain(peer_a) {
            if id.is_empty() {
                continue;
            }
            if let Err(e) = crate::db::query(
                "update devices set last_relay=?, last_relay_at=? where device_id=?",
            )
            .bind(relay)
            .bind(ts)
            .bind(id)
            .execute(pool)
            .await
            {
                log::warn!("record_last_relay: update for {id} failed: {e}");
            }
        }
    }

    async fn handle_punch_hole_request(
        &mut self,
        addr: SocketAddr,
        ph: PunchHoleRequest,
        key: &str,
        ws: bool,
    ) -> ResultType<(RendezvousMessage, Option<SocketAddr>)> {
        let mut ph = ph;
        if !key.is_empty() && ph.licence_key != key {
            log::warn!("Authentication failed from {} for peer {} - invalid key", addr, ph.id);
            let mut msg_out = RendezvousMessage::new();
            msg_out.set_punch_hole_response(PunchHoleResponse {
                failure: punch_hole_response::Failure::LICENSE_MISMATCH.into(),
                ..Default::default()
            });
            return Ok((msg_out, None));
        }
        let id = ph.id;
        // Login context: whether must-login is on, and which device the
        // controller's token was issued for (None when the token is
        // empty or unknown). One read-only database connection answers
        // both questions for the two checks below.
        let (must_login, controller_device) = Self::login_context(&ph.token).await;
        // Refuse self-connection: the controller's login token resolves
        // to the device it was issued for. If that is the target, the
        // controller is asking to control itself. other_failure is
        // shown verbatim by the client, so this surfaces as a readable
        // error instead of the peer's accept/password dialog. A missing
        // or unknown token (logged-out client, lookup failure) fails
        // open: the request proceeds as before.
        if let Some(device_id) = &controller_device {
            if device_id == &id {
                log::info!("Refusing self-connection request from {} for peer {}", addr, id);
                let mut msg_out = RendezvousMessage::new();
                msg_out.set_punch_hole_response(PunchHoleResponse {
                    other_failure: "不能连接本机 / Cannot connect to yourself".to_owned(),
                    ..Default::default()
                });
                return Ok((msg_out, None));
            }
        }
        // Must-login: when enabled, refuse controllers that are not
        // logged in (empty token or token not found in client_tokens).
        // TCP, UDP and WebSocket punch-hole requests all go through
        // this handler, so no transport bypasses the check.
        if Self::must_login_refused(must_login, &controller_device) {
            log::info!(
                "Refusing unauthenticated punch-hole request from {} for peer {} (must-login enabled)",
                addr, id
            );
            let mut msg_out = RendezvousMessage::new();
            msg_out.set_punch_hole_response(PunchHoleResponse {
                other_failure: Self::MUST_LOGIN_REJECT.to_owned(),
                ..Default::default()
            });
            return Ok((msg_out, None));
        }
        // Device-group authorization (v1.1.0): same gate on the
        // relay path below, so neither transport bypasses it.
        if !Self::policy_check(&ph.token, &id, ph.conn_type.value(), addr).await {
            log::info!(
                "Refusing unauthorized punch-hole request from {} for peer {} (device-group policy)",
                addr, id
            );
            let mut msg_out = RendezvousMessage::new();
            msg_out.set_punch_hole_response(PunchHoleResponse {
                other_failure: Self::POLICY_REJECT.to_owned(),
                ..Default::default()
            });
            return Ok((msg_out, None));
        }
        // punch hole request from A, relay to B,
        // check if in same intranet first,
        // fetch local addrs if in same intranet.
        // because punch hole won't work if in the same intranet,
        // all routers will drop such self-connections.
        if let Some(peer) = self.pm.get(&id).await {
            let (elapsed, peer_addr) = {
                let r = peer.read().await;
                (r.last_reg_time.elapsed().as_millis() as i64, r.socket_addr)
            };
            if elapsed >= REG_TIMEOUT {
                let mut msg_out = RendezvousMessage::new();
                msg_out.set_punch_hole_response(PunchHoleResponse {
                    failure: punch_hole_response::Failure::OFFLINE.into(),
                    ..Default::default()
                });
                return Ok((msg_out, None));
            }
            
            // record punch hole request (from addr -> peer id/peer_addr)
            record_punch_req(
                try_into_v4(addr).ip().to_string(),
                try_into_v4(peer_addr).ip().to_string(),
                id.clone(),
            )
            .await;

            let mut msg_out = RendezvousMessage::new();
            let peer_is_lan = self.is_lan(peer_addr);
            let is_lan = self.is_lan(addr);
            let mut relay_server = self.get_relay_server(addr.ip(), peer_addr.ip());
            let relay_required = ALWAYS_USE_RELAY.load(Ordering::SeqCst) || (peer_is_lan ^ is_lan);
            if relay_required {
                if peer_is_lan {
                    // https://github.com/rustdesk/rustdesk-server/issues/24
                    relay_server = self.inner.local_ip.clone()
                }
                ph.nat_type = NatType::SYMMETRIC.into(); // will force relay
            }
            let same_intranet: bool = !ws
                && (peer_is_lan && is_lan || {
                    match (peer_addr, addr) {
                        (SocketAddr::V4(a), SocketAddr::V4(b)) => a.ip() == b.ip(),
                        (SocketAddr::V6(a), SocketAddr::V6(b)) => a.ip() == b.ip(),
                        _ => false,
                    }
                });
            let socket_addr = AddrMangle::encode(addr).into();
            if same_intranet {
                log::debug!(
                    "Fetch local addr {:?} {:?} request from {:?}",
                    id,
                    peer_addr,
                    addr
                );
                msg_out.set_fetch_local_addr(FetchLocalAddr {
                    socket_addr,
                    relay_server,
                    socket_addr_v6: ph.socket_addr_v6,
                    ..Default::default()
                });
            } else {
                let offer = bounded_sdp(ph.webrtc_sdp_offer, !relay_required && !ph.force_relay);
                // An opt-in legacy IPv4 relay race does not change the ICE policy.
                // Keep the live offer and accept the corresponding encrypted answer.
                if !offer.is_empty() && webrtc_fast_race_enabled() {
                    ph.nat_type = NatType::SYMMETRIC.into();
                }
                log::debug!(
                    "Punch hole {:?} {:?} request from {:?} (udp_port={}, v6_len={}, webrtc={})",
                    id,
                    peer_addr,
                    addr,
                    ph.udp_port,
                    ph.socket_addr_v6.len(),
                    !offer.is_empty()
                );
                msg_out.set_punch_hole(PunchHole {
                    socket_addr,
                    nat_type: ph.nat_type,
                    relay_server,
                    udp_port: ph.udp_port,
                    force_relay: ph.force_relay,
                    upnp_port: ph.upnp_port,
                    socket_addr_v6: ph.socket_addr_v6,
                    webrtc_sdp_offer: offer,
                    ..Default::default()
                });
            }
            Ok((msg_out, Some(peer_addr)))
        } else {
            let mut msg_out = RendezvousMessage::new();
            msg_out.set_punch_hole_response(PunchHoleResponse {
                failure: punch_hole_response::Failure::ID_NOT_EXIST.into(),
                ..Default::default()
            });
            Ok((msg_out, None))
        }
    }

    #[inline]
    async fn handle_online_request(
        &mut self,
        stream: &mut FramedStream,
        peers: Vec<String>,
    ) -> ResultType<()> {
        let mut states = BytesMut::zeroed((peers.len() + 7) / 8);
        for (i, peer_id) in peers.iter().enumerate() {
            if let Some(peer) = self.pm.get_in_memory(peer_id).await {
                let elapsed = peer.read().await.last_reg_time.elapsed().as_millis() as i64;
                // bytes index from left to right
                let states_idx = i / 8;
                let bit_idx = 7 - i % 8;
                if elapsed < REG_TIMEOUT {
                    states[states_idx] |= 0x01 << bit_idx;
                }
            }
        }

        let mut msg_out = RendezvousMessage::new();
        msg_out.set_online_response(OnlineResponse {
            states: states.into(),
            ..Default::default()
        });
        stream.send(&msg_out).await?;

        Ok(())
    }

    async fn park_sink(&self, addr: SocketAddr, mut sink: Sink) {
        let addr = try_into_v4(addr);
        let conn_id = sink.conn_id;
        let (outbound, mut incoming) = mpsc::channel(PARKED_QUEUE_SIZE);
        let parked = Arc::downgrade(&self.tcp_punch);
        let mut map = self.tcp_punch.lock().await;
        let writer = tokio::spawn(async move {
            while let Some(msg) = incoming.recv().await {
                if !matches!(
                    timeout(PARKED_WRITE_TIMEOUT_MS, Self::write_sink(&mut sink, msg)).await,
                    Ok(Ok(()))
                ) {
                    break;
                }
            }
            if let Some(parked) = parked.upgrade() {
                let mut map = parked.lock().await;
                if map.get(&addr).map(|entry| entry.conn_id) == Some(conn_id) {
                    map.remove(&addr);
                }
            }
        });
        map.insert(
            addr,
            ParkedSink {
                conn_id,
                outbound,
                ice: None,
                writer,
            },
        );
    }

    async fn send_to_tcp(&self, msg: RendezvousMessage, addr: SocketAddr) {
        let addr = try_into_v4(addr);
        let mut map = self.tcp_punch.lock().await;
        Self::enqueue_parked(&mut map, addr, msg);
    }

    fn try_enqueue_ice(outbound: &mpsc::Sender<RendezvousMessage>, msg: RendezvousMessage) -> bool {
        outbound.capacity() > 1 && outbound.try_send(msg).is_ok()
    }

    fn enqueue_parked(
        map: &mut HashMap<SocketAddr, ParkedSink>,
        addr: SocketAddr,
        msg: RendezvousMessage,
    ) {
        if map.get(&addr).is_some_and(|entry| entry.outbound.try_send(msg).is_err()) {
            map.remove(&addr);
        }
    }

    async fn write_sink(sink: &mut Sink, msg: RendezvousMessage) -> ResultType<()> {
        let mut bytes = msg.write_to_bytes()?;
        if let Some(enc) = sink.key.lock().await.as_mut() {
            bytes = enc.enc(&bytes);
        }
        match &mut sink.tx {
            SinkType::TcpStream(s) => s.send(Bytes::from(bytes)).await?,
            SinkType::Ws(ws) => ws.send(tungstenite::Message::Binary(Bytes::from(bytes))).await?,
        }
        Ok(())
    }

    async fn send_to_sink(sink: &mut Option<Sink>, msg: RendezvousMessage) {
        if let Some(sink) = sink.as_mut() {
            if let Ok(result) = timeout(PARKED_WRITE_TIMEOUT_MS, Self::write_sink(sink, msg)).await {
                allow_err!(result);
            }
        }
    }

    async fn forward_ice(&self, ice: IceCandidate, sender: SocketAddr, conn_id: u64) {
        if ice.candidate.is_empty() || ice.candidate.len() > MAX_ICE_BYTES
            || ice.session_key.is_empty() || ice.session_key.len() > 128
            || ice.socket_addr.len() > 18
        {
            return;
        }
        let now = Instant::now();
        let sender = try_into_v4(sender);
        let is_forward = !ice.id.is_empty() && ice.socket_addr.is_empty();
        let target = if is_forward {
            sender
        } else if ice.id.is_empty() && !ice.socket_addr.is_empty() {
            let Some(addr) = decode_ice_return(&ice.socket_addr) else { return };
            addr
        } else {
            return;
        };
        let mut map = self.tcp_punch.lock().await;
        let Some(entry) = map.get_mut(&target) else { return };
        if is_forward && entry.conn_id != conn_id {
            return;
        }
        let Some(route) = entry.ice.as_mut() else { return };
        if !route.current(now, &ice.session_key) {
            return;
        }
        let mut msg = RendezvousMessage::new();
        // Use only server-stored routing; do not forward client-supplied addressing.
        let peer_addr = route.peer_addr;
        if is_forward {
            if route.peer != ice.id || !route.outbound.take(now) {
                return;
            }
            let Ok(permit) = ICE_UDP_BUDGET.clone().try_acquire_owned() else { return };
            msg.set_ice_candidate(IceCandidate {
                session_key: ice.session_key,
                candidate: ice.candidate,
                ..Default::default()
            });
            let _ = self.tx.send(Data::Ice(msg.into(), peer_addr, Arc::new(permit)));
        } else {
            // The stock answerer reconnects on a separate encrypted TCP socket,
            // so source port cannot be pinned. The expected peer IP and offer
            // fingerprint bind it to the attempt, not to a cryptographic device ID.
            if sender.ip() != peer_addr.ip() || ice.socket_addr != route.return_key
                || !route.inbound.take(now)
            {
                return;
            }
            msg.set_ice_candidate(IceCandidate {
                session_key: ice.session_key,
                candidate: ice.candidate,
                ..Default::default()
            });
            // Keep the last writer slot for the answer or another control message.
            // A congested best-effort ICE update must not abort the signaling sink.
            Self::try_enqueue_ice(&entry.outbound, msg);
        }
    }

    #[inline]
    async fn handle_tcp_punch_hole_request(
        &mut self,
        addr: SocketAddr,
        ph: PunchHoleRequest,
        key: &str,
        ws: bool,
    ) -> ResultType<()> {
        let peer = ph.id.clone();
        let (mut msg, to_addr) = self.handle_punch_hole_request(addr, ph, key, ws).await?;
        if let Some(entry) = self.tcp_punch.lock().await.get_mut(&try_into_v4(addr)) {
            match to_addr.zip(offer_fingerprint(&msg.punch_hole().webrtc_sdp_offer)) {
                Some((peer_addr, fingerprint)) => {
                    // Retries of the same offer must not refresh age or quota.
                    let same = entry.ice.as_ref().is_some_and(|route|
                        route.peer == peer && route.peer_addr == try_into_v4(peer_addr)
                        && route.fingerprint == fingerprint);
                    let return_key = msg.punch_hole().socket_addr.clone();
                    if !same {
                        entry.ice = Some(IceAttempt::new(peer, peer_addr, fingerprint, return_key));
                    } else if let Some(route) = &mut entry.ice {
                        msg.mut_punch_hole().socket_addr = route.return_key.clone();
                    }
                }
                None => entry.ice = None,
            }
        }
        if let Some(addr) = to_addr {
            self.tx.send(Data::Msg(msg.into(), addr))?;
        } else {
            self.send_to_tcp(msg, addr).await;
        }
        Ok(())
    }

    #[inline]
    async fn handle_udp_punch_hole_request(
        &mut self,
        addr: SocketAddr,
        ph: PunchHoleRequest,
        key: &str,
    ) -> ResultType<()> {
        let (msg, to_addr) = self.handle_punch_hole_request(addr, ph, key, false).await?;
        self.tx.send(Data::Msg(
            msg.into(),
            match to_addr {
                Some(addr) => addr,
                None => addr,
            },
        ))?;
        Ok(())
    }

    async fn check_ip_blocker(&self, ip: &str, id: &str) -> bool {
        let mut lock = IP_BLOCKER.lock().await;
        let now = Instant::now();
        if let Some(old) = lock.get_mut(ip) {
            let counter = &mut old.0;
            if counter.1.elapsed().as_secs() > IP_BLOCK_DUR {
                counter.0 = 0;
            } else if counter.0 > 30 {
                return false;
            }
            counter.0 += 1;
            counter.1 = now;

            let counter = &mut old.1;
            let is_new = counter.0.get(id).is_none();
            if counter.1.elapsed().as_secs() > DAY_SECONDS {
                counter.0.clear();
            } else if counter.0.len() > 300 {
                return !is_new;
            }
            if is_new {
                counter.0.insert(id.to_owned());
            }
            counter.1 = now;
        } else {
            lock.insert(ip.to_owned(), ((0, now), (Default::default(), now)));
        }
        true
    }

    fn parse_relay_servers(&mut self, relay_servers: &str) {
        let rs = get_servers(relay_servers, "relay-servers");
        self.relay_servers0 = Arc::new(rs);
        self.relay_servers = self.relay_servers0.clone();
    }

    fn get_relay_server(&self, pa: IpAddr, pb: IpAddr) -> String {
        if self.relay_servers.is_empty() {
            return "".to_owned();
        } else if self.relay_servers.len() == 1 {
            return self.relay_servers[0].clone();
        }
        let rotation = ROTATION_RELAY_SERVER.fetch_add(1, Ordering::SeqCst);
        // v27: when a geo city db is loaded, offer the relay nearest to
        // both peers (rotating within the near set); otherwise rotate
        // through the full list as before.
        if let Some(i) = crate::geo_relay::pick_for(&self.relay_servers, pa, pb, rotation) {
            return self.relay_servers[i].clone();
        }
        self.relay_servers[rotation % self.relay_servers.len()].clone()
    }

    async fn check_cmd(&self, cmd: &str) -> String {
        use std::fmt::Write as _;

        let mut res = "".to_owned();
        let mut fds = cmd.trim().split(' ');
        match fds.next() {
            Some("h") => {
                res = format!(
                    "{}\n{}\n{}\n{}\n{}\n{}\n{}\n",
                    "relay-servers(rs) <separated by ,>",
                    "reload-geo(rg)",
                    "ip-blocker(ib) [<ip>|<number>] [-]",
                    "ip-changes(ic) [<id>|<number>] [-]",
                    "punch-requests(pr) [<number>] [-]",
                    "always-use-relay(aur)",
                    "test-geo(tg) <ip1> <ip2>"
                )
            }
            Some("relay-servers" | "rs") => {
                if let Some(rs) = fds.next() {
                    self.tx.send(Data::RelayServers0(rs.to_owned())).ok();
                } else {
                    for ip in self.relay_servers.iter() {
                        let _ = writeln!(res, "{ip}");
                    }
                }
            }
            Some("ip-blocker" | "ib") => {
                let mut lock = IP_BLOCKER.lock().await;
                lock.retain(|&_, (a, b)| {
                    a.1.elapsed().as_secs() <= IP_BLOCK_DUR
                        || b.1.elapsed().as_secs() <= DAY_SECONDS
                });
                res = format!("{}\n", lock.len());
                let ip = fds.next();
                let mut start = ip.map(|x| x.parse::<i32>().unwrap_or(-1)).unwrap_or(-1);
                if start < 0 {
                    if let Some(ip) = ip {
                        if let Some((a, b)) = lock.get(ip) {
                            let _ = writeln!(
                                res,
                                "{}/{}s {}/{}s",
                                a.0,
                                a.1.elapsed().as_secs(),
                                b.0.len(),
                                b.1.elapsed().as_secs()
                            );
                        }
                        if fds.next() == Some("-") {
                            lock.remove(ip);
                        }
                    } else {
                        start = 0;
                    }
                }
                if start >= 0 {
                    let mut it = lock.iter();
                    for i in 0..(start + 10) {
                        let x = it.next();
                        if x.is_none() {
                            break;
                        }
                        if i < start {
                            continue;
                        }
                        if let Some((ip, (a, b))) = x {
                            let _ = writeln!(
                                res,
                                "{}: {}/{}s {}/{}s",
                                ip,
                                a.0,
                                a.1.elapsed().as_secs(),
                                b.0.len(),
                                b.1.elapsed().as_secs()
                            );
                        }
                    }
                }
            }
            Some("ip-changes" | "ic") => {
                let mut lock = IP_CHANGES.lock().await;
                lock.retain(|&_, v| v.0.elapsed().as_secs() < IP_CHANGE_DUR_X2 && v.1.len() > 1);
                res = format!("{}\n", lock.len());
                let id = fds.next();
                let mut start = id.map(|x| x.parse::<i32>().unwrap_or(-1)).unwrap_or(-1);
                if !(0..=10_000_000).contains(&start) {
                    if let Some(id) = id {
                        if let Some((tm, ips)) = lock.get(id) {
                            let _ = writeln!(res, "{}s {:?}", tm.elapsed().as_secs(), ips);
                        }
                        if fds.next() == Some("-") {
                            lock.remove(id);
                        }
                    } else {
                        start = 0;
                    }
                }
                if start >= 0 {
                    let mut it = lock.iter();
                    for i in 0..(start + 10) {
                        let x = it.next();
                        if x.is_none() {
                            break;
                        }
                        if i < start {
                            continue;
                        }
                        if let Some((id, (tm, ips))) = x {
                            let _ = writeln!(res, "{}: {}s {:?}", id, tm.elapsed().as_secs(), ips,);
                        }
                    }
                }
            }
            Some("punch-requests" | "pr") => {
                use std::fmt::Write as _;
                let mut lock = PUNCH_REQS.lock().await;
                let arg = fds.next();
                if let Some("-") = arg { lock.clear(); }
                else {
                    let mut start = arg.and_then(|x| x.parse::<usize>().ok()).unwrap_or(0);
                    let mut page_size = fds.next().and_then(|x| x.parse::<usize>().ok()).unwrap_or(10);
                    if page_size == 0 { page_size = 10; }
                    for (_, e) in lock.iter().enumerate().skip(start).take(page_size) {
                        let age = e.tm.elapsed();
                        let event_system = std::time::SystemTime::now() - age;
                        let event_iso = chrono::DateTime::<chrono::Utc>::from(event_system)
                            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
                        let _ = writeln!(res, "{} {} -> {}@{}", event_iso, e.from_ip, e.to_id, e.to_ip);
                    }
                }
            }
            Some("always-use-relay" | "aur") => {
                if let Some(rs) = fds.next() {
                    if rs.to_uppercase() == "Y" {
                        ALWAYS_USE_RELAY.store(true, Ordering::SeqCst);
                    } else {
                        ALWAYS_USE_RELAY.store(false, Ordering::SeqCst);
                    }
                    self.tx.send(Data::RelayServers0(rs.to_owned())).ok();
                } else {
                    let _ = writeln!(
                        res,
                        "ALWAYS_USE_RELAY: {:?}",
                        ALWAYS_USE_RELAY.load(Ordering::SeqCst)
                    );
                }
            }
            Some("test-geo" | "tg") => {
                if let Some(rs) = fds.next() {
                    if let Ok(a) = rs.parse::<IpAddr>() {
                        if let Some(rs) = fds.next() {
                            if let Ok(b) = rs.parse::<IpAddr>() {
                                res = format!("{:?}", self.get_relay_server(a, b));
                            }
                        } else {
                            res = format!("{:?}", self.get_relay_server(a, a));
                        }
                    }
                }
            }
            _ => {}
        }
        res
    }

    /// Handles loopback console requests and external NAT or online-status queries.
    async fn handle_listener2(&self, stream: TcpStream, addr: SocketAddr) {
        let mut rs = self.clone();
        let ip = try_into_v4(addr).ip();
        if ip.is_loopback() {
            tokio::spawn(async move {
                let mut stream = stream;
                let mut buffer = [0; 1024];
                if let Ok(Ok(n)) = timeout(1000, stream.read(&mut buffer[..])).await {
                    if let Ok(data) = std::str::from_utf8(&buffer[..n]) {
                        let res = rs.check_cmd(data).await;
                        if let Err(err) = timeout(1000, stream.write_all(res.as_bytes()))
                            .await
                            .unwrap_or_else(|elapsed| Err(elapsed.into()))
                        {
                            log::warn!("Failed to send the console reply: {err}");
                        }
                    }
                }
            });
            return;
        }
        let mut stream = FramedStream::from(stream, addr);
        stream.codec_mut().set_max_packet_length(*MAX_MESSAGE);
        tokio::spawn(async move {
            let mut stream = stream;
            if let Some(Ok(bytes)) = stream.next_timeout(30_000).await {
                if let Ok(msg_in) = RendezvousMessage::parse_from_bytes(&bytes) {
                    match msg_in.union {
                        Some(rendezvous_message::Union::TestNatRequest(_)) => {
                            let mut msg_out = RendezvousMessage::new();
                            msg_out.set_test_nat_response(TestNatResponse {
                                port: addr.port() as _,
                                ..Default::default()
                            });
                            stream.send(&msg_out).await.ok();
                        }
                        Some(rendezvous_message::Union::OnlineRequest(or)) => {
                            allow_err!(rs.handle_online_request(&mut stream, or.peers).await);
                        }
                        _ => {}
                    }
                }
            }
        });
    }

    async fn handle_listener(&self, stream: TcpStream, addr: SocketAddr, key: &str, ws: bool) {
        log::debug!("Tcp connection from {:?}, ws: {}", addr, ws);
        let mut rs = self.clone();
        let key = key.to_owned();
        tokio::spawn(async move {
            allow_err!(rs.handle_listener_inner(stream, addr, &key, ws).await);
        });
    }

    /// Processes rendezvous messages on an accepted TCP or WebSocket connection.
    #[inline]
    async fn handle_listener_inner(
        &mut self,
        stream: TcpStream,
        mut addr: SocketAddr,
        key: &str,
        ws: bool,
    ) -> ResultType<()> {
        let conn_id = NEXT_CONN_ID.fetch_add(1, Ordering::Relaxed);
        let mut sink;
        let mut candidates = IceBudget::new();
        if ws {
            use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
            let callback = |req: &Request, response: Response| {
                let headers = req.headers();
                // X-Real-IP / X-Forwarded-For are trusted as-is so that the real
                // client IP is preserved when the WebSocket port runs behind a
                // reverse proxy (WSS). They are NOT validated: anyone who can reach
                // this port directly can spoof an arbitrary IP, bypassing IP-based
                // rate limiting / blocking and corrupting logged IPs. Do not expose
                // the WebSocket port directly to untrusted networks; only the
                // reverse proxy, which overwrites these headers, should be able to
                // connect to it.
                // https://github.com/rustdesk/rustdesk-server/issues/634
                let real_ip = headers
                    .get("X-Real-IP")
                    .or_else(|| headers.get("X-Forwarded-For"))
                    .and_then(|header_value| header_value.to_str().ok());
                if let Some(ip) = real_ip {
                    if let Ok(ip) = ip.parse() {
                        addr = SocketAddr::new(ip, addr.port());
                    }
                }
                Ok(response)
            };
            let ws_config = tungstenite::protocol::WebSocketConfig::default()
                .max_message_size(Some(*MAX_MESSAGE))
                .max_frame_size(Some((*MAX_MESSAGE).min(WS_DEFAULT_MAX_FRAME_SIZE)))
                .read_buffer_size(WS_BUFFER_SIZE)
                .write_buffer_size(WS_BUFFER_SIZE);
            let ws_stream = timeout(
                30_000,
                tokio_tungstenite::accept_hdr_async_with_config(stream, callback, Some(ws_config)),
            )
            .await??;
            let (a, mut b) = ws_stream.split();
            sink = Some(Sink {
                conn_id,
                tx: SinkType::Ws(a),
                key: Arc::new(Mutex::new(None)),
            });
            while let Ok(Some(Ok(msg))) = timeout(30_000, b.next()).await {
                if let tungstenite::Message::Binary(bytes) = msg {
                    if !self.handle_tcp(&bytes, &mut sink, addr, key, ws, conn_id, false, &mut candidates).await {
                        break;
                    }
                }
            }
        } else {
            let mut framed = Framed::new(stream, BytesCodec::new());
            framed.codec_mut().set_max_packet_length(*MAX_MESSAGE);
            let (a, mut b) = framed.split();
            // The stream key is shared between the sink (send_to_sink
            // encrypts with it) and this read loop (decrypts with it); the
            // KeyExchange branch in handle_tcp arms it once the client
            // answers phase 1.
            let enc = Arc::new(Mutex::new(None));
            sink = Some(Sink {
                conn_id,
                tx: SinkType::TcpStream(a),
                key: enc.clone(),
            });
            // Phase 1 of the secure_tcp key exchange: clients that speak it
            // encrypt from here on. Without a signing key there is nothing
            // to sign phase 1 with, so fall back to the empty greeting: a
            // parseable non-KeyExchange first message makes clients
            // >= 1.5.0 proceed unencrypted, the documented fallback for
            // pre-exchange servers. WebSocket clients skip secure_tcp, so no
            // greeting there.
            if self.inner.sk.is_some() {
                self.key_exchange_phase1(addr, &mut sink).await;
            } else {
                Self::send_to_sink(&mut sink, RendezvousMessage::new()).await;
            }
            while let Ok(Some(Ok(mut bytes))) = timeout(30_000, b.next()).await {
                let encrypted = {
                    let mut enc_lock = enc.lock().await;
                    if let Some(enc) = enc_lock.as_mut() {
                        if enc.dec(&mut bytes).is_err() {
                            log::warn!("Decryption error from {addr}");
                            break;
                        }
                    }
                    enc_lock.is_some()
                };
                if !self.handle_tcp(&bytes, &mut sink, addr, key, ws, conn_id, encrypted, &mut candidates).await {
                    break;
                }
            }
        }
        if sink.is_none() {
            let addr_k = try_into_v4(addr);
            let mut map = self.tcp_punch.lock().await;
            if map.get(&addr_k).map(|p| p.conn_id) == Some(conn_id) {
                map.remove(&addr_k);
            }
        }
        log::debug!("Tcp connection from {:?} closed", addr);
        Ok(())
    }

    /// Phase 1 of the secure_tcp key exchange (KX v0, ported from
    /// sctgdesk-server, AGPL-3.0): send our X25519 public key signed with
    /// the persistent Ed25519 server key. The client verifies the
    /// signature against its configured rendezvous key, seals a fresh
    /// symmetric key to the X25519 key and answers with a KeyExchange
    /// message (phase 2, handled in handle_tcp). No version field: our
    /// proto predates it, so clients read version 0 and run KX v0, which
    /// uses one symmetric key for both directions. A genuine Curve25519
    /// public key always has its top bit clear, so v1-capable clients do
    /// not demand signed parameters from us.
    async fn key_exchange_phase1(&mut self, addr: SocketAddr, sink: &mut Option<Sink>) {
        let Some(sk) = &self.inner.sk else {
            return;
        };
        log::debug!(
            "KeyExchange phase 1: send our pk to {addr} in a message signed with our server key"
        );
        let mut msg_out = RendezvousMessage::new();
        let sm = sign::sign(&self.inner.secure_tcp_pk_b.0, sk);
        msg_out.set_key_exchange(KeyExchange {
            keys: vec![Bytes::from(sm)],
            ..Default::default()
        });
        Self::send_to_sink(sink, msg_out).await;
    }

    #[inline]
    async fn get_pk(&mut self, version: &str, id: String) -> Bytes {
        if version.is_empty() || self.inner.sk.is_none() {
            Bytes::new()
        } else {
            match self.pm.get(&id).await {
                Some(peer) => {
                    let pk = peer.read().await.pk.clone();
                    sign::sign(
                        &hbb_common::message_proto::IdPk {
                            id,
                            pk,
                            ..Default::default()
                        }
                        .write_to_bytes()
                        .unwrap_or_default(),
                        self.inner.sk.as_ref().unwrap(),
                    )
                    .into()
                }
                _ => Bytes::new(),
            }
        }
    }

    #[inline]
    fn get_server_sk(key: &str) -> ResultType<(String, Option<sign::SecretKey>)> {
        let mut out_sk = None;
        let mut key = key.to_owned();
        if let Ok(sk) = base64::decode(&key) {
            if sk.len() == sign::SECRETKEYBYTES {
                log::info!("The key is a crypto private key");
                key = base64::encode(&sk[(sign::SECRETKEYBYTES / 2)..]);
                let mut tmp = [0u8; sign::SECRETKEYBYTES];
                tmp[..].copy_from_slice(&sk);
                out_sk = Some(sign::SecretKey(tmp));
            }
        }

        if key.is_empty() || key == "-" || key == "_" {
            let (pk, sk) = crate::common::gen_sk(0)?;
            out_sk = sk;
            if !key.is_empty() {
                key = pk;
            }
        }

        if !key.is_empty() {
            log::info!("Key: {}", key);
        }
        Ok((key, out_sk))
    }

    #[inline]
    fn is_lan(&self, addr: SocketAddr) -> bool {
        if let Some(network) = &self.inner.mask {
            match addr {
                SocketAddr::V4(v4_socket_addr) => {
                    return network.contains(*v4_socket_addr.ip());
                }

                SocketAddr::V6(v6_socket_addr) => {
                    if let Some(v4_addr) = v6_socket_addr.ip().to_ipv4() {
                        return network.contains(v4_addr);
                    }
                }
            }
        }
        false
    }
}

async fn check_relay_servers(rs0: Arc<RelayServers>, tx: Sender) {
    let mut futs = Vec::new();
    let rs = Arc::new(Mutex::new(Vec::new()));
    for x in rs0.iter() {
        let mut host = x.to_owned();
        if !host.contains(':') {
            host = format!("{}:{}", host, config::RELAY_PORT);
        }
        let rs = rs.clone();
        let x = x.clone();
        futs.push(tokio::spawn(async move {
            if FramedStream::new(&host, None, CHECK_RELAY_TIMEOUT)
                .await
                .is_ok()
            {
                rs.lock().await.push(x);
            }
        }));
    }
    join_all(futs).await;
    log::debug!("check_relay_servers");
    let rs = std::mem::take(&mut *rs.lock().await);
    if !rs.is_empty() {
        tx.send(Data::RelayServers(rs)).ok();
    }
}

// temp solution to solve udp socket failure
async fn test_hbbs(addr: SocketAddr) -> ResultType<()> {
    let mut addr = addr;
    if addr.ip().is_unspecified() {
        addr.set_ip(if addr.is_ipv4() {
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        } else {
            IpAddr::V6(Ipv6Addr::LOCALHOST)
        });
    }

    let mut socket = FramedSocket::new(config::Config::get_any_listen_addr(addr.is_ipv4())).await?;
    let mut msg_out = RendezvousMessage::new();
    msg_out.set_register_peer(RegisterPeer {
        id: "(:test_hbbs:)".to_owned(),
        ..Default::default()
    });
    let mut last_time_recv = Instant::now();

    let mut timer = interval(Duration::from_secs(1));
    loop {
        tokio::select! {
          _ = timer.tick() => {
              if last_time_recv.elapsed().as_secs() > 12 {
                  bail!("Timeout of test_hbbs");
              }
              socket.send(&msg_out, addr).await?;
          }
          Some(Ok((bytes, _))) = socket.next() => {
              if let Ok(msg_in) = RendezvousMessage::parse_from_bytes(&bytes) {
                 log::trace!("Recv {:?} of test_hbbs", msg_in);
                 last_time_recv = Instant::now();
              }
          }
        }
    }
}

#[inline]
async fn send_rk_res(
    socket: &mut FramedSocket,
    addr: SocketAddr,
    res: register_pk_response::Result,
) -> ResultType<()> {
    let mut msg_out = RendezvousMessage::new();
    msg_out.set_register_pk_response(RegisterPkResponse {
        result: res.into(),
        ..Default::default()
    });
    socket.send(&msg_out, addr).await
}

async fn create_udp_listener(
    bind_addr: Option<IpAddr>,
    port: i32,
    rmem: usize,
) -> ResultType<FramedSocket> {
    if let Some(bind_addr) = bind_addr {
        let addr = SocketAddr::new(bind_addr, port as _);
        return FramedSocket::new_reuse(&addr, true, rmem).await;
    }
    let addr = SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), port as _);
    if let Ok(s) = FramedSocket::new_reuse(&addr, true, rmem).await {
        log::debug!("listen on udp {:?}", s.local_addr());
        return Ok(s);
    }
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port as _);
    let s = FramedSocket::new_reuse(&addr, true, rmem).await?;
    log::debug!("listen on udp {:?}", s.local_addr());
    Ok(s)
}

#[inline]
async fn create_tcp_listener(bind_addr: Option<IpAddr>, port: i32) -> ResultType<TcpListener> {
    let s = listen_tcp(bind_addr, port as _).await?;
    log::debug!("listen on tcp {:?}", s.local_addr());
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn max_message_kb_falls_back_to_default_and_is_capped() {
        assert_eq!(max_message_kb(""), DEFAULT_MAX_MESSAGE_KB);
        assert_eq!(max_message_kb("0"), DEFAULT_MAX_MESSAGE_KB);
        assert_eq!(max_message_kb("abc"), DEFAULT_MAX_MESSAGE_KB);
        assert_eq!(max_message_kb("256"), 256);
        assert_eq!(max_message_kb(&usize::MAX.to_string()), MAX_MESSAGE_KB_CAP);
    }

    #[test]
    fn default_message_bound_holds_an_online_query_for_5000_ids() {
        let mut msg = RendezvousMessage::new();
        msg.set_online_request(OnlineRequest {
            id: "1234567890".to_owned(),
            peers: (0..5000).map(|i| format!("{i:010}")).collect(),
            ..Default::default()
        });
        let len = msg.write_to_bytes().unwrap().len();
        assert!(len <= DEFAULT_MAX_MESSAGE_KB << 10, "{len}");
    }

    #[test]
    fn relay_uuid_validation() {
        let uuid = "e4c181d0-41c7-4ae6-8ef0-36581b6b2b12";
        assert_eq!(validate_relay_response(uuid, "relay.example"), Ok(()));
        assert_eq!(validate_relay_response("", ""), Ok(()));
        let max_len = "a".repeat(128);
        for value in [
            uuid,
            "E4C181D0-41C7-4AE6-8EF0-36581B6B2B12",
            "e4c181d041c74ae68ef036581b6b2b12",
            "01890a5d-ac96-774b-bcce-b302099a8057",
            "01ARZ3NDEKTSV4RRFFQ69G5FAV",
            "a_b-c",
            max_len.as_str(),
        ] {
            assert_eq!(validate_relay_uuid(value), Ok(()), "rejected {value:?}");
        }
        let too_long = "a".repeat(129);
        for value in [
            "",
            "\r\nPING\r\n",
            "e4c181d0-41c7-4ae6-8ef0-36581b6b2b12\n",
            "e4c181d0 41c7",
            "{e4c181d0-41c7-4ae6-8ef0-36581b6b2b12}",
            "e4c181d0\0",
            "é",
            too_long.as_str(),
        ] {
            assert!(validate_relay_uuid(value).is_err(), "accepted {value:?}");
            assert!(validate_relay_response(value, "relay.example").is_err());
        }
    }

    #[hbb_common::tokio::test]
    async fn udp_listener_uses_bind_address() {
        let bind_addr = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let socket = create_udp_listener(Some(bind_addr), 0, 0).await.unwrap();
        assert_eq!(socket.local_addr().unwrap().ip(), bind_addr);
    }

    #[test]
    fn must_login_refused_matrix() {
        // switch off: empty/unknown/valid tokens all pass (fail open)
        assert!(!RendezvousServer::must_login_refused(false, &None));
        assert!(!RendezvousServer::must_login_refused(
            false,
            &Some("111222333".to_owned())
        ));
        // switch on: empty/unknown refused, valid passes
        assert!(RendezvousServer::must_login_refused(true, &None));
        assert!(!RendezvousServer::must_login_refused(
            true,
            &Some("111222333".to_owned())
        ));
    }

    #[test]
    fn policy_allowed_matrix() {
        let a = RendezvousServer::policy_allowed;
        // open mode, group without grants (incl. ungrouped): unrestricted
        assert!(a(false, false, false, false, false, 0, 1));
        assert!(a(false, false, false, false, true, 0, 2));
        // open mode, group with grants: grant must cover the type
        assert!(a(false, true, false, false, true, 1, 1));
        assert!(!a(false, true, false, false, true, 1, 2));
        assert!(!a(false, true, false, false, true, 0, 1));
        assert!(!a(false, true, false, false, false, 31, 1));
        // strict mode: ungrouped/no-grant groups also restricted
        assert!(!a(true, false, false, false, true, 0, 1));
        assert!(a(true, true, false, false, true, 8, 8));
        assert!(!a(true, true, false, false, true, 8, 1));
        // admin and owner always pass, even strict + notionally ungranted
        assert!(a(true, false, true, false, true, 0, 16));
        assert!(a(true, true, false, true, true, 0, 4));
        // conn type bits: RDP counts as control
        assert_eq!(RendezvousServer::conn_perm_bit(0), 1);
        assert_eq!(RendezvousServer::conn_perm_bit(3), 1);
        assert_eq!(RendezvousServer::conn_perm_bit(1), 2);
        assert_eq!(RendezvousServer::conn_perm_bit(2), 4);
        assert_eq!(RendezvousServer::conn_perm_bit(5), 8);
        assert_eq!(RendezvousServer::conn_perm_bit(4), 16);
    }

    #[hbb_common::tokio::test]
    async fn policy_check_db() {
        let path = std::env::temp_dir()
            .join(format!("vantdesk-policy-test-{}.sqlite3", std::process::id()))
            .to_string_lossy()
            .to_string();
        let _ = std::fs::remove_file(&path);
        let pool = crate::db::connect_sqlite(&path, false, true, 5).await.unwrap();
        for stmt in [
            "create table settings(key text primary key, value text not null)",
            "create table users(id integer primary key, username text unique, is_admin integer default 0, disabled integer default 0)",
            "create table client_tokens(token text primary key, username text, device_id text default '')",
            "create table devices(device_id text, uuid text, username text, group_id integer)",
            "create table device_groups(id integer primary key, name text)",
            "create table user_groups(id integer primary key, name text)",
            "create table user_group_members(group_id integer, username text)",
            "create table group_grants(id integer primary key, subject_type text, subject text, device_group_id integer, perms integer)",
            "create table op_log(id integer primary key, ts integer, username text, ip text, action text, detail text)",
            "insert into users(username, is_admin) values('admin', 1), ('alice', 0), ('bob', 0), ('carol', 0)",
            "insert into client_tokens(token, username, device_id) values('tok-admin','admin','100'),('tok-alice','alice','101'),('tok-bob','bob','102'),('tok-carol','carol','103')",
            "insert into device_groups(id, name) values(1, 'servers'), (2, 'empty')",
            "insert into devices(device_id, uuid, username, group_id) values('200','u1','alice',1),('201','u2','alice',2),('202','u3','alice',null)",
            "insert into user_groups(id, name) values(1, 'ops')",
            "insert into user_group_members(group_id, username) values(1, 'bob')",
            "insert into group_grants(subject_type, subject, device_group_id, perms) values('user_group','ops',1,1)",
        ] {
            crate::db::query(stmt).execute(&pool).await.unwrap();
        }
        pool.close().await;
        let addr = SocketAddr::from(([127, 0, 0, 1], 12345));
        let check = |token: &'static str, target: &'static str, conn: i32| {
            let path = path.clone();
            async move {
                RendezvousServer::policy_check_at(token, target, conn, addr, &path).await
            }
        };
        // open mode: bob via user-group grant may control, not file-transfer
        assert!(check("tok-bob", "200", 0).await);
        assert!(!check("tok-bob", "200", 1).await);
        // carol has no grant on a granted group
        assert!(!check("tok-carol", "200", 0).await);
        // owner and admin always pass
        assert!(check("tok-alice", "200", 1).await);
        assert!(check("tok-admin", "200", 5).await);
        // open mode: grant-less group and ungrouped unrestricted, even logged out
        assert!(check("", "201", 0).await);
        assert!(check("", "202", 0).await);
        assert!(check("bad-token", "202", 0).await);
        // strict mode
        let pool = crate::db::connect_sqlite(&path, false, false, 5).await.unwrap();
        crate::db::query("insert into settings(key, value) values('policy_strict', '1')")
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;
        assert!(!check("tok-carol", "201", 0).await);
        assert!(!check("tok-carol", "202", 0).await);
        assert!(!check("", "202", 0).await);
        assert!(check("tok-alice", "202", 0).await);
        assert!(check("tok-bob", "200", 0).await);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn sdp_limit_is_in_bytes_and_disabled_routes_omit_it() {
        let limit = "x".repeat(MAX_WEBRTC_SDP_BYTES);
        assert_eq!(bounded_sdp(limit.clone(), true), limit);
        assert!(bounded_sdp("é".repeat(MAX_WEBRTC_SDP_BYTES / 2 + 1), true).is_empty());
        assert!(bounded_sdp("offer".to_owned(), false).is_empty());
    }

    #[hbb_common::tokio::test]
    async fn parked_queue_keeps_both_transport_responses_in_order() {
        let addr = SocketAddr::from(([127, 0, 0, 1], 21116));
        let (outbound, mut incoming) = mpsc::channel(PARKED_QUEUE_SIZE);
        let parked = ParkedSink {
            conn_id: 1,
            outbound,
            ice: None,
            writer: tokio::spawn(std::future::pending::<()>()),
        };
        let mut map = HashMap::from([(addr, parked)]);
        for is_udp in [true, false] {
            let mut msg = RendezvousMessage::new();
            msg.set_punch_hole_response(PunchHoleResponse {
                is_udp,
                ..Default::default()
            });
            RendezvousServer::enqueue_parked(&mut map, addr, msg);
        }
        assert!(incoming.try_recv().unwrap().punch_hole_response().is_udp);
        assert!(!incoming.try_recv().unwrap().punch_hole_response().is_udp);
        for _ in 0..PARKED_QUEUE_SIZE {
            RendezvousServer::enqueue_parked(&mut map, addr, RendezvousMessage::new());
            assert!(map.contains_key(&addr));
        }
        RendezvousServer::enqueue_parked(&mut map, addr, RendezvousMessage::new());
        assert!(!map.contains_key(&addr));
    }

    #[test]
    fn ice_offer_extracts_application_fingerprint_and_rejects_conflict() {
        let fingerprint = format!("sha-256 {}", ["AA"; 32].join(":"));
        let data = format!("v=0\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\na=fingerprint:{fingerprint}\r\n");
        let wrap = |sdp: &str| format!("webrtc://{}", base64::encode(
            serde_json::json!({"type":"offer","sdp":sdp}).to_string()
        ));
        assert_eq!(offer_fingerprint(&wrap(&data)), Some(fingerprint));
        assert!(offer_fingerprint(&wrap(&(data + "a=fingerprint:sha-256 invalid\r\n"))).is_none());
        let addr = SocketAddr::from(([127, 0, 0, 1], 21116));
        assert_eq!(decode_ice_return(&AddrMangle::encode(addr)), Some(addr));
        assert!(decode_ice_return(&[]).is_none());
    }

    #[test]
    fn ice_writer_reserves_a_slot_for_the_answer() {
        let (outbound, mut rx) = mpsc::channel(PARKED_QUEUE_SIZE);
        for _ in 1..PARKED_QUEUE_SIZE {
            let mut msg = RendezvousMessage::new();
            msg.set_ice_candidate(IceCandidate::new());
            assert!(RendezvousServer::try_enqueue_ice(&outbound, msg));
        }
        let mut extra = RendezvousMessage::new();
        extra.set_ice_candidate(IceCandidate::new());
        assert!(!RendezvousServer::try_enqueue_ice(&outbound, extra));
        let mut answer = RendezvousMessage::new();
        answer.set_relay_response(RelayResponse::new());
        assert!(outbound.try_send(answer).is_ok());
        for _ in 1..PARKED_QUEUE_SIZE {
            assert!(matches!(rx.try_recv().unwrap().union, Some(rendezvous_message::Union::IceCandidate(_))));
        }
        assert!(matches!(rx.try_recv().unwrap().union, Some(rendezvous_message::Union::RelayResponse(_))));
    }

    #[test]
    fn ice_budget_bounds_burst_and_lifetime() {
        let mut budget = IceBudget::new();
        let now = budget.window;
        for second in 0..ICE_PER_DIRECTION / ICE_PER_SECOND {
            let time = now + Duration::from_secs(second as u64);
            for _ in 0..ICE_PER_SECOND {
                assert!(budget.take(time));
            }
            assert!(!budget.take(time));
        }
        assert!(!budget.take(now + Duration::from_secs(60)));
        let route = IceAttempt::new(
            "peer".into(), SocketAddr::from(([127, 0, 0, 1], 21116)),
            "bound".into(), Bytes::new(),
        );
        assert!(route.current(route.started, "bound"));
        assert!(!route.current(route.started, "different"));
        assert!(!route.current(route.started + ICE_TTL, "bound"));
    }

    /// Scratch API database for login_context tests: settings table
    /// with an optional must_login row, client_tokens table with the
    /// given (token, device_id) rows, and a users table holding the
    /// tokens' owner 'alice' with the given disabled flag. Each test
    /// uses its own file so parallel tests never share state.
    async fn make_login_db(tag: &str, must_login: Option<&str>, tokens: &[(&str, &str)]) -> String {
        make_login_db_disabled(tag, must_login, tokens, false).await
    }

    async fn make_login_db_disabled(
        tag: &str,
        must_login: Option<&str>,
        tokens: &[(&str, &str)],
        alice_disabled: bool,
    ) -> String {
        let path = std::env::temp_dir().join(format!(
            "hbbs_must_login_{}_{}.sqlite3",
            std::process::id(),
            tag
        ));
        let _ = std::fs::remove_file(&path);
        let pool = crate::db::connect_sqlite(path.to_str().unwrap_or(""), false, true, 1)
            .await
            .unwrap();
        crate::db::query("create table settings(key text primary key, value text not null)")
            .execute(&pool)
            .await
            .unwrap();
        crate::db::query("create table client_tokens(token text primary key, username text not null, device_id text not null default '', uuid text not null default '', created_at integer not null)")
            .execute(&pool)
            .await
            .unwrap();
        crate::db::query("create table users(id integer primary key autoincrement, username text unique not null, password_hash text not null, is_admin integer not null default 0, disabled integer not null default 0, created_at integer not null)")
            .execute(&pool)
            .await
            .unwrap();
        crate::db::query("insert into users(username, password_hash, disabled, created_at) values('alice', '', ?, 0)")
            .bind(if alice_disabled { 1_i64 } else { 0_i64 })
            .execute(&pool)
            .await
            .unwrap();
        if let Some(v) = must_login {
            crate::db::query("insert into settings(key, value) values('must_login', ?)")
                .bind(v)
                .execute(&pool)
                .await
                .unwrap();
        }
        for (token, device) in tokens {
            crate::db::query("insert into client_tokens(token, username, device_id, uuid, created_at) values(?, 'alice', ?, '', 0)")
                .bind(token)
                .bind(device)
                .execute(&pool)
                .await
                .unwrap();
        }
        pool.close().await;
        path.to_string_lossy().into_owned()
    }

    #[hbb_common::tokio::test]
    async fn login_context_missing_db_fails_open() {
        let (must_login, device) = RendezvousServer::login_context_at(
            "tok1",
            "/nonexistent-dir-xyz/no-such-db.sqlite3",
        )
        .await;
        assert!(!must_login);
        assert!(device.is_none());
    }

    #[hbb_common::tokio::test]
    async fn login_context_disabled_user_token_invalid() {
        // must-login on, token exists, but its owner alice is disabled:
        // the token resolves to no device, so the request is refused.
        let path =
            make_login_db_disabled("disabled", Some("1"), &[("tok1", "111222333")], true).await;
        let (must_login, device) = RendezvousServer::login_context_at("tok1", &path).await;
        assert!(must_login);
        assert!(device.is_none());
        assert!(RendezvousServer::must_login_refused(must_login, &device));
        let _ = std::fs::remove_file(&path);
        // even with the switch off the disabled token resolves to no
        // device (it must not authenticate a self-connection either)
        let path =
            make_login_db_disabled("disabled_off", Some("0"), &[("tok1", "111222333")], true)
                .await;
        let (must_login, device) = RendezvousServer::login_context_at("tok1", &path).await;
        assert!(!must_login);
        assert!(device.is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[hbb_common::tokio::test]
    async fn login_context_existing_broken_db_fails_closed() {
        // The file exists but is not a database: queries fail, so the
        // result must be the fail-closed (true, None), not fail open.
        let path = std::env::temp_dir().join(format!(
            "hbbs_must_login_{}_broken.sqlite3",
            std::process::id()
        ));
        std::fs::write(&path, b"this is not a sqlite database").unwrap();
        let path = path.to_string_lossy().into_owned();
        let (must_login, device) = RendezvousServer::login_context_at("tok1", &path).await;
        assert!(must_login);
        assert!(device.is_none());
        assert!(RendezvousServer::must_login_refused(must_login, &device));
        let _ = std::fs::remove_file(&path);
    }

    #[hbb_common::tokio::test]
    async fn login_context_switch_on_resolves_token() {
        let path = make_login_db("on", Some("1"), &[("tok1", "111222333")]).await;
        let (must_login, device) = RendezvousServer::login_context_at("tok1", &path).await;
        assert!(must_login);
        assert_eq!(device.as_deref(), Some("111222333"));
        // unknown token: switch still on, no device
        let (must_login, device) = RendezvousServer::login_context_at("nope", &path).await;
        assert!(must_login);
        assert!(device.is_none());
        // empty token: same
        let (must_login, device) = RendezvousServer::login_context_at("", &path).await;
        assert!(must_login);
        assert!(device.is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[hbb_common::tokio::test]
    async fn login_context_switch_off_or_absent() {
        let path = make_login_db("off", Some("0"), &[("tok1", "111222333")]).await;
        let (must_login, device) = RendezvousServer::login_context_at("tok1", &path).await;
        assert!(!must_login);
        assert_eq!(device.as_deref(), Some("111222333"));
        let _ = std::fs::remove_file(&path);
        let path = make_login_db("absent", None, &[("tok1", "111222333")]).await;
        let (must_login, device) = RendezvousServer::login_context_at("tok1", &path).await;
        assert!(!must_login);
        assert_eq!(device.as_deref(), Some("111222333"));
        let _ = std::fs::remove_file(&path);
    }

    /// Scratch API database for record_last_relay tests: devices table
    /// with the given device ids, all with empty last_relay.
    async fn make_relay_db(tag: &str, devices: &[&str]) -> String {
        let path = std::env::temp_dir().join(format!(
            "hbbs_last_relay_{}_{}.sqlite3",
            std::process::id(),
            tag
        ));
        let _ = std::fs::remove_file(&path);
        let pool = crate::db::connect_sqlite(path.to_str().unwrap_or(""), false, true, 1)
            .await
            .unwrap();
        crate::db::query("create table devices(device_id text not null, uuid text not null, last_relay text not null default '', last_relay_at integer not null default 0, primary key(device_id, uuid))")
            .execute(&pool)
            .await
            .unwrap();
        for d in devices {
            crate::db::query("insert into devices(device_id, uuid) values(?, 'u1')")
                .bind(d)
                .execute(&pool)
                .await
                .unwrap();
        }
        pool.close().await;
        path.to_string_lossy().into_owned()
    }

    /// (last_relay, last_relay_at) for a device, or None when the device
    /// has no row at all.
    async fn last_relay_of(path: &str, device: &str) -> Option<(String, i64)> {
        let pool = crate::db::connect_sqlite(path, true, false, 1).await.unwrap();
        let row = crate::db::query("select last_relay, last_relay_at from devices where device_id=?")
            .bind(device)
            .fetch_optional(&pool)
            .await
            .unwrap();
        pool.close().await;
        row.map(|r| {
            (
                r.try_get::<String, _>("last_relay").unwrap_or_default(),
                r.try_get::<i64, _>("last_relay_at").unwrap_or(0),
            )
        })
    }

    #[hbb_common::tokio::test]
    async fn record_last_relay_updates_both_ends() {
        let path = make_relay_db("both", &["111222333", "999888777"]).await;
        RendezvousServer::record_last_relay_at(
            "999888777",
            Some("111222333"),
            "sramd2.668687.xyz",
            &path,
        )
        .await;
        let (relay_b, at_b) = last_relay_of(&path, "999888777").await.unwrap();
        let (relay_a, at_a) = last_relay_of(&path, "111222333").await.unwrap();
        assert_eq!(relay_b, "sramd2.668687.xyz");
        assert_eq!(relay_a, "sramd2.668687.xyz");
        assert!(at_b > 0 && at_a > 0);
        // unknown device: no row is created, no error
        RendezvousServer::record_last_relay_at("000000000", None, "x.example", &path).await;
        assert_eq!(last_relay_of(&path, "000000000").await, None);
        // empty relay: no-op, the recorded value survives
        RendezvousServer::record_last_relay_at("999888777", None, "", &path).await;
        assert_eq!(
            last_relay_of(&path, "999888777").await.unwrap().0,
            "sramd2.668687.xyz"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[hbb_common::tokio::test]
    async fn record_last_relay_missing_db_fails_open() {
        // must not panic when the API database does not exist (yet)
        RendezvousServer::record_last_relay_at(
            "999888777",
            Some("111222333"),
            "relay.example",
            "/nonexistent-dir-xyz/no-such-db.sqlite3",
        )
        .await;
    }

    #[test]
    fn push_relay_servers_false_without_rendezvous() {
        // v46.2: the live push misses (returns false) when no
        // rendezvous loop runs in this process — the sender is only
        // set by start_with_bind, which no test starts.
        assert!(!push_relay_servers("relay.example.com"));
    }

    #[hbb_common::tokio::test]
    async fn punch_reqs_bounded() {
        let max = *PUNCH_REQ_MAX;
        // 31 ids keep every request just outside the 30-entry dedupe window;
        // one request at least, so MAX_PUNCH_REQUESTS=0 is exercised too
        for i in 0..(max * 2).max(1) {
            record_punch_req(
                "1.2.3.4".to_owned(),
                "5.6.7.8".to_owned(),
                format!("peer{}", i % 31),
            )
            .await;
        }
        let lock = PUNCH_REQS.lock().await;
        assert_eq!(lock.len(), max);
        if max > 0 {
            // the oldest half is evicted and the newest kept
            assert_eq!(lock.front().unwrap().to_id, format!("peer{}", max % 31));
            assert_eq!(lock.back().unwrap().to_id, format!("peer{}", (max * 2 - 1) % 31));
        }
    }
}

#[cfg(test)]
mod key_exchange_tests {
    use super::*;
    use sodiumoxide::crypto::secretbox;

    /// Same construction as the client's `create_symmetric_key_msg` (rustdesk `src/common.rs`).
    fn client_seal(server_pk: [u8; 32]) -> ([u8; 32], Vec<u8>, secretbox::Key) {
        let their_pk_b = box_::PublicKey(server_pk);
        let (our_pk_b, our_sk_b) = box_::gen_keypair();
        let key = secretbox::gen_key();
        let nonce = box_::Nonce([0u8; box_::NONCEBYTES]);
        let sealed = box_::seal(&key.0, &nonce, &their_pk_b, &our_sk_b);
        (our_pk_b.0, sealed, key)
    }

    #[test]
    fn server_recovers_the_key_sealed_by_the_client() {
        let (server_pk, server_sk) = box_::gen_keypair();
        let (client_pk, sealed, key) = client_seal(server_pk.0);
        let opened = Encrypt::decode(&sealed, &client_pk, &server_sk).unwrap();
        assert_eq!(opened.0, key.0);
    }

    #[test]
    fn corrupted_box_is_rejected_without_panicking() {
        let (server_pk, server_sk) = box_::gen_keypair();
        let (client_pk, mut sealed, _) = client_seal(server_pk.0);
        sealed[0] ^= 0xff;
        assert!(Encrypt::decode(&sealed, &client_pk, &server_sk).is_err());
    }

    #[test]
    fn box_from_another_peer_key_is_rejected() {
        let (server_pk, server_sk) = box_::gen_keypair();
        let (_, sealed, _) = client_seal(server_pk.0);
        let (other_pk, _) = box_::gen_keypair();
        assert!(Encrypt::decode(&sealed, &other_pk.0, &server_sk).is_err());
    }

    #[test]
    fn phase1_message_is_signed_by_the_server_key() {
        let (server_sign_pk, server_sign_sk) = sign::gen_keypair();
        let (kx_pk, _) = box_::gen_keypair();
        let signed = sign::sign(&kx_pk.0, &server_sign_sk);
        // what the client does: verify with the server's public key, recover the X25519 key
        assert_eq!(
            sign::verify(&signed, &server_sign_pk).unwrap(),
            kx_pk.0.to_vec()
        );
        let (wrong_pk, _) = sign::gen_keypair();
        assert!(sign::verify(&signed, &wrong_pk).is_err());
    }

    #[test]
    fn generated_server_key_advertises_kx_v0() {
        // A genuine Curve25519 public key always has its top bit clear, so
        // v1-capable clients do not demand signed parameters from us.
        for _ in 0..32 {
            let (pk, _) = box_::gen_keypair();
            assert_eq!(pk.0[31] & 0x80, 0);
        }
    }

    #[test]
    fn version_0_streams_interoperate_between_client_and_server() {
        let (server_pk, server_sk) = box_::gen_keypair();
        let (client_pk, sealed, key) = client_seal(server_pk.0);
        let server_key = Encrypt::decode(&sealed, &client_pk, &server_sk).unwrap();
        assert_eq!(server_key.0, key.0);
        let mut client = Encrypt::new(key);
        let mut server = Encrypt::new(server_key);
        let mut up = BytesMut::from(&client.enc(b"hello server")[..]);
        server.dec(&mut up).unwrap();
        assert_eq!(&up[..], b"hello server");
        let mut down = BytesMut::from(&server.enc(b"hello client")[..]);
        client.dec(&mut down).unwrap();
        assert_eq!(&down[..], b"hello client");
        // a second message each way: the sequence counters advance together
        let mut up2 = BytesMut::from(&client.enc(b"second")[..]);
        server.dec(&mut up2).unwrap();
        assert_eq!(&up2[..], b"second");
    }
}
