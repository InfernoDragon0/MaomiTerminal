//! Remote control server: a paired phone browser reads and writes the app's Claude panels over plain HTTP and a
//! WebSocket on Tailscale (or opt-in LAN) addresses. The wire contract is `PROTOCOL.md` in this crate.
//!
//! The crate has no chat logic and no GPUI dependency: it checks requests, pairs devices, numbers and buffers the
//! chat events the app publishes, and hands validated calls to the app as [`Request`]s.

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

mod actions;
mod devices;
mod hub;
mod lock;
mod net;
mod pairing;
mod server;
mod socket;
mod tailscale;
mod tls;
mod traffic;
mod types;
mod webauthn;

mod assets {
    include!(concat!(env!("OUT_DIR"), "/web_files.rs"));
}

pub use devices::DeviceInfo;
pub use lock::IDLE_LIMIT as IDLE_LOCK;
pub use net::AddressKind;
pub use pairing::PairingCode;
pub use tailscale::{Peer as TailscalePeer, WhoisSource};
pub use tls::TlsSource;
pub use traffic::{TrafficReport, TrafficRow};
pub use types::{ActionError, Panel, PanelStatus, Theme};

use server::Shared;

/// Turn this on (`=1`) to also serve `127.0.0.1`, for tests and local checks. Debug builds only: in a release
/// build any local program could then pair and drive chats without being on the tailnet or LAN.
pub const LOOPBACK_ENV: &str = "MAOMI_REMOTE_LOOPBACK";

/// How the server starts.
#[derive(Debug, Clone)]
pub struct RemoteConfig {
    /// TCP port on every served address.
    pub port: u16,
    /// Also serve private LAN addresses.
    pub lan: bool,
    /// Also serve `127.0.0.1`. [`RemoteConfig::new`] reads it from [`LOOPBACK_ENV`] in debug builds.
    pub loopback: bool,
    /// Serve interface addresses (Tailscale, LAN). Tests turn it off to serve loopback only.
    pub interfaces: bool,
    /// `remote-devices.json`; see `maomi_config::remote_devices_path`.
    pub devices_file: PathBuf,
    /// Sent to the page in `init`.
    pub app_version: String,
    /// Where Tailscale peers are looked up. Tests use [`WhoisSource::Fake`].
    pub whois: WhoisSource,
    /// Where the HTTPS cert of Tailscale listeners comes from. Tests use [`TlsSource::Fixed`] or `Off`.
    pub tls: TlsSource,
    /// Treat the loopback listener like a Tailscale one (peer check and HTTPS), for tests.
    pub loopback_as_tailscale: bool,
}

impl RemoteConfig {
    pub fn new(
        port: u16,
        lan: bool,
        devices_file: PathBuf,
        app_version: impl Into<String>,
    ) -> Self {
        Self {
            port,
            lan,
            loopback: cfg!(debug_assertions) && std::env::var(LOOPBACK_ENV).is_ok_and(|v| v == "1"),
            interfaces: true,
            devices_file,
            app_version: app_version.into(),
            whois: WhoisSource::Cli,
            tls: TlsSource::Tailscale,
            loopback_as_tailscale: false,
        }
    }
}

/// One address the server listens on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServedAddress {
    pub addr: SocketAddr,
    pub kind: AddressKind,
    /// What a phone opens: `https://<name>.ts.net:<port>` while HTTPS is served, else `http://<ip>:<port>`.
    pub url: String,
}

/// What the server asks of the app. Read from the receiver [`Remote::start`] returns, on the GPUI thread.
#[derive(Debug)]
pub enum Request {
    /// Show "Allow this device?". Answer with [`Remote::decide_pairing`] within 60 s.
    PairingAsked {
        pair_id: String,
        name: String,
        ip: IpAddr,
        /// The Tailscale node that asked (its real device name and owner); None over LAN.
        tailscale: Option<Box<TailscalePeer>>,
        /// Shown on the phone page too: Allow only when both show the same words.
        word: String,
    },
    /// The request was answered or timed out: close the dialog.
    PairingClosed { pair_id: String },
    /// Devices, connections, addresses or the pairing code changed: Settings refreshes.
    Changed,
    /// A checked call the app runs. `panel_id` is set when the call names a pane (by chat id, folder or session).
    /// `args` are the checked arguments, with absent optionals removed.
    Action {
        device_id: String,
        panel_id: Option<String>,
        name: String,
        args: Vec<Value>,
        reply: ActionReply,
    },
}

/// Answers one [`Request::Action`]. Dropping it unanswered fails the call; so does not answering within 120 s.
#[derive(Debug)]
pub struct ActionReply(tokio::sync::oneshot::Sender<Result<Value, ActionError>>);

