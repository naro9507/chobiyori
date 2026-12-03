//! Explicit, short-lived LAN sessions. Network input never reaches the WebView directly.

mod tls;
mod wire;

use std::{
    collections::BTreeMap,
    fs::File,
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

use base64::{prelude::BASE64_URL_SAFE_NO_PAD, Engine};
use chobiyori_core::error::{AppError, AppResult, ErrorCode};
use chobiyori_storage::{backup, handoff as books, Database};
use if_addrs::{IfAddr, Ifv4Addr};
use mdns_sd::{IfKind, ServiceDaemon, ServiceEvent, ServiceInfo};
use rustls::{pki_types::CertificateDer, sign::CertifiedKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Manager};

use crate::{
    commands::security::BookFiles,
    receipt::secret::{KeyringItem, SecretStore},
};

use wire::Wire;

type Pin = [u8; 32];
const PEER: KeyringItem<'static> = KeyringItem("lan-handoff-peer-v1");
const PAIR: &str = "_chobiyori-pair._tcp.local.";
const SEND: &str = "_chobiyori-book._tcp.local.";
const WINDOW: Duration = Duration::from_secs(180);
const MAX_PEERS: usize = 16;

pub fn unavailable() -> AppError {
    AppError::new(ErrorCode::HandoffUnavailable)
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    Pair,
    Send,
    Receive,
}

impl Mode {
    fn alpn(self) -> &'static [u8] {
        match self {
            Self::Pair => b"chobiyori-pair/1",
            Self::Send | Self::Receive => b"chobiyori-handoff/1",
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(tag = "phase", rename_all = "camelCase")]
enum Phase {
    Waiting,
    Connecting,
    Compare { code: String },
    Confirmed,
    Paired,
    Sent,
    Imported,
    Current,
    Failed { error: ErrorCode },
}

impl Phase {
    fn active(&self) -> bool {
        matches!(
            self,
            Self::Waiting | Self::Connecting | Self::Compare { .. } | Self::Confirmed
        )
    }
}

#[derive(Serialize)]
pub struct Status {
    id: String,
    #[serde(flatten)]
    state: Phase,
    peers: Vec<String>,
}

#[derive(Default)]
pub struct HandoffState(Mutex<Option<Arc<Session>>>);

pub struct Session {
    id: String,
    mode: Mode,
    peer: Option<Pin>,
    key: Arc<CertifiedKey>,
    deadline: Instant,
    cancelled: AtomicBool,
    phase: Mutex<Phase>,
    peers: Mutex<BTreeMap<String, Vec<SocketAddr>>>,
}

fn guard<T>(value: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    value.lock().unwrap_or_else(|e| e.into_inner())
}

fn read_peer() -> AppResult<Option<Pin>> {
    PEER.get_bytes()?
        .map(|v| {
            v.try_into()
                .map_err(|_| AppError::new(ErrorCode::SecretStore))
        })
        .transpose()
}

impl HandoffState {
    pub fn has_peer(&self) -> AppResult<bool> {
        Ok(read_peer()?.is_some())
    }

    pub fn start(&self, app: AppHandle, mode: Mode) -> AppResult<String> {
        let mut slot = guard(&self.0);
        if let Some(previous) = slot.as_ref() {
            if guard(&previous.phase).active() && previous.check().is_ok() {
                return Err(unavailable());
            }
            previous.stop();
        }
        let peer = read_peer()?;
        if (mode == Mode::Pair) != peer.is_none() {
            return Err(unavailable());
        }
        let session = Arc::new(Session::new(mode, tls::identity()?, peer)?);
        let lan = local_interfaces()?;
        let discovery = Discovery::new(&session, &lan)?;
        let id = session.id.clone();
        let worker = session.clone();
        thread::Builder::new()
            .name("lan-handoff".into())
            .spawn(move || {
                discovery.run(&worker, &app);
            })
            .map_err(|_| unavailable())?;
        *slot = Some(session);
        Ok(id)
    }

    fn session(&self, id: &str) -> AppResult<Arc<Session>> {
        guard(&self.0)
            .as_ref()
            .filter(|s| s.id == id)
            .cloned()
            .ok_or_else(unavailable)
    }

    pub fn status(&self, id: &str) -> AppResult<Status> {
        let session = self.session(id)?;
        let mut phase = guard(&session.phase);
        if phase.active() {
            if let Err(error) = session.check() {
                *phase = Phase::Failed { error: error.code };
            }
        }
        let peers = if matches!(*phase, Phase::Waiting) {
            guard(&session.peers).keys().cloned().collect()
        } else {
            Vec::new()
        };
        Ok(Status {
            id: session.id.clone(),
            state: phase.clone(),
            peers,
        })
    }

    pub fn choose(&self, app: AppHandle, id: &str, peer: &str) -> AppResult<()> {
        let session = self.session(id)?;
        if session.mode == Mode::Send {
            return Err(unavailable());
        }
        let addresses = guard(&session.peers)
            .get(peer)
            .cloned()
            .ok_or_else(unavailable)?;
        session.begin()?;
        let worker = session.clone();
        let spawned = thread::Builder::new()
            .name("lan-handoff-connect".into())
            .spawn(move || {
                let result = (|| {
                    // Recheck against the current interface list, including after a Wi-Fi change.
                    let lan = local_interfaces()?;
                    let stream = addresses
                        .into_iter()
                        .filter(|addr| is_local(&lan, addr.ip()))
                        .find_map(|addr| {
                            worker.check().ok()?;
                            TcpStream::connect_timeout(&addr, Duration::from_secs(1)).ok()
                        })
                        .ok_or_else(unavailable)?;
                    let mut wire = Wire::connect(stream, worker.clone())?;
                    match worker.mode {
                        Mode::Pair => worker.persist(wire.pair(&worker, true)?),
                        Mode::Receive => worker.receive(&app, &mut wire),
                        Mode::Send => Err(unavailable()),
                    }
                })();
                worker.finish(result);
            });
        if spawned.is_err() {
            session.finish(Err(unavailable()));
            return Err(unavailable());
        }
        Ok(())
    }

    pub fn confirm(&self, id: &str) -> AppResult<()> {
        let session = self.session(id)?;
        let mut phase = guard(&session.phase);
        session.check()?;
        if !matches!(*phase, Phase::Compare { .. }) {
            return Err(unavailable());
        }
        *phase = Phase::Confirmed;
        Ok(())
    }

    pub fn stop(&self, id: &str) {
        if let Ok(session) = self.session(id) {
            session.stop();
        }
    }

    pub fn stop_all(&self) {
        if let Some(session) = guard(&self.0).as_ref() {
            session.stop();
        }
    }

    pub fn forget(&self) -> AppResult<()> {
        let slot = guard(&self.0);
        if let Some(session) = slot.as_ref() {
            session.stop();
        }
        PEER.delete()
    }
}

impl Session {
    fn new(mode: Mode, key: Arc<CertifiedKey>, peer: Option<Pin>) -> AppResult<Self> {
        Ok(Self {
            id: wire::random::<6>()?
                .into_iter()
                .map(|b| format!("{b:02x}"))
                .collect(),
            mode,
            peer,
            key,
            deadline: Instant::now() + WINDOW,
            cancelled: AtomicBool::new(false),
            phase: Mutex::new(Phase::Waiting),
            peers: Mutex::new(BTreeMap::new()),
        })
    }

    fn check(&self) -> AppResult<()> {
        if self.cancelled.load(Ordering::Acquire) || Instant::now() >= self.deadline {
            return Err(AppError::new(ErrorCode::HandoffExpired));
        }
        Ok(())
    }

    fn check_peer(
        &self,
        alpn: Option<&[u8]>,
        keys: Option<&[CertificateDer<'_>]>,
    ) -> AppResult<Pin> {
        if alpn != Some(self.mode.alpn()) {
            return Err(unavailable());
        }
        let Some([key]) = keys else {
            return Err(unavailable());
        };
        let pin = tls::pin(key.as_ref());
        if pin == self.own_pin()
            || self.peer.is_some_and(|expected| expected != pin)
            || (self.peer.is_none() && self.mode != Mode::Pair)
        {
            return Err(unavailable());
        }
        Ok(pin)
    }

    fn own_pin(&self) -> Pin {
        tls::pin(self.key.cert[0].as_ref())
    }

    fn begin(&self) -> AppResult<()> {
        let mut phase = guard(&self.phase);
        self.check()?;
        if !matches!(*phase, Phase::Waiting) {
            return Err(unavailable());
        }
        *phase = Phase::Connecting;
        Ok(())
    }

    fn ask_confirmation(&self, code: &str) -> AppResult<()> {
        let mut phase = guard(&self.phase);
        self.check()?;
        *phase = Phase::Compare {
            code: code.to_owned(),
        };
        Ok(())
    }

    fn confirmed(&self) -> AppResult<bool> {
        self.check()?;
        Ok(matches!(*guard(&self.phase), Phase::Confirmed))
    }

    fn stop(&self) {
        // Serialize cancellation with the final local application or key-store change.
        let _phase = guard(&self.phase);
        self.cancelled.store(true, Ordering::Release);
    }

    fn persist(&self, peer: Pin) -> AppResult<Phase> {
        let mut phase = guard(&self.phase);
        self.check()?;
        if !matches!(*phase, Phase::Confirmed) {
            return Err(unavailable());
        }
        PEER.set_bytes(&peer)?;
        *phase = Phase::Paired;
        Ok(Phase::Paired)
    }

    fn finish(&self, result: AppResult<Phase>) {
        *guard(&self.phase) = result.unwrap_or_else(|error| Phase::Failed {
            error: self.check().err().unwrap_or(error).code,
        });
    }

    fn accept(self: &Arc<Self>, app: &AppHandle, stream: TcpStream) {
        let result = (|| {
            let mut wire = Wire::accept(stream, self.clone())?;
            match self.mode {
                Mode::Pair => self.persist(wire.pair(self, false)?),
                Mode::Send => self.send(app, &mut wire),
                Mode::Receive => Err(unavailable()),
            }
        })();
        self.finish(result);
    }

    fn send(&self, app: &AppHandle, wire: &mut Wire) -> AppResult<Phase> {
        let db = app.state::<Database>();
        let staging = tempfile::tempdir().map_err(|_| unavailable())?;
        let path = staging.path().join("book.db");
        self.check()?;
        {
            let files = app.state::<BookFiles>();
            let _access = guard(&files.access);
            self.check()?;
            books::snapshot(&db, &path, &wire.transfer_key())?;
        }
        self.check()?;
        wire.send_file(File::open(path).map_err(|_| unavailable())?)?;
        Ok(Phase::Sent)
    }

    fn receive(&self, app: &AppHandle, wire: &mut Wire) -> AppResult<Phase> {
        let db = app.state::<Database>();
        let expected = books::revision(&db)?;
        let files = app.state::<BookFiles>();
        let staging = tempfile::tempdir().map_err(|_| unavailable())?;
        let path = staging.path().join("book.db");
        wire.receive_file(File::create_new(&path).map_err(|_| unavailable())?)?;
        let _access = guard(&files.access);
        let mut phase = guard(&self.phase);
        self.check()?;
        let dir = backup::dir(&db.conn(), &files.default_backup_dir)?;
        let changed = books::receive(&db, &path, &wire.transfer_key(), expected, &dir)?;
        let done = if changed {
            Phase::Imported
        } else {
            Phase::Current
        };
        *phase = done.clone();
        drop(phase);
        drop(_access);
        wire.acknowledge();
        Ok(done)
    }
}

// The public-key fingerprint stays local. Rotate the discovery hint with the
// random service instance ID; the hint is only a filter, never authentication.
fn discovery_hint(id: &str, pin: Pin) -> String {
    BASE64_URL_SAFE_NO_PAD.encode(
        Sha256::new()
            .chain_update(b"chobiyori/lan-handoff/discovery/v1")
            .chain_update(id.as_bytes())
            .chain_update(pin)
            .finalize(),
    )
}

fn local_interfaces() -> AppResult<Vec<Ifv4Addr>> {
    let addresses: Vec<_> = if_addrs::get_if_addrs()
        .map_err(|_| unavailable())?
        .into_iter()
        .filter_map(|iface| match iface.addr {
            IfAddr::V4(address)
                if address.ip.is_private()
                    && !iface.is_p2p
                    && iface.oper_status == if_addrs::IfOperStatus::Up
                    && address.prefixlen > 0
                    && address.prefixlen < 32 =>
            {
                Some(address)
            }
            _ => None,
        })
        .collect();
    if addresses.is_empty() {
        return Err(unavailable());
    }
    Ok(addresses)
}

fn is_local(lan: &[Ifv4Addr], target: IpAddr) -> bool {
    let IpAddr::V4(target) = target else {
        return false;
    };
    target.is_private()
        && !lan.iter().any(|local| target == local.ip)
        && lan.iter().any(|local| {
            let mask = u32::from(local.netmask);
            let network = u32::from(local.ip) & mask;
            let address = u32::from(target);
            address & mask == network && address != network && local.broadcast != Some(target)
        })
}

// The listening socket and mDNS announcement exist only for this operation.
struct Discovery {
    daemon: ServiceDaemon,
    listener: Option<TcpListener>,
    fullname: Option<String>,
}

impl Discovery {
    fn new(session: &Session, lan: &[Ifv4Addr]) -> AppResult<Self> {
        let mut this = Self {
            daemon: ServiceDaemon::new().map_err(|_| unavailable())?,
            listener: None,
            fullname: None,
        };
        this.daemon
            .disable_interface(IfKind::All)
            .map_err(|_| unavailable())?;
        let addresses: Vec<_> = lan.iter().map(|a| IpAddr::V4(a.ip)).collect();
        let interfaces: Vec<_> = addresses.iter().copied().map(IfKind::Addr).collect();
        this.daemon
            .enable_interface(interfaces.clone())
            .map_err(|_| unavailable())?;
        if session.mode != Mode::Receive {
            let service = if session.mode == Mode::Pair {
                PAIR
            } else {
                SEND
            };
            let listener =
                TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).map_err(|_| unavailable())?;
            listener.set_nonblocking(true).map_err(|_| unavailable())?;
            let port = listener.local_addr().map_err(|_| unavailable())?.port();
            let hostname = format!("chobiyori-{}.local.", session.id);
            let fingerprint = discovery_hint(&session.id, session.own_pin());
            let properties = if session.mode == Mode::Send {
                vec![("key", fingerprint.as_str())]
            } else {
                Vec::new()
            };
            let mut info = ServiceInfo::new(
                service,
                &session.id,
                &hostname,
                addresses.as_slice(),
                port,
                properties.as_slice(),
            )
            .map_err(|_| unavailable())?;
            info.set_interfaces(interfaces);
            this.fullname = Some(info.get_fullname().to_owned());
            this.daemon.register(info).map_err(|_| unavailable())?;
            this.listener = Some(listener);
        }
        Ok(this)
    }

    fn run(&self, session: &Arc<Session>, app: &AppHandle) {
        let service = if session.mode == Mode::Pair {
            PAIR
        } else {
            SEND
        };
        let browser = if session.mode == Mode::Send {
            None
        } else {
            match self.daemon.browse(service) {
                Ok(receiver) => Some(receiver),
                Err(_) => {
                    session.finish(Err(unavailable()));
                    return;
                }
            }
        };
        while session.check().is_ok() && matches!(*guard(&session.phase), Phase::Waiting) {
            if let Some(browser) = &browser {
                let events = browser.try_iter().take(16);
                for event in events {
                    session.discover(event);
                }
            }
            if let Some(listener) = &self.listener {
                if let Ok((stream, from)) = listener.accept() {
                    if local_interfaces().is_ok_and(|lan| is_local(&lan, from.ip()))
                        && session.begin().is_ok()
                    {
                        session.accept(app, stream);
                        break;
                    }
                }
            }
            thread::sleep(Duration::from_millis(80));
        }
        if browser.is_some() {
            let _ = self.daemon.stop_browse(service);
        }
    }
}

impl Drop for Discovery {
    fn drop(&mut self) {
        if let Some(fullname) = &self.fullname {
            let _ = self.daemon.unregister(fullname);
        }
        let _ = self.daemon.shutdown();
    }
}

impl Session {
    fn discover(&self, event: ServiceEvent) {
        match event {
            ServiceEvent::ServiceResolved(info) => {
                let name = mdns_sd::instance_name_unescaped(info.get_fullname());
                if name == self.id
                    || name.len() != 12
                    || !name.bytes().all(|c| c.is_ascii_hexdigit())
                    || info.get_port() == 0
                {
                    return;
                }
                if let Some(pin) = self.peer {
                    if info.get_property_val_str("key") != Some(discovery_hint(&name, pin).as_str())
                    {
                        return;
                    }
                }
                let Ok(lan) = local_interfaces() else {
                    return;
                };
                let sockets: Vec<_> = info
                    .get_addresses_v4()
                    .into_iter()
                    .filter(|ip| is_local(&lan, IpAddr::V4(*ip)))
                    .take(4)
                    .map(|ip| SocketAddr::from((ip, info.get_port())))
                    .collect();
                let mut peers = guard(&self.peers);
                if !sockets.is_empty() && (peers.len() < MAX_PEERS || peers.contains_key(&name)) {
                    peers.insert(name, sockets);
                }
            }
            ServiceEvent::ServiceRemoved(_, full) => {
                guard(&self.peers).remove(&mdns_sd::instance_name_unescaped(&full));
            }
            _ => {}
        }
    }
}
