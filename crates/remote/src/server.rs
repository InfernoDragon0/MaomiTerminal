//! The server thread: listeners, the request checks and the HTTP routes.

use std::collections::HashMap;
use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr, SocketAddrV4};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Body as _, Bytes, Incoming};
use hyper::header::{self, HeaderMap, HeaderValue};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinHandle;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};

use crate::devices::{DeviceStore, decode_token, encode_token, unix_now};
use crate::hub::{CLOSE_GOING_AWAY, CLOSE_LOCKED, CLOSE_REPLACED, CLOSE_REVOKED, Hub};
use crate::lock::{Locks, Purpose};
use crate::net::{AddressKind, peer_allowed, wanted_addresses};
use crate::pairing::{PairState, Pairing, PostOutcome, clean_name, is_pair_id, match_word};
use crate::tailscale::{Identity, Peer, Refusal, fetch_cert};
use crate::tls::{TlsCert, TlsSource, server_config};
use crate::traffic::Traffic;
use crate::webauthn::{Expected, verify_assertion, verify_registration};
use crate::{RemoteConfig, Request, ServedAddress, assets, socket};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

pub const BODY_MAX: usize = 64 * 1024;
pub const FRAME_MAX: usize = 16 * 1024 * 1024;
pub const SOCKETS_PER_DEVICE: usize = 4;
const COOKIE_NAME: &str = "maomi_remote";
const COOKIE_MAX_AGE: u64 = 5_184_000;
/// Open HTTP connections over all listeners; more are closed at once.
const MAX_CONNECTIONS: usize = 128;
/// Open HTTP connections from one IP address, so one peer cannot take every slot.
const MAX_PER_ADDRESS: usize = 16;
const HEADER_TIMEOUT: Duration = Duration::from_secs(10);
const BODY_TIMEOUT: Duration = Duration::from_secs(10);
/// A refused POST body is read and dropped up to this size and time before the connection closes.
const DRAIN_MAX: usize = 256 * 1024;
const DRAIN_TIMEOUT: Duration = Duration::from_secs(2);
/// A plain HTTP (keep-alive) connection lives at most this long; WebSockets leave it when they upgrade.
const CONNECTION_LIFETIME: Duration = Duration::from_secs(120);
const RESCAN_EVERY: u32 = 10;
const PRUNE_EVERY: u32 = 3600;
/// A TLS handshake must finish in this time.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// The cert is asked for again this often (tailscaled renews it well before it expires) ...
const CERT_REFRESH: Duration = Duration::from_secs(6 * 60 * 60);
/// ... and this soon after a failure.
const CERT_RETRY: Duration = Duration::from_secs(5 * 60);
/// How long the server waits for the first cert before binding (Tailscale is served over HTTP until it comes).
const CERT_FIRST_WAIT: Duration = Duration::from_secs(4);

pub struct Shared {
    pub config: RemoteConfig,
    state: Mutex<State>,
    requests: async_channel::Sender<Request>,
    pub shutdown: watch::Sender<bool>,
    connections: Arc<Semaphore>,
    per_address: Mutex<HashMap<IpAddr, usize>>,
    /// Who Tailscale peers are; only this PC's own account gets past a Tailscale listener.
    pub identity: Identity,
    /// The same counter as `State::hub.traffic`, readable without the state lock.
    pub traffic: Arc<Traffic>,
}

pub struct State {
    pub addresses: Vec<ServedAddress>,
    pub pairing: Pairing,
    pub devices: DeviceStore,
    pub hub: Hub,
    pub locks: Locks,
    /// The HTTPS cert of Tailscale listeners, while there is one.
    pub tls: Option<Arc<TlsCert>>,
    /// Why Tailscale is plain HTTP (the cert could not be had); None when HTTPS is served or turned off.
    pub tls_problem: Option<String>,
}

impl Shared {
    pub fn new(config: RemoteConfig, requests: async_channel::Sender<Request>) -> Self {
        let devices = DeviceStore::load(config.devices_file.clone(), unix_now());
        let traffic = Arc::new(Traffic::default());
        Self {
            traffic: traffic.clone(),
            identity: Identity::new(config.whois.clone()),
            config,
            state: Mutex::new(State {
                addresses: Vec::new(),
                pairing: Pairing::default(),
                devices,
                hub: Hub::new(traffic),
                locks: Locks::default(),
                tls: None,
                tls_problem: None,
            }),
            requests,
            shutdown: watch::Sender::new(false),
            connections: Arc::new(Semaphore::new(MAX_CONNECTIONS)),
            per_address: Mutex::new(HashMap::new()),
        }
    }

    /// Counts one more connection from `ip`; None when it already has [`MAX_PER_ADDRESS`].
    fn address_slot(self: &Arc<Self>, ip: IpAddr) -> Option<AddressSlot> {
        let mut map = self
            .per_address
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let n = map.entry(ip).or_insert(0);
        if *n >= MAX_PER_ADDRESS {
            return None;
        }
        *n += 1;
        Some(AddressSlot {
            shared: self.clone(),
            ip,
        })
    }

    pub fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sends a request to the glue without waiting. A full queue means the glue is stuck; the request is
    /// dropped (an `Action` is answered `failed` by the caller).
    pub fn notify(&self, request: Request) -> Result<(), Request> {
        self.requests.try_send(request).map_err(|err| {
            tracing::warn!("remote: request queue to the app is full");
            err.into_inner()
        })
    }

    pub fn changed(&self) {
        _ = self.notify(Request::Changed);
    }

