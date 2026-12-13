//! Who a Tailscale peer is, asked of tailscaled through the `tailscale` command line (`whois`, `status`).
//!
//! A Tailscale listener answers only peers owned by the account this PC is signed in to; tagged nodes and nodes
//! shared in from other accounts are refused. A failed lookup refuses the peer too.

use std::collections::HashMap;
use std::fmt;
use std::net::IpAddr;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::Value;

/// A known answer is reused this long.
const KNOWN_FOR: Duration = Duration::from_secs(60);
/// A failed lookup is retried after this long.
const FAILED_FOR: Duration = Duration::from_secs(5);
/// This PC's account is looked up again after this long.
const OWN_USER_FOR: Duration = Duration::from_secs(300);
const CLI_TIMEOUT: Duration = Duration::from_secs(5);
/// A first cert can take a while: tailscaled asks Let's Encrypt.
const CERT_TIMEOUT: Duration = Duration::from_secs(90);
const CACHE_MAX: usize = 256;

/// A Tailscale node as tailscaled reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    /// The node's stable id (`Node.StableID`); a paired device is bound to it.
    pub node: String,
    /// The owning account (`Node.User`). Tagged nodes have none.
    pub user: Option<u64>,
    /// The device name (`Node.ComputedName`, else `Hostinfo.Hostname`).
    pub device: String,
    /// The owner's login (`UserProfile.LoginName`), shown in the Allow prompt.
    pub login: String,
}

/// Why a peer was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The node belongs to another account, or is tagged.
    NotOwner,
    /// tailscaled could not be asked; the text says why.
    Lookup(String),
}

type FakePeers = Arc<dyn Fn(IpAddr) -> Option<Peer> + Send + Sync>;

/// Where peer identities come from.
#[derive(Clone, Default)]
pub enum WhoisSource {
    /// The `tailscale` command line.
    #[default]
    Cli,
    /// Fixed answers, for tests: this PC's account and a lookup per peer address (None = unknown peer).
    Fake { own_user: u64, peers: FakePeers },
}

impl fmt::Debug for WhoisSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cli => f.write_str("Cli"),
            Self::Fake { own_user, .. } => write!(f, "Fake {{ own_user: {own_user} }}"),
        }
    }
}

/// Looks peers up and keeps the answers for a short time.
pub struct Identity {
    source: WhoisSource,
    state: Mutex<Cache>,
}

#[derive(Default)]
struct Cache {
    peers: HashMap<IpAddr, (Instant, Result<Peer, String>)>,
    own_user: Option<(Instant, u64)>,
    /// The last lookup failure, cleared by the next success. Settings shows it.
    problem: Option<String>,
}

impl Identity {
    pub fn new(source: WhoisSource) -> Self {
        Self {
            source,
            state: Mutex::new(Cache::default()),
        }
    }

    fn cache(&self) -> std::sync::MutexGuard<'_, Cache> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Drops every kept answer. Called when this PC's Tailscale address changes (another tailnet or account),
    /// since its own user and its peers are different there.
    pub fn forget(&self) {
        let mut cache = self.cache();
        cache.peers.clear();
        cache.own_user = None;
    }

    /// The last failure to ask tailscaled, if the latest lookup failed.
    pub fn problem(&self) -> Option<String> {
        self.cache().problem.clone()
    }

    /// The peer at `ip` when its account is this PC's account. The bool is true when [`Identity::problem`]
    /// changed.
    pub async fn check(&self, ip: IpAddr) -> (Result<Peer, Refusal>, bool) {
        let before = self.problem();
        let result = self.check_inner(ip).await;
        let problem = match &result {
            Err(Refusal::Lookup(why)) => Some(why.clone()),
            _ => None,
        };
        let changed = {
            let mut cache = self.cache();
            cache.problem = problem;
            cache.problem != before
        };
        (result, changed)
    }

    async fn check_inner(&self, ip: IpAddr) -> Result<Peer, Refusal> {
        let own = self.own_user().await.map_err(Refusal::Lookup)?;
        let peer = self.whois(ip).await.map_err(Refusal::Lookup)?;
        if peer.user == Some(own) {
            Ok(peer)
        } else {
            Err(Refusal::NotOwner)
        }
    }

    async fn own_user(&self) -> Result<u64, String> {
        let now = Instant::now();
        if let Some((at, user)) = self.cache().own_user
            && now.duration_since(at) < OWN_USER_FOR
        {
            return Ok(user);
        }
        let user = match &self.source {
            WhoisSource::Cli => {
                parse_own_user(&run_cli(&["status", "--json"], CLI_TIMEOUT).await?)?
            }
            WhoisSource::Fake { own_user, .. } => *own_user,
        };
        self.cache().own_user = Some((now, user));
        Ok(user)
    }

