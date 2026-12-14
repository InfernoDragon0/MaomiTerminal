//! Paired devices, persisted as token hashes in `remote-devices.json`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::lock::PinHash;

/// A device unused this long is removed.
pub const UNUSED_LIMIT: Duration = Duration::from_secs(60 * 24 * 60 * 60);
/// Paired devices kept at once; pairing one more removes the one seen least recently.
pub const MAX_DEVICES: usize = 32;
/// Passkeys kept per device; adding one more drops the oldest.
pub const MAX_PASSKEYS: usize = 4;
/// `last_seen` is written to disk at most this often per device (it is kept exact in memory).
const SEEN_WRITE_EVERY: u64 = 60 * 60;
const FILE_VERSION: u32 = 1;
pub const TOKEN_BYTES: usize = 32;

/// Fills `buf` from the OS RNG. A failing OS RNG is not recoverable for an auth server.
pub fn random_bytes(buf: &mut [u8]) {
    getrandom::fill(buf).expect("OS random number generator failed");
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

/// The 32-byte token inside a `maomi_remote` cookie value, or None when it is not one.
pub fn decode_token(value: &str) -> Option<[u8; TOKEN_BYTES]> {
    // 32 bytes are 43 base64url characters without padding.
    if value.len() != 43 {
        return None;
    }
    let bytes = URL_SAFE_NO_PAD.decode(value).ok()?;
    bytes.try_into().ok()
}

pub fn encode_token(token: &[u8; TOKEN_BYTES]) -> String {
    URL_SAFE_NO_PAD.encode(token)
}

pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// One paired device as Settings lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    pub paired: SystemTime,
    pub last_seen: SystemTime,
    /// At least one WebSocket of the device is open.
    pub connected: bool,
    /// Passkeys (Face ID and the like) that unlock it.
    pub passkeys: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredDevice {
    id: String,
    name: String,
    /// Hex SHA-256 of the token. The token itself is never stored.
    token_hash: String,
    /// Unix seconds.
    paired: u64,
    last_seen: u64,
    /// Tailscale stable node id the device paired from; absent for LAN devices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    node: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    passkeys: Vec<StoredPasskey>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredPasskey {
    /// base64url credential id.
    id: String,
    /// base64url uncompressed P-256 public key.
    key: String,
    sign_count: u32,
}

/// A passkey that unlocks one device: its public key only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Passkey {
    pub id: Vec<u8>,
    pub key: [u8; 65],
    pub sign_count: u32,
}

#[derive(Debug, Serialize, Deserialize)]
struct StoredFile {
    version: u32,
    devices: Vec<StoredDevice>,
    /// The phone lock PIN, set on the desktop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pin: Option<PinHash>,
}

#[derive(Debug, Clone)]
pub struct Device {
    pub id: String,
    pub name: String,
    hash: [u8; 32],
    pub paired: u64,
    pub last_seen: u64,
    last_seen_saved: u64,
    /// The Tailscale node the device paired from. Its cookie works only from that node over Tailscale;
    /// a device without one works only over LAN or loopback.
    pub node: Option<String>,
    pub passkeys: Vec<Passkey>,
}

impl Device {
    pub fn info(&self, connected: bool) -> DeviceInfo {
        DeviceInfo {
            id: self.id.clone(),
            name: self.name.clone(),
            paired: UNIX_EPOCH + Duration::from_secs(self.paired),
            last_seen: UNIX_EPOCH + Duration::from_secs(self.last_seen),
            connected,
            passkeys: self.passkeys.len(),
        }
    }
}

#[derive(Debug)]
pub struct DeviceStore {
    path: PathBuf,
    devices: Vec<Device>,
    pin: Option<PinHash>,
}