    /// True when the device must unlock before its sockets work.
    pub fn is_locked(&self, device_id: &str) -> bool {
        let state = self.lock();
        state
            .locks
            .is_locked(device_id, state.devices.pin().is_some(), Instant::now())
    }

    /// True when `kind` listeners check peers with Tailscale and serve HTTPS when there is a cert.
    pub fn tailscale_like(&self, kind: AddressKind) -> bool {
        kind == AddressKind::Tailscale
            || (kind == AddressKind::Loopback && self.config.loopback_as_tailscale)
    }
}

/// One connection counted against its address; dropping it gives the slot back.
struct AddressSlot {
    shared: Arc<Shared>,
    ip: IpAddr,
}

impl Drop for AddressSlot {
    fn drop(&mut self) {
        let mut map = self
            .shared
            .per_address
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(n) = map.get_mut(&self.ip) {
            *n -= 1;
            if *n == 0 {
                map.remove(&self.ip);
            }
        }
    }
}

/// Fetches (or loads) the HTTPS cert and stores it. True when there is one afterwards.
async fn refresh_cert(shared: &Shared) -> bool {
    let fetched = match &shared.config.tls {
        TlsSource::Off => return false,
        TlsSource::Fixed { domain, pem } => Ok((domain.clone(), pem.clone())),
        TlsSource::Tailscale => fetch_cert().await,
    };
    let result = fetched
        .and_then(|(domain, pem)| server_config(&pem).map(|config| TlsCert { domain, config }));
    let mut state = shared.lock();
    let before = (
        state.tls.as_ref().map(|t| t.domain.clone()),
        state.tls_problem.clone(),
    );
    match result {
        Ok(cert) => {
            state.tls = Some(Arc::new(cert));
            state.tls_problem = None;
        }
        Err(why) => {
            // A cert that was served keeps being served until it can be replaced.
            tracing::info!("remote: no HTTPS cert: {why}");
            state.tls_problem = state.tls.is_none().then_some(why);
        }
    }
    let ok = state.tls.is_some();
    let after = (
        state.tls.as_ref().map(|t| t.domain.clone()),
        state.tls_problem.clone(),
    );
    drop(state);
    if before != after {
        shared.changed();
    }
    ok
}

/// Keeps the cert fresh: tailscaled renews it, the server picks the new one up.
async fn cert_loop(shared: Arc<Shared>, had_cert: bool) {
    let mut ok = had_cert;
    loop {
        tokio::time::sleep(if ok { CERT_REFRESH } else { CERT_RETRY }).await;
        ok = refresh_cert(&shared).await;
    }
}

type Listeners = HashMap<SocketAddrV4, (AddressKind, Option<String>, JoinHandle<()>)>;

/// Runs the server until shutdown. `started` gets a message once the first listeners are bound.
pub fn run(shared: Arc<Shared>, started: std::sync::mpsc::Sender<std::io::Result<()>>) {
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            _ = started.send(Err(err));
            return;
        }
    };
    rt.block_on(async move {
        // A cached cert comes back at once; a first one may take longer and arrives through `cert_loop`.
        let first = tokio::time::timeout(CERT_FIRST_WAIT, refresh_cert(&shared)).await;
        let had_cert = matches!(first, Ok(true));
        let certs = tokio::spawn(cert_loop(shared.clone(), had_cert));
        let mut listeners: Listeners = HashMap::new();
        sync_listeners(&shared, &mut listeners).await;
        _ = started.send(Ok(()));
        let mut shutdown = shared.shutdown.subscribe();
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        let mut n: u32 = 0;
        loop {
            tokio::select! {
                _ = shutdown.wait_for(|stop| *stop) => break,
                _ = tick.tick() => {
                    n = n.wrapping_add(1);
                    sweep(&shared);
                    if n.is_multiple_of(RESCAN_EVERY) {
                        sync_listeners(&shared, &mut listeners).await;
                    }
                    if n.is_multiple_of(PRUNE_EVERY) {
                        prune_devices(&shared);
                    }
                }
            }
        }
        certs.abort();
        for (_, (_, _, task)) in listeners.drain() {
            task.abort();
        }
        {
            let mut state = shared.lock();
            state.addresses.clear();
            state.hub.close_all(CLOSE_GOING_AWAY, "server stopped");
            state.devices.save();
        }
        // Let the socket tasks send their close frames.
        tokio::time::sleep(Duration::from_millis(200)).await;
    });
    rt.shutdown_timeout(Duration::from_secs(1));
}

fn sweep(shared: &Shared) {
    let now = Instant::now();
    let (timed_out, code_died) = {
        let mut state = shared.lock();
        // Every tick, not only when a device goes idle: a PIN set later locks devices that were idle already.
        state.locks.expire(now);
        if state.devices.pin().is_some() {
            let locked: Vec<String> = state
                .devices
                .list()
                .iter()
                .filter(|d| {
                    state.hub.device_sockets(&d.id) > 0 && state.locks.is_locked(&d.id, true, now)
                })
                .map(|d| d.id.clone())
                .collect();
            for id in &locked {
                state.hub.close_device(id, CLOSE_LOCKED, "locked");
            }
        }
        let had = state.pairing.has_code();
        let timed_out = state.pairing.sweep(now);
        (timed_out, had && !state.pairing.has_code())
    };
    for pair_id in timed_out {
        _ = shared.notify(Request::PairingClosed { pair_id });
    }
    if code_died {
        shared.changed();
    }
}

fn prune_devices(shared: &Shared) {
    let mut state = shared.lock();
    let removed = state.devices.prune(unix_now());
    if removed.is_empty() {
        return;
    }
    for id in &removed {
        state.hub.close_device(id, CLOSE_REVOKED, "revoked");
    }
    state.devices.save();
    drop(state);
    shared.changed();
}