    async fn whois(&self, ip: IpAddr) -> Result<Peer, String> {
        let now = Instant::now();
        if let Some((at, known)) = self.cache().peers.get(&ip) {
            let keep = if known.is_ok() { KNOWN_FOR } else { FAILED_FOR };
            if now.duration_since(*at) < keep {
                return known.clone();
            }
        }
        let result = match &self.source {
            WhoisSource::Cli => {
                match run_cli(&["whois", "--json", &ip.to_string()], CLI_TIMEOUT).await {
                    Ok(out) => parse_whois(&out),
                    Err(err) => Err(err),
                }
            }
            WhoisSource::Fake { peers, .. } => {
                peers(ip).ok_or_else(|| format!("{ip} is not a Tailscale peer"))
            }
        };
        let mut cache = self.cache();
        if cache.peers.len() >= CACHE_MAX {
            cache.peers.clear();
        }
        cache.peers.insert(ip, (now, result.clone()));
        result
    }
}

/// `Self.UserID` of `tailscale status --json`.
fn parse_own_user(out: &[u8]) -> Result<u64, String> {
    let v: Value =
        serde_json::from_slice(out).map_err(|_| "tailscale status gave no JSON".to_owned())?;
    if let Some(state) = v.get("BackendState").and_then(Value::as_str)
        && state != "Running"
    {
        return Err(format!("Tailscale is not running ({state})"));
    }
    v.pointer("/Self/UserID")
        .and_then(Value::as_u64)
        .filter(|&u| u != 0)
        .ok_or_else(|| "Tailscale did not say which account this PC uses".to_owned())
}

/// A peer from `tailscale whois --json <ip>`.
fn parse_whois(out: &[u8]) -> Result<Peer, String> {
    let v: Value =
        serde_json::from_slice(out).map_err(|_| "tailscale whois gave no JSON".to_owned())?;
    let node = v.get("Node").ok_or("tailscale whois gave no node")?;
    let stable = node
        .get("StableID")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
        .ok_or("tailscale whois gave no node id")?;
    // A tagged node belongs to the tailnet, not to a person.
    let tagged = node
        .get("Tags")
        .and_then(Value::as_array)
        .is_some_and(|t| !t.is_empty());
    let user = node
        .get("User")
        .and_then(Value::as_u64)
        .filter(|&u| u != 0 && !tagged);
    let device = node
        .get("ComputedName")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| node.pointer("/Hostinfo/Hostname").and_then(Value::as_str))
        .unwrap_or("");
    let login = v
        .pointer("/UserProfile/LoginName")
        .and_then(Value::as_str)
        .unwrap_or("");
    // Names are shown in the Allow prompt: cleaned like a device name, but empty stays empty.
    let clean = |s: &str| {
        if s.trim().is_empty() {
            String::new()
        } else {
            crate::pairing::clean_name(s)
        }
    };
    Ok(Peer {
        node: stable.to_owned(),
        user,
        device: clean(device),
        login: clean(login),
    })
}

/// This PC's `*.ts.net` name and its cert chain and key as PEM, from tailscaled (which caches and renews them).
/// The key only passes through memory.
pub async fn fetch_cert() -> Result<(String, Vec<u8>), String> {
    let domain = parse_cert_domain(&run_cli(&["status", "--json"], CLI_TIMEOUT).await?)?;
    let pem = run_cli(
        &["cert", "--cert-file", "-", "--key-file", "-", &domain],
        CERT_TIMEOUT,
    )
    .await?;
    Ok((domain, pem))
}

/// The first of `CertDomains` in `tailscale status --json`: set when the tailnet has HTTPS certificates on.
fn parse_cert_domain(out: &[u8]) -> Result<String, String> {
    let v: Value =
        serde_json::from_slice(out).map_err(|_| "tailscale status gave no JSON".to_owned())?;
    v.get("CertDomains")
        .and_then(Value::as_array)
        .and_then(|d| d.first())
        .and_then(Value::as_str)
        .map(|d| d.trim_end_matches('.').to_ascii_lowercase())
        .filter(|d| crate::tls::is_dns_name(d))
        .ok_or_else(|| "HTTPS certificates are off in this tailnet's DNS settings".to_owned())
}

/// Runs `tailscale <args>` and returns its output.
async fn run_cli(args: &[&str], limit: Duration) -> Result<Vec<u8>, String> {
    let exe = cli_path().ok_or("the tailscale command was not found")?;
    let mut cmd = tokio::process::Command::new(exe);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = match tokio::time::timeout(limit, cmd.output()).await {
        Ok(Ok(out)) => out,
        Ok(Err(err)) => return Err(format!("cannot run tailscale: {err}")),
        Err(_) => return Err("tailscale did not answer in time".to_owned()),
    };
    if !out.status.success() {
        return Err(format!("tailscale {} failed ({})", args[0], out.status));
    }
    Ok(out.stdout)
}