impl DeviceStore {
    /// Loads the file; a missing or unreadable file gives an empty store (the next save replaces it).
    pub fn load(path: PathBuf, now: u64) -> Self {
        let (devices, pin) = match fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<StoredFile>(&text) {
                Ok(file) => (
                    file.devices.into_iter().filter_map(from_stored).collect(),
                    file.pin,
                ),
                Err(err) => {
                    tracing::warn!("remote: device file is not valid, starting empty: {err}");
                    (Vec::new(), None)
                }
            },
            Err(err) if err.kind() == io::ErrorKind::NotFound => (Vec::new(), None),
            Err(err) => {
                tracing::warn!("remote: cannot read the device file: {err}");
                (Vec::new(), None)
            }
        };
        let mut store = Self { path, devices, pin };
        if !store.prune(now).is_empty() {
            store.save();
        }
        store
    }

    pub fn pin(&self) -> Option<&PinHash> {
        self.pin.as_ref()
    }

    /// Sets or clears the lock PIN. Saves the file.
    pub fn set_pin(&mut self, pin: Option<PinHash>) {
        self.pin = pin;
        self.save();
    }

    pub fn list(&self) -> &[Device] {
        &self.devices
    }

    pub fn get(&self, id: &str) -> Option<&Device> {
        self.devices.iter().find(|d| d.id == id)
    }

    /// The device whose token is `token`. Every stored hash is compared, in constant time.
    pub fn find(&self, token: &[u8; TOKEN_BYTES]) -> Option<&Device> {
        let hash = sha256(token);
        let mut found = None;
        for device in &self.devices {
            if bool::from(device.hash.ct_eq(&hash)) {
                found = Some(device);
            }
        }
        found
    }

    /// [`DeviceStore::find`], when the request comes from the device's own Tailscale node (`node`: the
    /// caller's node, None when the request did not come over Tailscale).
    pub fn find_from(&self, token: &[u8; TOKEN_BYTES], node: Option<&str>) -> Option<&Device> {
        self.find(token).filter(|d| d.node.as_deref() == node)
    }

    /// Adds a device and returns (its id, its token, the ids of devices removed to stay within
    /// [`MAX_DEVICES`]). The caller closes the removed devices' sockets. Saves the file.
    pub fn add(
        &mut self,
        name: &str,
        node: Option<String>,
        now: u64,
    ) -> (String, [u8; TOKEN_BYTES], Vec<String>) {
        let mut token = [0u8; TOKEN_BYTES];
        random_bytes(&mut token);
        let mut raw = [0u8; 6];
        random_bytes(&mut raw);
        let id = format!("d-{}", hex(&raw));
        let mut evicted = Vec::new();
        while self.devices.len() >= MAX_DEVICES {
            let oldest = (0..self.devices.len())
                .min_by_key(|&i| self.devices[i].last_seen)
                .unwrap_or(0);
            evicted.push(self.devices.remove(oldest).id);
        }
        self.devices.push(Device {
            id: id.clone(),
            name: name.to_owned(),
            hash: sha256(&token),
            paired: now,
            last_seen: now,
            last_seen_saved: now,
            node,
            passkeys: Vec::new(),
        });
        self.save();
        (id, token, evicted)
    }

    /// Removes a device; true when it existed. Saves the file.
    pub fn revoke(&mut self, id: &str) -> bool {
        let before = self.devices.len();
        self.devices.retain(|d| d.id != id);
        let removed = self.devices.len() != before;
        if removed {
            self.save();
        }
        removed
    }

    /// Adds a passkey to the device (replacing one with the same id). Saves the file.
    pub fn add_passkey(&mut self, device: &str, passkey: Passkey) {
        let Some(d) = self.devices.iter_mut().find(|d| d.id == device) else {
            return;
        };
        d.passkeys.retain(|p| p.id != passkey.id);
        if d.passkeys.len() >= MAX_PASSKEYS {
            d.passkeys.remove(0);
        }
        d.passkeys.push(passkey);
        self.save();
    }

    /// Stores a passkey's new sign count after an unlock. Saves the file when it changed.
    pub fn set_sign_count(&mut self, device: &str, passkey_id: &[u8], count: u32) {
        let Some(p) = self
            .devices
            .iter_mut()
            .find(|d| d.id == device)
            .and_then(|d| d.passkeys.iter_mut().find(|p| p.id == passkey_id))
        else {
            return;
        };
        if p.sign_count != count {
            p.sign_count = count;
            self.save();
        }
    }

    /// Forgets every passkey of the device. Saves the file.
    pub fn clear_passkeys(&mut self, device: &str) -> bool {
        let Some(d) = self.devices.iter_mut().find(|d| d.id == device) else {
            return false;
        };
        let had = !d.passkeys.is_empty();
        d.passkeys.clear();
        self.save();
        had
    }

    /// Records a use of the device; writes the file when the saved time is over an hour old.
    pub fn touch(&mut self, id: &str, now: u64) {
        let Some(device) = self.devices.iter_mut().find(|d| d.id == id) else {
            return;
        };
        device.last_seen = device.last_seen.max(now);
        if now.saturating_sub(device.last_seen_saved) >= SEEN_WRITE_EVERY {
            self.save();
        }
    }

    /// Removes devices unused for [`UNUSED_LIMIT`]; returns their ids. Does not save.
    pub fn prune(&mut self, now: u64) -> Vec<String> {
        let limit = UNUSED_LIMIT.as_secs();
        let mut removed = Vec::new();
        self.devices.retain(|d| {
            let keep = now.saturating_sub(d.last_seen) < limit;
            if !keep {
                removed.push(d.id.clone());
            }
            keep
        });
        removed
    }

    /// Writes the file (sibling file + rename). Errors are logged: the store stays valid in memory.
    pub fn save(&mut self) {
        let file = StoredFile {
            version: FILE_VERSION,
            devices: self
                .devices
                .iter()
                .map(|d| StoredDevice {
                    id: d.id.clone(),
                    name: d.name.clone(),
                    token_hash: hex(&d.hash),
                    paired: d.paired,
                    last_seen: d.last_seen,
                    node: d.node.clone(),
                    passkeys: d
                        .passkeys
                        .iter()
                        .map(|p| StoredPasskey {
                            id: URL_SAFE_NO_PAD.encode(&p.id),
                            key: URL_SAFE_NO_PAD.encode(p.key),
                            sign_count: p.sign_count,
                        })
                        .collect(),
                })
                .collect(),
            pin: self.pin.clone(),
        };
        match write_atomic(&self.path, &file) {
            Ok(()) => {
                for d in &mut self.devices {
                    d.last_seen_saved = d.last_seen;
                }
            }
            Err(err) => tracing::warn!("remote: cannot write the device file: {err}"),
        }
    }
}