/// Binds addresses that appeared and closes listeners of addresses that went away. A Tailscale listener whose
/// HTTPS name changed (a cert arrived or went away) is bound again.
async fn sync_listeners(shared: &Arc<Shared>, listeners: &mut Listeners) {
    let c = &shared.config;
    let wanted = wanted_addresses(c.interfaces, c.lan, c.loopback);
    // A new Tailscale address means another tailnet or account (`tailscale switch`): the kept identities and the
    // cert's name belong to the old one.
    let tailscale_ips = |it: &mut dyn Iterator<Item = (std::net::Ipv4Addr, AddressKind)>| {
        it.filter(|(_, k)| *k == AddressKind::Tailscale)
            .map(|(ip, _)| ip)
            .collect::<std::collections::BTreeSet<_>>()
    };
    let before = tailscale_ips(&mut listeners.iter().map(|(a, (k, _, _))| (*a.ip(), *k)));
    let after = tailscale_ips(&mut wanted.iter().copied());
    if !before.is_empty() && before != after {
        tracing::info!("remote: the Tailscale address changed; asking Tailscale again");
        shared.identity.forget();
        if !matches!(shared.config.tls, TlsSource::Off) {
            shared.lock().tls = None;
            let shared = shared.clone();
            tokio::spawn(async move {
                refresh_cert(&shared).await;
            });
        }
    }
    let domain = shared.lock().tls.as_ref().map(|t| t.domain.clone());
    let tls_for = |kind: AddressKind| domain.clone().filter(|_| shared.tailscale_like(kind));
    let mut changed = false;
    listeners.retain(|addr, (kind, tls, task)| {
        let keep =
            wanted.contains(&(*addr.ip(), *kind)) && *tls == tls_for(*kind) && !task.is_finished();
        if !keep {
            task.abort();
            changed = true;
        }
        keep
    });
    for (ip, kind) in wanted {
        if listeners.keys().any(|a| *a.ip() == ip) {
            continue;
        }
        // One socket per address; never the unspecified address.
        match TcpListener::bind(SocketAddrV4::new(ip, c.port)).await {
            Ok(listener) => {
                let Ok(SocketAddr::V4(local)) = listener.local_addr() else {
                    continue;
                };
                let tls = tls_for(kind);
                let host = match &tls {
                    Some(domain) => format!("{domain}:{}", local.port()),
                    None => local.to_string(),
                };
                let scheme = if tls.is_some() { "https" } else { "http" };
                tracing::info!("remote: serving {scheme}://{host} ({})", kind.as_str());
                let ctx = Arc::new(Listener {
                    shared: shared.clone(),
                    kind,
                    tls: tls.is_some(),
                    host,
                });
                let task = tokio::spawn(accept_loop(listener, ctx));
                listeners.insert(local, (kind, tls, task));
                changed = true;
            }
            Err(err) => tracing::warn!("remote: cannot bind {ip}:{}: {err}", c.port),
        }
    }
    if changed {
        let mut list: Vec<ServedAddress> = listeners
            .iter()
            .map(|(addr, (kind, tls, _))| ServedAddress {
                addr: SocketAddr::V4(*addr),
                kind: *kind,
                url: match tls {
                    Some(domain) => format!("https://{domain}:{}", addr.port()),
                    None => format!("http://{addr}"),
                },
            })
            .collect();
        list.sort_by_key(|a| (a.kind, a.addr));
        shared.lock().addresses = list;
        shared.changed();
    }
}

pub struct Listener {
    pub shared: Arc<Shared>,
    pub kind: AddressKind,
    /// Serves HTTPS with the shared cert (which may be renewed while the listener runs).
    pub tls: bool,
    /// The only `Host` this listener answers: `<name>.ts.net:<port>` over HTTPS, else `<ip>:<port>`.
    pub host: String,
}

impl Listener {
    fn scheme(&self) -> &'static str {
        if self.tls { "https" } else { "http" }
    }
}

/// Serves HTTP/1.1 (with upgrades) on one connection, plain or inside TLS.
async fn serve<I>(io: I, ctx: Arc<Listener>, peer: SocketAddr)
where
    I: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let service = service_fn(move |req| handle(ctx.clone(), peer, req));
    let conn = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(HEADER_TIMEOUT)
        .max_buf_size(32 * 1024)
        .serve_connection(TokioIo::new(io), service)
        .with_upgrades();
    _ = tokio::time::timeout(CONNECTION_LIFETIME, conn).await;
}

async fn accept_loop(listener: TcpListener, ctx: Arc<Listener>) {
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(x) => x,
            Err(err) => {
                tracing::debug!("remote: accept failed: {err}");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        // Peers of another class are refused in `handle` too; dropping them here spares a TLS handshake.
        if !peer_allowed(ctx.kind, peer.ip().to_canonical()) {
            continue;
        }
        let Some(slot) = ctx.shared.address_slot(peer.ip().to_canonical()) else {
            continue;
        };
        let Ok(permit) = ctx.shared.connections.clone().try_acquire_owned() else {
            continue;
        };
        _ = stream.set_nodelay(true);
        let ctx = ctx.clone();
        tokio::spawn(async move {
            if ctx.tls {
                // The current cert: a renewed one is used from the next connection on.
                let config = ctx.shared.lock().tls.as_ref().map(|t| t.config.clone());
                if let Some(config) = config {
                    let accept = tokio_rustls::TlsAcceptor::from(config).accept(stream);
                    if let Ok(Ok(tls)) = tokio::time::timeout(HANDSHAKE_TIMEOUT, accept).await {
                        serve(tls, ctx, peer).await;
                    }
                }
            } else {
                serve(stream, ctx, peer).await;
            }
            drop(permit);
            drop(slot);
        });
    }
}