impl ActionReply {
    pub fn send(self, result: Result<Value, ActionError>) {
        _ = self.0.send(result);
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RemoteError {
    #[error("cannot start the remote server: {0}")]
    Start(#[from] std::io::Error),
}

/// The running server. Cheap to clone; every method can be called from any thread and never blocks on the
/// network. Dropping the last clone stops the server.
#[derive(Clone)]
pub struct Remote {
    shared: Arc<Shared>,
    _stop: Arc<StopOnDrop>,
}

struct StopOnDrop(Arc<Shared>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.shutdown.send_replace(true);
    }
}

/// Requests queued for the app before the server refuses new ones.
const REQUEST_QUEUE: usize = 256;

impl Remote {
    /// Starts the server thread and binds the first addresses. Returns once they are bound (or failed to bind:
    /// those are retried every 10 s).
    pub fn start(
        config: RemoteConfig,
    ) -> Result<(Self, async_channel::Receiver<Request>), RemoteError> {
        let (tx, rx) = async_channel::bounded(REQUEST_QUEUE);
        let shared = Arc::new(Shared::new(config, tx));
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let thread_shared = shared.clone();
        std::thread::Builder::new()
            .name("maomi-remote".into())
            .spawn(move || server::run(thread_shared, started_tx))?;
        match started_rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(())) => {}
            Ok(Err(err)) => return Err(err.into()),
            Err(_) => return Err(std::io::Error::other("server thread did not start").into()),
        }
        let remote = Self {
            _stop: Arc::new(StopOnDrop(shared.clone())),
            shared,
        };
        Ok((remote, rx))
    }

    /// Closes listeners and sockets. Later calls on this handle do nothing useful.
    pub fn stop(&self) {
        self.shared.shutdown.send_replace(true);
    }

    /// The served addresses, Tailscale first.
    pub fn addresses(&self) -> Vec<ServedAddress> {
        self.shared.lock().addresses.clone()
    }

    /// Why the last Tailscale peer lookup failed, while lookups fail (Tailscale peers are refused meanwhile).
    pub fn tailscale_problem(&self) -> Option<String> {
        self.shared.identity.problem()
    }

    /// Why Tailscale is served over plain HTTP instead of HTTPS; None while HTTPS is served or turned off.
    pub fn https_problem(&self) -> Option<String> {
        self.shared.lock().tls_problem.clone()
    }

    /// Forgets the device's passkeys; it unlocks with the PIN until it adds one again. True when it had any.
    pub fn clear_passkeys(&self, device_id: &str) -> bool {
        let cleared = self.shared.lock().devices.clear_passkeys(device_id);
        self.shared.changed();
        cleared
    }

    /// Whether phones must unlock with a PIN after [`IDLE_LOCK`] without use.
    pub fn has_pin(&self) -> bool {
        self.shared.lock().devices.pin().is_some()
    }

    /// Sets (4 to 12 digits) or clears the phone lock PIN. A new PIN locks no phone at once: each locks once
    /// idle. Clearing it unlocks every phone.
    pub fn set_pin(&self, pin: Option<&str>) -> Result<(), &'static str> {
        let hash = match pin {
            Some(pin) if !lock::valid_pin(pin) => return Err("The PIN must be 4 to 12 digits."),
            Some(pin) => Some(lock::PinHash::new(pin)),
            None => None,
        };
        self.shared.lock().devices.set_pin(hash);
        self.shared.changed();
        Ok(())
    }

    /// Makes a new 6-digit code that lives 120 s; it replaces any earlier code.
    pub fn begin_pairing(&self) -> PairingCode {
        self.shared.lock().pairing.begin(std::time::Instant::now())
    }

    /// The live code, if any (it dies when used, after 5 wrong answers, or after 120 s; `Changed` follows).
    pub fn pairing_code(&self) -> Option<PairingCode> {
        self.shared.lock().pairing.code(std::time::Instant::now())
    }

    pub fn cancel_pairing(&self) {
        self.shared.lock().pairing.cancel();
    }

    /// The desktop user's answer to "Allow this device?".
    pub fn decide_pairing(&self, pair_id: &str, allow: bool) {
        let decided = self
            .shared
            .lock()
            .pairing
            .decide(pair_id, allow, std::time::Instant::now());
        if decided {
            _ = self.shared.notify(Request::PairingClosed {
                pair_id: pair_id.to_owned(),
            });
        }
    }

    pub fn devices(&self) -> Vec<DeviceInfo> {
        let state = self.shared.lock();
        state
            .devices
            .list()
            .iter()
            .map(|d| d.info(state.hub.device_sockets(&d.id) > 0))
            .collect()
    }

    /// Forgets a device and closes its sockets with code 4401. True when it existed.
    pub fn revoke(&self, device_id: &str) -> bool {
        server::revoke(&self.shared, device_id)
    }

    /// Sent in `init`, and pushed as `theme` when it changed.
    pub fn set_theme(&self, skin: &str, mode: &str) {
        let theme = Theme {
            skin: skin.to_owned(),
            mode: mode.to_owned(),
        };
        self.shared.lock().hub.set_theme(theme);
    }

    /// The full pane list. Pushes `remotePanels` when it changed and drops the buffers of panes that left.
    pub fn set_panels(&self, panels: Vec<Panel>) {
        self.shared.lock().hub.set_panels(panels);
    }

    /// One raw chat event of a pane: numbered, buffered for replay and sent to the pane's subscribers.
    pub fn publish(&self, panel_id: &str, event: Value) {
        self.shared.lock().hub.publish(panel_id, event);
    }

    /// Bytes sent to and read from phones since the start or the last [`Remote::reset_traffic`].
    pub fn traffic(&self) -> TrafficReport {
        self.shared.traffic.report()
    }

    pub fn reset_traffic(&self) {
        self.shared.traffic.reset();
    }

    /// Pushes `chatResync` to the pane's subscribers (the desktop user sent a message).
    pub fn resync(&self, panel_id: &str) {
        self.shared.lock().hub.resync(panel_id);
    }
}