fn from_stored(s: StoredDevice) -> Option<Device> {
    let hash = unhex32(&s.token_hash)?;
    Some(Device {
        id: s.id,
        name: s.name,
        hash,
        paired: s.paired,
        last_seen: s.last_seen,
        last_seen_saved: s.last_seen,
        node: s.node,
        // A damaged passkey entry is dropped; the PIN still unlocks.
        passkeys: s
            .passkeys
            .iter()
            .filter_map(|p| {
                Some(Passkey {
                    id: URL_SAFE_NO_PAD.decode(&p.id).ok()?,
                    key: URL_SAFE_NO_PAD.decode(&p.key).ok()?.try_into().ok()?,
                    sign_count: p.sign_count,
                })
            })
            .collect(),
    })
}

fn write_atomic(path: &Path, file: &StoredFile) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let text = serde_json::to_string_pretty(file).map_err(io::Error::other)?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, text)?;
    fs::rename(&tmp, path)
}

pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        _ = write!(s, "{b:02x}");
    }
    s
}

fn unhex32(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 || !s.is_ascii() {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("maomi-remote-dev-{name}-{}", std::process::id()));
        _ = fs::remove_dir_all(&dir);
        dir.join("remote-devices.json")
    }

    #[test]
    fn round_trip_stores_only_hashes() {
        let path = temp_file("roundtrip");
        let now = 1_800_000_000;
        let mut store = DeviceStore::load(path.clone(), now);
        let (id, token, _) = store.add("Phone", Some("nPhone1".into()), now);
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains(&encode_token(&token)));
        assert!(!text.contains(&hex(&token)));
        assert!(text.contains(&hex(&sha256(&token))));

        let loaded = DeviceStore::load(path.clone(), now + 10);
        let found = loaded.find(&token).expect("token matches after reload");
        assert_eq!(found.id, id);
        assert_eq!(found.name, "Phone");
        assert!(loaded.find(&[7u8; 32]).is_none());
        // The node binding survives the reload; the cookie works only from that node.
        assert!(loaded.find_from(&token, Some("nPhone1")).is_some());
        assert!(loaded.find_from(&token, Some("nOther")).is_none());
        assert!(loaded.find_from(&token, None).is_none());
        _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn revoke_and_prune() {
        let path = temp_file("prune");
        let now = 1_800_000_000;
        let mut store = DeviceStore::load(path.clone(), now);
        let (a, ta, _) = store.add("A", None, now);
        let (_b, tb, _) = store.add("B", None, now);
        assert!(store.revoke(&a));
        assert!(!store.revoke(&a));
        assert!(store.find(&ta).is_none());
        let later = now + UNUSED_LIMIT.as_secs();
        assert_eq!(store.prune(later).len(), 1);
        assert!(store.find(&tb).is_none());
        _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn token_decoding() {
        let token = [9u8; 32];
        assert_eq!(decode_token(&encode_token(&token)), Some(token));
        assert_eq!(decode_token("short"), None);
        assert_eq!(decode_token(&"!".repeat(43)), None);
    }

    #[test]
    fn device_cap_removes_least_recently_seen() {
        let path = temp_file("cap");
        let now = 1_800_000_000;
        let mut store = DeviceStore::load(path.clone(), now);
        let (first, _, _) = store.add("first", None, now);
        for i in 1..MAX_DEVICES {
            let (id, _, evicted) = store.add("x", None, now + i as u64);
            assert!(evicted.is_empty());
            store.touch(&id, now + i as u64);
        }
        let (_, _, evicted) = store.add("one more", None, now + 100);
        // The caller closes the removed device's sockets, so it needs the id.
        assert_eq!(evicted, vec![first.clone()]);
        assert_eq!(store.list().len(), MAX_DEVICES);
        assert!(store.get(&first).is_none());
        _ = fs::remove_dir_all(path.parent().unwrap());
    }
}