type Resp = hyper::Response<Full<Bytes>>;

/// A response with the headers every answer carries.
fn respond(
    ctx: &Listener,
    status: StatusCode,
    api: bool,
    body: Bytes,
    content_type: Option<&str>,
) -> Resp {
    let mut res = hyper::Response::new(Full::new(body));
    *res.status_mut() = status;
    let h = res.headers_mut();
    security_headers(h, &ctx.host, ctx.tls);
    if api {
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    if let Some(ct) = content_type.and_then(|ct| HeaderValue::from_str(ct).ok()) {
        h.insert(header::CONTENT_TYPE, ct);
    }
    res
}

fn security_headers(h: &mut HeaderMap, host: &str, tls: bool) {
    h.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    h.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    h.insert("x-frame-options", HeaderValue::from_static("DENY"));
    let ws = if tls { "wss" } else { "ws" };
    let csp = format!(
        "default-src 'self'; connect-src 'self' {ws}://{host}; img-src 'self' data: blob:; \
         style-src 'self' 'unsafe-inline'; frame-ancestors 'none'"
    );
    if let Ok(v) = HeaderValue::from_str(&csp) {
        h.insert(header::CONTENT_SECURITY_POLICY, v);
    }
}

fn empty(ctx: &Listener, status: StatusCode, api: bool) -> Resp {
    respond(ctx, status, api, Bytes::new(), None)
}

fn json_resp(ctx: &Listener, status: StatusCode, v: &Value) -> Resp {
    respond(
        ctx,
        status,
        true,
        Bytes::from(v.to_string()),
        Some("application/json"),
    )
}

/// The value of the only header `name`, or None when it is missing, repeated or not text.
fn single_header(h: &HeaderMap, name: header::HeaderName) -> Option<&str> {
    let mut all = h.get_all(name).iter();
    let first = all.next()?;
    if all.next().is_some() {
        return None;
    }
    first.to_str().ok()
}

fn is_json_type(h: &HeaderMap) -> bool {
    single_header(h, header::CONTENT_TYPE).is_some_and(|ct| {
        let media = ct.split(';').next().unwrap_or("").trim();
        media.eq_ignore_ascii_case("application/json")
    })
}

fn is_upgrade(h: &HeaderMap) -> bool {
    h.get(header::UPGRADE).is_some()
}

/// The token in the `maomi_remote` cookie, if it is well formed.
fn cookie_token(h: &HeaderMap) -> Option<[u8; 32]> {
    h.get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|pair| pair.trim().strip_prefix(COOKIE_NAME)?.strip_prefix('='))
        .and_then(decode_token)
}

/// The device of the request's cookie: (id, name). `node` is the caller's Tailscale node (None off Tailscale);
/// a cookie used from any other node than the one it paired from finds nothing. Records the use.
fn device_of(shared: &Shared, h: &HeaderMap, node: Option<&str>) -> Option<(String, String)> {
    let token = cookie_token(h)?;
    let mut state = shared.lock();
    let (id, name) = state
        .devices
        .find_from(&token, node)
        .map(|d| (d.id.clone(), d.name.clone()))?;
    state.devices.touch(&id, unix_now());
    Some((id, name))
}

fn needs_device(path: &str) -> bool {
    path == "/ws"
        || (path.starts_with("/api/")
            && path != "/api/session"
            && path != "/api/pair"
            && !path.starts_with("/api/pair/"))
}