/// The installed CLI: the standard install folder first, then `PATH`.
fn cli_path() -> Option<PathBuf> {
    let installed: Option<PathBuf> = if cfg!(windows) {
        std::env::var_os("ProgramFiles").map(|p| PathBuf::from(p).join("Tailscale\\tailscale.exe"))
    } else if cfg!(target_os = "macos") {
        Some(PathBuf::from(
            "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
        ))
    } else {
        None
    };
    if let Some(p) = installed.filter(|p| p.is_file()) {
        return Some(p);
    }
    let name = if cfg!(windows) {
        "tailscale.exe"
    } else {
        "tailscale"
    };
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHOIS: &str = r#"{
      "Node": { "ID": 7, "StableID": "nCiK2ZqAtx11CNTRL", "Name": "phone.tail.ts.net.", "User": 42,
                "Hostinfo": { "OS": "android", "Hostname": "Pixel" }, "ComputedName": "pixel" },
      "UserProfile": { "ID": 42, "LoginName": "me@example.com", "DisplayName": "Me" }
    }"#;

    #[test]
    fn whois_is_parsed() {
        let peer = parse_whois(WHOIS.as_bytes()).unwrap();
        assert_eq!(
            peer,
            Peer {
                node: "nCiK2ZqAtx11CNTRL".into(),
                user: Some(42),
                device: "pixel".into(),
                login: "me@example.com".into(),
            }
        );
    }

    #[test]
    fn tagged_nodes_have_no_owner() {
        let tagged = WHOIS.replace(r#""User": 42,"#, r#""User": 42, "Tags": ["tag:server"],"#);
        assert_eq!(parse_whois(tagged.as_bytes()).unwrap().user, None);
    }

    #[test]
    fn bad_whois_is_an_error() {
        assert!(parse_whois(b"not json").is_err());
        assert!(parse_whois(br#"{"Node": {"User": 1}}"#).is_err());
        assert!(parse_whois(br#"{"Node": {"StableID": "a/b", "User": 1}}"#).is_err());
    }

    #[test]
    fn cert_domain_comes_from_status() {
        assert_eq!(
            parse_cert_domain(br#"{"CertDomains": ["pc.tail5a3c46.ts.net"]}"#),
            Ok("pc.tail5a3c46.ts.net".into())
        );
        assert!(parse_cert_domain(br#"{"CertDomains": null}"#).is_err());
        assert!(parse_cert_domain(br#"{"CertDomains": ["bad name.net"]}"#).is_err());
    }

    #[test]
    fn own_user_needs_a_running_backend() {
        assert_eq!(
            parse_own_user(br#"{"BackendState": "Running", "Self": {"UserID": 9}}"#),
            Ok(9)
        );
        assert!(parse_own_user(br#"{"BackendState": "Stopped", "Self": {"UserID": 9}}"#).is_err());
        assert!(parse_own_user(br#"{"BackendState": "Running", "Self": {}}"#).is_err());
    }

    fn fake(own_user: u64) -> Identity {
        Identity::new(WhoisSource::Fake {
            own_user,
            peers: Arc::new(|ip: IpAddr| {
                let user = match ip.to_string().as_str() {
                    "100.64.0.2" => Some(1),
                    "100.64.0.3" => Some(2),
                    "100.64.0.4" => None,
                    _ => return None,
                };
                Some(Peer {
                    node: format!("n{}", ip.to_string().replace('.', "")),
                    user,
                    device: "d".into(),
                    login: "l".into(),
                })
            }),
        })
    }

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    /// Needs a running Tailscale: `MAOMI_TS_PEER=<a peer's 100.x address> cargo test -p maomi-remote -- --ignored`.
    #[test]
    #[ignore = "needs a running Tailscale"]
    fn live_cli_answers() {
        rt().block_on(async {
            let id = Identity::new(WhoisSource::Cli);
            let own = id.own_user().await.expect("own account");
            println!("own account {own}");
            if let Ok(peer) = std::env::var("MAOMI_TS_PEER") {
                let found = id.whois(peer.parse().unwrap()).await.expect("whois");
                println!(
                    "{peer}: node {} user {:?} device {}",
                    found.node, found.user, found.device
                );
                let (checked, _) = id.check(peer.parse().unwrap()).await;
                println!("check: {checked:?}");
            }
        });
    }

    #[test]
    fn only_the_own_account_passes() {
        rt().block_on(async {
            let id = fake(1);
            let ip = |s: &str| s.parse::<IpAddr>().unwrap();
            assert!(id.check(ip("100.64.0.2")).await.0.is_ok());
            assert_eq!(id.check(ip("100.64.0.3")).await.0, Err(Refusal::NotOwner));
            // Tagged: no owner.
            assert_eq!(id.check(ip("100.64.0.4")).await.0, Err(Refusal::NotOwner));
            let (unknown, changed) = id.check(ip("100.64.0.9")).await;
            assert!(matches!(unknown, Err(Refusal::Lookup(_))));
            assert!(changed && id.problem().is_some());
            let (_, changed) = id.check(ip("100.64.0.2")).await;
            assert!(changed && id.problem().is_none());
        });
    }
}