async fn handle(
    ctx: Arc<Listener>,
    peer: SocketAddr,
    mut req: hyper::Request<Incoming>,
) -> Result<Resp, Infallible> {
    let peer_ip = peer.ip().to_canonical();
    let host = ctx.host.clone();
    let forbidden = || empty(&ctx, StatusCode::FORBIDDEN, false);

    // 1. Peer class matches the listener.
    if !peer_allowed(ctx.kind, peer_ip) {
        return Ok(forbidden());
    }
    // 2. Host is exactly this listener (stops DNS rebinding). Absolute-form targets are refused too.
    if single_header(req.headers(), header::HOST) != Some(host.as_str())
        || req.uri().authority().is_some()
    {
        return Ok(forbidden());
    }
    // 3. Origin on POST and upgrade; JSON body of at most 64 KiB on POST.
    let origin = format!("{}://{host}", ctx.scheme());
    let origin_ok = single_header(req.headers(), header::ORIGIN) == Some(origin.as_str());
    let method = req.method().clone();
    let mut body = Bytes::new();
    if method == Method::POST {
        let declared = single_header(req.headers(), header::CONTENT_LENGTH)
            .and_then(|v| v.parse::<u64>().ok());
        if !origin_ok
            || !is_json_type(req.headers())
            || declared.is_some_and(|n| n > BODY_MAX as u64)
        {
            if declared.is_none_or(|n| n <= DRAIN_MAX as u64) {
                drain(req.body_mut()).await;
            }
            return Ok(closing(forbidden()));
        }
        let read = Limited::new(req.body_mut(), BODY_MAX).collect();
        match tokio::time::timeout(BODY_TIMEOUT, read).await {
            Ok(Ok(collected)) => body = collected.to_bytes(),
            // Over the limit without a declared length: drop the rest so the client reads the answer.
            Ok(Err(_)) => {
                drain(req.body_mut()).await;
                return Ok(closing(forbidden()));
            }
            Err(_) => return Ok(closing(forbidden())),
        }
    } else if method == Method::GET {
        if is_upgrade(req.headers()) && !origin_ok {
            return Ok(forbidden());
        }
    } else {
        return Ok(empty(&ctx, StatusCode::METHOD_NOT_ALLOWED, false));
    }
    // 4. Over Tailscale, the peer is a node of this PC's own account.
    let peer = if ctx.shared.tailscale_like(ctx.kind) {
        let (checked, problem_changed) = ctx.shared.identity.check(peer_ip).await;
        if problem_changed {
            ctx.shared.changed();
        }
        match checked {
            Ok(peer) => Some(peer),
            Err(refusal) => {
                tracing::info!("remote: refused Tailscale peer {peer_ip}: {refusal:?}");
                return Ok(not_owner(&ctx, &refusal));
            }
        }
    } else {
        None
    };
    let node = peer.as_ref().map(|p| p.node.as_str());
    // 5. The device cookie where needed.
    let path = req.uri().path().to_owned();
    let device = if needs_device(&path) {
        match device_of(&ctx.shared, req.headers(), node) {
            Some(d) => Some(d),
            None => {
                return Ok(empty(
                    &ctx,
                    StatusCode::UNAUTHORIZED,
                    path.starts_with("/api/"),
                ));
            }
        }
    } else {
        None
    };

    let res = match (method.as_str(), path.as_str()) {
        ("GET", "/") => asset(&ctx, "index.html"),
        // At the root so its scope covers the whole page.
        ("GET", "/sw.js") if ctx.tls => asset(&ctx, "sw.js"),
        ("GET", p) if p.starts_with("/assets/") => asset(&ctx, &p[1..]),
        ("GET", "/api/session") => session(&ctx, req.headers(), node),
        ("POST", "/api/pair") => pair_post(&ctx, peer_ip, peer.as_ref(), &body),
        ("GET", p) if p.starts_with("/api/pair/") => {
            pair_poll(&ctx, peer_ip, node, &p["/api/pair/".len()..])
        }
        ("POST", "/api/unpair") => unpair(&ctx, device.as_ref()),
        ("POST", "/api/unlock") => unlock(&ctx, device.as_ref(), &body).await,
        ("POST", "/api/passkey/options") => passkey_options(&ctx, device.as_ref(), &body),
        ("POST", "/api/passkey/register") => passkey_register(&ctx, device.as_ref(), &body),
        ("GET", "/ws") => match device {
            Some((id, name)) => upgrade(&ctx, &mut req, id, name),
            None => empty(&ctx, StatusCode::UNAUTHORIZED, false),
        },
        (_, p) if p.starts_with("/api/") => empty(&ctx, StatusCode::NOT_FOUND, true),
        _ => empty(&ctx, StatusCode::NOT_FOUND, false),
    };
    if let Some(n) = res.body().size_hint().exact().filter(|n| *n > 0) {
        let label = if path.starts_with("/api/") {
            "http: api"
        } else {
            "http: page files"
        };
        ctx.shared.traffic.sent(label, n as usize);
    }
    Ok(res)
}

/// Reads and drops up to [`DRAIN_MAX`] bytes of a refused body for at most [`DRAIN_TIMEOUT`]. Closing a socket
/// with unread data makes the OS send a reset, which can destroy the answer before the client reads it.
async fn drain(body: &mut Incoming) {
    let read = async {
        let mut left = DRAIN_MAX;
        while let Some(Ok(frame)) = body.frame().await {
            let n = frame.data_ref().map_or(0, Bytes::len);
            if n >= left {
                break;
            }
            left -= n;
        }
    };
    _ = tokio::time::timeout(DRAIN_TIMEOUT, read).await;
}

/// The answer closes the connection once sent.
fn closing(mut res: Resp) -> Resp {
    res.headers_mut()
        .insert(header::CONNECTION, HeaderValue::from_static("close"));
    res
}

/// A file of the embedded bundle, by exact path only.
fn asset(ctx: &Listener, path: &str) -> Resp {
    match assets::FILES.iter().find(|(p, ..)| *p == path) {
        Some((_, mime, bytes)) => {
            let mut res = respond(
                ctx,
                StatusCode::OK,
                false,
                Bytes::from_static(bytes),
                Some(mime),
            );
            res.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            res
        }
        None => empty(ctx, StatusCode::NOT_FOUND, false),
    }
}

/// 403 with a line the phone's browser shows, so the user knows why the page is empty.
fn not_owner(ctx: &Listener, refusal: &Refusal) -> Resp {
    let text = match refusal {
        Refusal::NotOwner => {
            "This device is not signed in to the same Tailscale account as the desktop."
        }
        Refusal::Lookup(_) => "The desktop could not ask Tailscale who this device is.",
    };
    respond(
        ctx,
        StatusCode::FORBIDDEN,
        true,
        Bytes::from_static(text.as_bytes()),
        Some("text/plain; charset=utf-8"),
    )
}

fn session(ctx: &Listener, h: &HeaderMap, node: Option<&str>) -> Resp {
    let body = match device_of(&ctx.shared, h, node) {
        Some((id, name)) => {
            let locked = ctx.shared.is_locked(&id);
            let has_passkey = ctx.tls
                && ctx
                    .shared
                    .lock()
                    .devices
                    .get(&id)
                    .is_some_and(|d| !d.passkeys.is_empty());
            json!({
                "paired": true, "device": {"id": id, "name": name}, "locked": locked,
                "passkey": has_passkey, "passkeySetup": ctx.tls,
            })
        }
        None => json!({"paired": false}),
    };
    json_resp(ctx, StatusCode::OK, &body)
}

fn pair_post(ctx: &Listener, ip: IpAddr, peer: Option<&Peer>, body: &[u8]) -> Resp {
    let Ok(Value::Object(v)) = serde_json::from_slice::<Value>(body) else {
        return empty(ctx, StatusCode::BAD_REQUEST, true);
    };
    let code = v.get("code").and_then(Value::as_str).unwrap_or("");
    let name = clean_name(v.get("name").and_then(Value::as_str).unwrap_or(""));
    let shared = &ctx.shared;
    let (outcome, code_changed) = {
        let mut state = shared.lock();
        let posted = state.pairing.post(ip, code, name.clone(), Instant::now());
        if let PostOutcome::Accepted { pair_id } = &posted.0
            && let Some(request) = state.pairing.requests.get_mut(pair_id)
        {
            request.node = peer.map(|p| p.node.clone());
        }
        posted
    };
    if code_changed {
        shared.changed();
    }
    match outcome {
        PostOutcome::Accepted { pair_id } => {
            tracing::info!("remote: pairing asked from {ip}");
            let word = match_word(&pair_id);
            let asked = Request::PairingAsked {
                pair_id: pair_id.clone(),
                name,
                ip,
                tailscale: peer.cloned().map(Box::new),
                word: word.clone(),
            };
            if shared.notify(asked).is_err() {
                shared
                    .lock()
                    .pairing
                    .decide(&pair_id, false, Instant::now());
            }
            json_resp(
                ctx,
                StatusCode::ACCEPTED,
                &json!({"pairId": pair_id, "word": word}),
            )
        }
        PostOutcome::Refused => empty(ctx, StatusCode::FORBIDDEN, true),
        PostOutcome::RateLimited => empty(ctx, StatusCode::TOO_MANY_REQUESTS, true),
    }
}

fn pair_poll(ctx: &Listener, ip: IpAddr, node: Option<&str>, pair_id: &str) -> Resp {
    let state_json = |s: &str| json_resp(ctx, StatusCode::OK, &json!({"state": s}));
    if !is_pair_id(pair_id) {
        return state_json("expired");
    }
    let mut state = ctx.shared.lock();
    let State {
        pairing,
        devices,
        hub,
        locks,
        ..
    } = &mut *state;
    // Only the address (and Tailscale node) that posted the code may collect the answer.
    let Some(request) = pairing
        .requests
        .get_mut(pair_id)
        .filter(|r| r.ip == ip && r.node.as_deref() == node)
    else {
        return state_json("expired");
    };
    match request.state {
        PairState::Waiting => state_json("waiting"),
        PairState::Denied => state_json("denied"),
        PairState::Expired => state_json("expired"),
        PairState::Allowed => {
            // The device and its token are made on this first poll after Allow, so an unanswered page leaves
            // nothing behind. Later polls answer `expired`.
            request.state = PairState::Expired;
            let (id, token, evicted) = devices.add(&request.name, request.node.clone(), unix_now());
            // Just allowed on the desktop: no PIN needed now.
            locks.unlock(&id, Instant::now());
            // A device removed to make room loses its live sockets too, as on revoke.
            for old in &evicted {
                hub.close_device(old, CLOSE_REVOKED, "revoked");
            }
            drop(state);
            tracing::info!("remote: device {id} paired");
            ctx.shared.changed();
            let mut res = state_json("allowed");
            // Over HTTPS the cookie is never sent over plain HTTP.
            let secure = if ctx.tls { "; Secure" } else { "" };
            let cookie = format!(
                "{COOKIE_NAME}={}; HttpOnly; SameSite=Strict; Path=/; Max-Age={COOKIE_MAX_AGE}{secure}",
                encode_token(&token)
            );
            if let Ok(v) = HeaderValue::from_str(&cookie) {
                res.headers_mut().insert(header::SET_COOKIE, v);
            }
            res
        }
    }
}

/// `{"pin"}`: 204 when right (or when no PIN is set); 403 `{"left"}` when wrong; the last wrong PIN revokes the
/// device (401).
async fn unlock(ctx: &Listener, device: Option<&(String, String)>, body: &[u8]) -> Resp {
    let Some((id, _)) = device else {
        return empty(ctx, StatusCode::UNAUTHORIZED, true);
    };
    let Ok(v) = serde_json::from_slice::<Value>(body) else {
        return empty(ctx, StatusCode::BAD_REQUEST, true);
    };
    if let Some(answer) = v.get("passkey") {
        return unlock_with_passkey(ctx, id, answer);
    }
    let pin = v.get("pin").and_then(Value::as_str).map(str::to_owned);
    let Some(pin) = pin.filter(|p| p.len() <= 64) else {
        return empty(ctx, StatusCode::BAD_REQUEST, true);
    };
    let (hash, left) = {
        let mut state = ctx.shared.lock();
        let Some(hash) = state.devices.pin().cloned() else {
            return empty(ctx, StatusCode::NO_CONTENT, true);
        };
        // Unlocked already: nothing to check, so the PIN cannot be guessed through an unlocked device.
        if !state.locks.is_locked(id, true, Instant::now()) {
            return empty(ctx, StatusCode::NO_CONTENT, true);
        }
        (hash, state.locks.begin_try(id))
    };
    let Some(left) = left else {
        revoke(&ctx.shared, id);
        return empty(ctx, StatusCode::UNAUTHORIZED, true);
    };
    // PBKDF2 takes a while: off the server's only runtime thread.
    let right = tokio::task::spawn_blocking(move || hash.verify(&pin))
        .await
        .unwrap_or(false);
    if right {
        ctx.shared.lock().locks.unlock(id, Instant::now());
        tracing::info!("remote: device {id} unlocked");
        return empty(ctx, StatusCode::NO_CONTENT, true);
    }
    if left == 0 {
        tracing::info!("remote: device {id} revoked after wrong unlocks");
        revoke(&ctx.shared, id);
        return empty(ctx, StatusCode::UNAUTHORIZED, true);
    }
    json_resp(ctx, StatusCode::FORBIDDEN, &json!({"left": left}))
}

/// Counts a failed unlock (PIN or passkey): 403 `{"left"}`, or 401 once the last try revoked the device.
fn wrong_try(ctx: &Listener, id: &str) -> Resp {
    let left = ctx.shared.lock().locks.wrong_pin(id);
    if left == 0 {
        tracing::info!("remote: device {id} revoked after wrong unlocks");
        revoke(&ctx.shared, id);
        return empty(ctx, StatusCode::UNAUTHORIZED, true);
    }
    json_resp(ctx, StatusCode::FORBIDDEN, &json!({"left": left}))
}

/// The passkey site name and page origin of an HTTPS listener (`<name>.ts.net`, `https://<name>.ts.net:<port>`).
fn passkey_site(ctx: &Listener) -> Option<(String, String)> {
    if !ctx.tls {
        return None;
    }
    let (rp_id, _) = ctx.host.rsplit_once(':')?;
    Some((rp_id.to_owned(), format!("https://{}", ctx.host)))
}

fn b64_field(v: &Value, key: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(v.get(key)?.as_str()?).ok()
}

/// `{"purpose": "register" | "unlock"}`: a new challenge plus what `navigator.credentials` needs. Registering
/// needs an unlocked device; unlocking needs a passkey. HTTPS only (404 over plain HTTP).
fn passkey_options(ctx: &Listener, device: Option<&(String, String)>, body: &[u8]) -> Resp {
    let Some((id, name)) = device else {
        return empty(ctx, StatusCode::UNAUTHORIZED, true);
    };
    let Some((rp_id, _)) = passkey_site(ctx) else {
        return empty(ctx, StatusCode::NOT_FOUND, true);
    };
    let purpose = serde_json::from_slice::<Value>(body).ok().and_then(|v| {
        match v.get("purpose")?.as_str()? {
            "register" => Some(Purpose::Register),
            "unlock" => Some(Purpose::Unlock),
            _ => None,
        }
    });
    let Some(purpose) = purpose else {
        return empty(ctx, StatusCode::BAD_REQUEST, true);
    };
    let mut state = ctx.shared.lock();
    let now = Instant::now();
    let credentials: Vec<String> = state
        .devices
        .get(id)
        .map(|d| {
            d.passkeys
                .iter()
                .map(|p| URL_SAFE_NO_PAD.encode(&p.id))
                .collect()
        })
        .unwrap_or_default();
    let pin_set = state.devices.pin().is_some();
    match purpose {
        Purpose::Register if state.locks.is_locked(id, pin_set, now) => {
            return empty(ctx, StatusCode::LOCKED, true);
        }
        Purpose::Unlock if credentials.is_empty() => {
            return empty(ctx, StatusCode::NOT_FOUND, true);
        }
        _ => {}
    }
    let challenge = state.locks.new_challenge(id, purpose, now);
    drop(state);
    json_resp(
        ctx,
        StatusCode::OK,
        &json!({
            "challenge": URL_SAFE_NO_PAD.encode(challenge),
            "rpId": rp_id,
            "credentials": credentials,
            "user": {"id": URL_SAFE_NO_PAD.encode(id.as_bytes()), "name": name},
        }),
    )
}

/// `{"clientDataJSON", "attestationObject"}` (base64url) from `navigator.credentials.create()`. 204 when stored.
fn passkey_register(ctx: &Listener, device: Option<&(String, String)>, body: &[u8]) -> Resp {
    let Some((id, _)) = device else {
        return empty(ctx, StatusCode::UNAUTHORIZED, true);
    };
    let Some((rp_id, origin)) = passkey_site(ctx) else {
        return empty(ctx, StatusCode::NOT_FOUND, true);
    };
    let v = serde_json::from_slice::<Value>(body).unwrap_or(Value::Null);
    let (Some(client_data), Some(attestation)) = (
        b64_field(&v, "clientDataJSON"),
        b64_field(&v, "attestationObject"),
    ) else {
        return empty(ctx, StatusCode::BAD_REQUEST, true);
    };
    let mut state = ctx.shared.lock();
    let now = Instant::now();
    if state
        .locks
        .is_locked(id, state.devices.pin().is_some(), now)
    {
        return empty(ctx, StatusCode::LOCKED, true);
    }
    let Some(challenge) = state.locks.take_challenge(id, Purpose::Register, now) else {
        return empty(ctx, StatusCode::BAD_REQUEST, true);
    };
    let want = Expected {
        challenge: &challenge,
        rp_id: &rp_id,
        origin: &origin,
    };
    match verify_registration(&client_data, &attestation, &want) {
        Ok(key) => {
            state.devices.add_passkey(
                id,
                crate::devices::Passkey {
                    id: key.id,
                    key: key.key,
                    sign_count: key.sign_count,
                },
            );
            drop(state);
            tracing::info!("remote: device {id} added a passkey");
            ctx.shared.changed();
            empty(ctx, StatusCode::NO_CONTENT, true)
        }
        Err(why) => {
            tracing::info!("remote: passkey of device {id} refused: {why}");
            empty(ctx, StatusCode::BAD_REQUEST, true)
        }
    }
}

/// `{"passkey": {"id", "clientDataJSON", "authenticatorData", "signature"}}` from `navigator.credentials.get()`.
fn unlock_with_passkey(ctx: &Listener, id: &str, answer: &Value) -> Resp {
    let Some((rp_id, origin)) = passkey_site(ctx) else {
        return empty(ctx, StatusCode::NOT_FOUND, true);
    };
    let (Some(cred), Some(client_data), Some(auth_data), Some(signature)) = (
        b64_field(answer, "id"),
        b64_field(answer, "clientDataJSON"),
        b64_field(answer, "authenticatorData"),
        b64_field(answer, "signature"),
    ) else {
        return empty(ctx, StatusCode::BAD_REQUEST, true);
    };
    let mut state = ctx.shared.lock();
    let now = Instant::now();
    // No live challenge (expired, used, or replaced by a newer one): nothing was checked, so it is no wrong try.
    // A replayed answer ends here too and can never pass.
    let Some(challenge) = state.locks.take_challenge(id, Purpose::Unlock, now) else {
        return empty(ctx, StatusCode::CONFLICT, true);
    };
    let stored = state
        .devices
        .get(id)
        .and_then(|d| d.passkeys.iter().find(|p| p.id == cred))
        .cloned();
    let checked = match stored {
        Some(key) => {
            let want = Expected {
                challenge: &challenge,
                rp_id: &rp_id,
                origin: &origin,
            };
            verify_assertion(
                &client_data,
                &auth_data,
                &signature,
                &key.key,
                key.sign_count,
                &want,
            )
        }
        None => Err("unknown passkey"),
    };
    match checked {
        Ok(count) => {
            state.devices.set_sign_count(id, &cred, count);
            state.locks.unlock(id, now);
            drop(state);
            tracing::info!("remote: device {id} unlocked with a passkey");
            empty(ctx, StatusCode::NO_CONTENT, true)
        }
        Err(why) => {
            drop(state);
            tracing::info!("remote: passkey unlock of device {id} refused: {why}");
            wrong_try(ctx, id)
        }
    }
}

fn unpair(ctx: &Listener, device: Option<&(String, String)>) -> Resp {
    let Some((id, _)) = device else {
        return empty(ctx, StatusCode::UNAUTHORIZED, true);
    };
    revoke(&ctx.shared, id);
    empty(ctx, StatusCode::NO_CONTENT, true)
}

/// Removes a device and closes its sockets with 4401.
pub fn revoke(shared: &Shared, device_id: &str) -> bool {
    let mut state = shared.lock();
    let removed = state.devices.revoke(device_id);
    state.locks.forget(device_id);
    state.hub.close_device(device_id, CLOSE_REVOKED, "revoked");
    drop(state);
    if removed {
        tracing::info!("remote: device {device_id} revoked");
        shared.changed();
    }
    removed
}

fn upgrade(
    ctx: &Arc<Listener>,
    req: &mut hyper::Request<Incoming>,
    device_id: String,
    name: String,
) -> Resp {
    let h = req.headers();
    let upgrade_ok =
        single_header(h, header::UPGRADE).is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
    let connection_ok = h
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|t| t.trim().eq_ignore_ascii_case("upgrade"));
    let version_ok = single_header(h, header::SEC_WEBSOCKET_VERSION) == Some("13");
    let key = single_header(h, header::SEC_WEBSOCKET_KEY)
        .filter(|k| k.len() == 24)
        .map(str::to_owned);
    let (true, true, true, Some(key)) = (upgrade_ok, connection_ok, version_ok, key) else {
        return empty(ctx, StatusCode::BAD_REQUEST, false);
    };

    let shared = ctx.shared.clone();
    let (socket_id, outbox, in_flight) = {
        let mut state = shared.lock();
        if state
            .locks
            .is_locked(&device_id, state.devices.pin().is_some(), Instant::now())
        {
            return empty(ctx, StatusCode::LOCKED, false);
        }
        // Counts sockets still closing too, so a reconnect loop cannot pile them up.
        if state.hub.device_sockets(&device_id) >= SOCKETS_PER_DEVICE {
            return empty(ctx, StatusCode::TOO_MANY_REQUESTS, false);
        }
        // Newest wins: a second page (another tab, another phone, or a copied cookie) ends the others, so a
        // stolen cookie cannot drive chats alongside the owner's phone unnoticed.
        state.hub.close_all(CLOSE_REPLACED, "opened elsewhere");
        state.hub.add_socket(&device_id)
    };
    shared.changed();

    let on_upgrade = hyper::upgrade::on(req);
    tokio::spawn(async move {
        match on_upgrade.await {
            Ok(upgraded) => {
                let config = WebSocketConfig::default()
                    .max_message_size(Some(FRAME_MAX))
                    .max_frame_size(Some(FRAME_MAX))
                    .max_write_buffer_size(4 * FRAME_MAX);
                let ws = WebSocketStream::from_raw_socket(
                    TokioIo::new(upgraded),
                    Role::Server,
                    Some(config),
                )
                .await;
                let session = socket::Session {
                    shared: shared.clone(),
                    socket_id,
                    device_id,
                    name,
                    outbox,
                    in_flight,
                };
                session.run(ws).await;
            }
            Err(err) => tracing::debug!("remote: upgrade failed: {err}"),
        }
        shared.lock().hub.remove_socket(socket_id);
        shared.changed();
    });

    let mut res = empty(ctx, StatusCode::SWITCHING_PROTOCOLS, false);
    let h = res.headers_mut();
    h.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
    h.insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
    if let Ok(v) = HeaderValue::from_str(&derive_accept_key(key.as_bytes())) {
        h.insert(header::SEC_WEBSOCKET_ACCEPT, v);
    }
    res
}
