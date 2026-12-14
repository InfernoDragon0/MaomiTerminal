//! Passkey (WebAuthn) checks for the phone lock. Only what the lock needs: ES256 keys, one relying party (this
//! PC's `ts.net` name), user verification required, attestation ignored. ring verifies the signatures; this file
//! reads the CBOR and checks the protocol fields.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::signature::{ECDSA_P256_SHA256_ASN1, UnparsedPublicKey};
use serde_json::Value;

use crate::devices::sha256;

const FLAG_USER_PRESENT: u8 = 0x01;
const FLAG_USER_VERIFIED: u8 = 0x04;
const FLAG_ATTESTED: u8 = 0x40;
/// Nesting deeper than this is refused (a passkey answer needs 3).
const MAX_DEPTH: u8 = 8;
const MAX_ID: usize = 1023;

/// A passkey made by [`verify_registration`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewPasskey {
    pub id: Vec<u8>,
    /// Uncompressed P-256 point (`04 || x || y`).
    pub key: [u8; 65],
    pub sign_count: u32,
}

/// What a registration or assertion is checked against.
pub struct Expected<'a> {
    pub challenge: &'a [u8; 32],
    /// This PC's `ts.net` name.
    pub rp_id: &'a str,
    /// `https://<rp_id>:<port>`, as the page's origin.
    pub origin: &'a str,
}

/// Checks `navigator.credentials.create()`'s answer and returns the new passkey.
pub fn verify_registration(
    client_data: &[u8],
    attestation: &[u8],
    want: &Expected,
) -> Result<NewPasskey, &'static str> {
    check_client_data(client_data, "webauthn.create", want)?;
    let (object, _) = decode(attestation)?;
    let Cbor::Map(fields) = object else {
        return Err("attestation is not a map");
    };
    let Some(Cbor::Bytes(auth)) = lookup(&fields, &Cbor::Text("authData".into())) else {
        return Err("no authenticator data");
    };
    let data = parse_auth_data(auth)?;
    check_auth_data(&data, want)?;
    let (id, key) = data.credential.ok_or("no credential in the answer")?;
    Ok(NewPasskey {
        id,
        key,
        sign_count: data.sign_count,
    })
}

/// Checks `navigator.credentials.get()`'s answer against a stored key; returns the new sign count.
pub fn verify_assertion(
    client_data: &[u8],
    auth_data: &[u8],
    signature: &[u8],
    key: &[u8; 65],
    stored_count: u32,
    want: &Expected,
) -> Result<u32, &'static str> {
    check_client_data(client_data, "webauthn.get", want)?;
    let data = parse_auth_data(auth_data)?;
    check_auth_data(&data, want)?;
    let mut signed = auth_data.to_vec();
    signed.extend_from_slice(&sha256(client_data));
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, key)
        .verify(&signed, signature)
        .map_err(|_| "the signature does not match")?;
    // Authenticators that count must count up; a step back means a copied key. Synced passkeys send 0.
    if (data.sign_count != 0 || stored_count != 0) && data.sign_count <= stored_count {
        return Err("the sign counter went back");
    }
    Ok(data.sign_count)
}

fn check_client_data(json: &[u8], kind: &str, want: &Expected) -> Result<(), &'static str> {
    let v: Value = serde_json::from_slice(json).map_err(|_| "client data is not JSON")?;
    if v.get("type").and_then(Value::as_str) != Some(kind) {
        return Err("wrong client data type");
    }
    let challenge = URL_SAFE_NO_PAD.encode(want.challenge);
    if v.get("challenge").and_then(Value::as_str) != Some(challenge.as_str()) {
        return Err("wrong challenge");
    }
    if v.get("origin").and_then(Value::as_str) != Some(want.origin) {
        return Err("wrong origin");
    }
    if v.get("crossOrigin").and_then(Value::as_bool) == Some(true) {
        return Err("cross-origin call");
    }
    Ok(())
}

struct AuthData {
    rp_id_hash: [u8; 32],
    flags: u8,
    sign_count: u32,
    credential: Option<(Vec<u8>, [u8; 65])>,
}

fn check_auth_data(data: &AuthData, want: &Expected) -> Result<(), &'static str> {
    if data.rp_id_hash != sha256(want.rp_id.as_bytes()) {
        return Err("passkey of another site");
    }
    if data.flags & FLAG_USER_PRESENT == 0 || data.flags & FLAG_USER_VERIFIED == 0 {
        return Err("the user was not verified");
    }
    Ok(())
}

/// `rpIdHash (32) | flags (1) | signCount (4) | [aaguid (16) | idLen (2) | id | COSE key]`.
fn parse_auth_data(d: &[u8]) -> Result<AuthData, &'static str> {
    if d.len() < 37 {
        return Err("authenticator data too short");
    }
    let mut rp_id_hash = [0u8; 32];
    rp_id_hash.copy_from_slice(&d[..32]);
    let flags = d[32];
    let sign_count = u32::from_be_bytes([d[33], d[34], d[35], d[36]]);
    let credential = if flags & FLAG_ATTESTED != 0 {
        let rest = &d[37..];
        if rest.len() < 18 {
            return Err("credential data too short");
        }
        let len = usize::from(u16::from_be_bytes([rest[16], rest[17]]));
        if len == 0 || len > MAX_ID || rest.len() < 18 + len {
            return Err("bad credential id");
        }
        let id = rest[18..18 + len].to_vec();
        let (cose, _) = decode(&rest[18 + len..])?;
        Some((id, cose_es256(&cose)?))
    } else {
        None
    };
    Ok(AuthData {
        rp_id_hash,
        flags,
        sign_count,
        credential,
    })
}

/// A COSE EC2 P-256 key for ES256: `{1: 2, 3: -7, -1: 1, -2: x, -3: y}`.
fn cose_es256(key: &Cbor) -> Result<[u8; 65], &'static str> {
    let Cbor::Map(m) = key else {
        return Err("key is not a map");
    };
    let int = |k: i64| lookup(m, &Cbor::Int(k));
    if int(1) != Some(&Cbor::Int(2))
        || int(3) != Some(&Cbor::Int(-7))
        || int(-1) != Some(&Cbor::Int(1))
    {
        return Err("only ES256 (P-256) passkeys are supported");
    }
    let (Some(Cbor::Bytes(x)), Some(Cbor::Bytes(y))) = (int(-2), int(-3)) else {
        return Err("key without coordinates");
    };
    if x.len() != 32 || y.len() != 32 {
        return Err("bad key coordinates");
    }
    let mut out = [0u8; 65];
    out[0] = 0x04;
    out[1..33].copy_from_slice(x);
    out[33..].copy_from_slice(y);
    Ok(out)
}

#[derive(Debug, PartialEq)]
enum Cbor {
    Int(i64),
    Bytes(Vec<u8>),
    Text(String),
    Array(Vec<Cbor>),
    Map(Vec<(Cbor, Cbor)>),
    /// false, true, null and other simple values.
    Simple(u8),
}

fn lookup<'a>(map: &'a [(Cbor, Cbor)], key: &Cbor) -> Option<&'a Cbor> {
    map.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

/// One CBOR item from the start of `data` and the bytes it used. Tags, floats and indefinite lengths are refused.
fn decode(data: &[u8]) -> Result<(Cbor, usize), &'static str> {
    let mut r = Reader { data, pos: 0 };
    let item = r.item(0)?;
    Ok((item, r.pos))
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: u64) -> Result<&'a [u8], &'static str> {
        let n = usize::try_from(n).map_err(|_| "CBOR length too large")?;
        let end = self.pos.checked_add(n).ok_or("CBOR length too large")?;
        let slice = self.data.get(self.pos..end).ok_or("CBOR ends early")?;
        self.pos = end;
        Ok(slice)
    }

    fn uint(&mut self, n: u64) -> Result<u64, &'static str> {
        let bytes = self.take(n)?;
        Ok(bytes.iter().fold(0u64, |acc, b| (acc << 8) | u64::from(*b)))
    }

    fn item(&mut self, depth: u8) -> Result<Cbor, &'static str> {
        if depth > MAX_DEPTH {
            return Err("CBOR nested too deep");
        }
        let head = self.take(1)?[0];
        let (major, info) = (head >> 5, head & 0x1f);
        let arg = match info {
            0..=23 => u64::from(info),
            24 => self.uint(1)?,
            25 => self.uint(2)?,
            26 => self.uint(4)?,
            27 => self.uint(8)?,
            _ => return Err("unsupported CBOR"),
        };
        let int = || i64::try_from(arg).map_err(|_| "CBOR integer too large");
        // Each item takes at least one byte, so a count beyond what is left is a lie.
        let count = || {
            let n = usize::try_from(arg).map_err(|_| "CBOR length too large")?;
            if n > self.data.len() - self.pos {
                return Err("CBOR ends early");
            }
            Ok(n)
        };
        Ok(match major {
            0 => Cbor::Int(int()?),
            1 => Cbor::Int(-1 - int()?),
            2 => Cbor::Bytes(self.take(arg)?.to_vec()),
            3 => Cbor::Text(
                String::from_utf8(self.take(arg)?.to_vec()).map_err(|_| "CBOR text not UTF-8")?,
            ),
            4 => {
                let n = count()?;
                let mut items = Vec::with_capacity(n);
                for _ in 0..n {
                    items.push(self.item(depth + 1)?);
                }
                Cbor::Array(items)
            }
            5 => {
                let n = count()?;
                let mut pairs = Vec::with_capacity(n);
                for _ in 0..n {
                    let k = self.item(depth + 1)?;
                    let v = self.item(depth + 1)?;
                    pairs.push((k, v));
                }
                Cbor::Map(pairs)
            }
            7 if info < 24 => Cbor::Simple(info),
            _ => return Err("unsupported CBOR"),
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use ring::rand::SystemRandom;
    use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair as _};

    /// A software authenticator for tests: one P-256 key, a counter, and the answers a browser would send.
    pub struct FakeAuthenticator {
        pair: EcdsaKeyPair,
        rng: SystemRandom,
        pub id: Vec<u8>,
        pub count: u32,
        pub flags: u8,
    }

    impl FakeAuthenticator {
        pub fn new() -> Self {
            let rng = SystemRandom::new();
            let pkcs8 =
                EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
            let pair =
                EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng)
                    .unwrap();
            Self {
                pair,
                rng,
                id: vec![7; 16],
                count: 0,
                flags: FLAG_USER_PRESENT | FLAG_USER_VERIFIED,
            }
        }

        pub fn client_data(kind: &str, challenge: &[u8], origin: &str) -> Vec<u8> {
            serde_json::json!({
                "type": kind,
                "challenge": URL_SAFE_NO_PAD.encode(challenge),
                "origin": origin,
                "crossOrigin": false,
            })
            .to_string()
            .into_bytes()
        }

        fn auth_data(&self, rp_id: &str, attested: bool) -> Vec<u8> {
            let mut d = sha256(rp_id.as_bytes()).to_vec();
            d.push(self.flags | if attested { FLAG_ATTESTED } else { 0 });
            d.extend_from_slice(&self.count.to_be_bytes());
            if attested {
                let point = self.pair.public_key().as_ref();
                d.extend_from_slice(&[0u8; 16]);
                d.extend_from_slice(&(self.id.len() as u16).to_be_bytes());
                d.extend_from_slice(&self.id);
                // {1: 2, 3: -7, -1: 1, -2: x, -3: y}
                d.extend_from_slice(&[0xa5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 0x20]);
                d.extend_from_slice(&point[1..33]);
                d.extend_from_slice(&[0x22, 0x58, 0x20]);
                d.extend_from_slice(&point[33..65]);
            }
            d
        }

        /// `attestationObject` for `{"fmt": "none", "attStmt": {}, "authData": …}`.
        pub fn attestation(&self, rp_id: &str) -> Vec<u8> {
            let auth = self.auth_data(rp_id, true);
            let mut o = vec![0xa3, 0x63];
            o.extend_from_slice(b"fmt");
            o.push(0x64);
            o.extend_from_slice(b"none");
            o.push(0x67);
            o.extend_from_slice(b"attStmt");
            o.push(0xa0);
            o.push(0x68);
            o.extend_from_slice(b"authData");
            o.push(0x59);
            o.extend_from_slice(&(auth.len() as u16).to_be_bytes());
            o.extend_from_slice(&auth);
            o
        }

        /// (authenticatorData, signature) for an assertion over `client_data`.
        pub fn assert(&mut self, rp_id: &str, client_data: &[u8]) -> (Vec<u8>, Vec<u8>) {
            let auth = self.auth_data(rp_id, false);
            let mut signed = auth.clone();
            signed.extend_from_slice(&sha256(client_data));
            let sig = self.pair.sign(&self.rng, &signed).unwrap();
            (auth, sig.as_ref().to_vec())
        }
    }

    const RP: &str = "pc.tail0000.ts.net";
    const ORIGIN: &str = "https://pc.tail0000.ts.net:7317";

    fn want(challenge: &[u8; 32]) -> Expected<'_> {
        Expected {
            challenge,
            rp_id: RP,
            origin: ORIGIN,
        }
    }

    fn registered(fake: &FakeAuthenticator) -> NewPasskey {
        let c = [1u8; 32];
        let cd = FakeAuthenticator::client_data("webauthn.create", &c, ORIGIN);
        verify_registration(&cd, &fake.attestation(RP), &want(&c)).unwrap()
    }

    #[test]
    fn register_then_assert() {
        let mut fake = FakeAuthenticator::new();
        let key = registered(&fake);
        assert_eq!(key.id, fake.id);
        let c = [2u8; 32];
        let cd = FakeAuthenticator::client_data("webauthn.get", &c, ORIGIN);
        let (auth, sig) = fake.assert(RP, &cd);
        assert_eq!(
            verify_assertion(&cd, &auth, &sig, &key.key, 0, &want(&c)),
            Ok(0)
        );
    }

    #[test]
    fn registration_checks() {
        let fake = FakeAuthenticator::new();
        let c = [1u8; 32];
        let att = fake.attestation(RP);
        let check = |cd: &[u8], att: &[u8]| verify_registration(cd, att, &want(&c)).err();
        let cd =
            |kind: &str, ch: &[u8], origin: &str| FakeAuthenticator::client_data(kind, ch, origin);
        assert_eq!(
            check(&cd("webauthn.get", &c, ORIGIN), &att),
            Some("wrong client data type")
        );
        assert_eq!(
            check(&cd("webauthn.create", &[9; 32], ORIGIN), &att),
            Some("wrong challenge")
        );
        assert_eq!(
            check(&cd("webauthn.create", &c, "https://evil.example"), &att),
            Some("wrong origin")
        );
        let good = cd("webauthn.create", &c, ORIGIN);
        assert_eq!(
            check(&good, &fake.attestation("evil.example")),
            Some("passkey of another site")
        );
        let mut unverified = FakeAuthenticator::new();
        unverified.flags = FLAG_USER_PRESENT;
        assert_eq!(
            check(&good, &unverified.attestation(RP)),
            Some("the user was not verified")
        );
        // Cut anywhere, the answer is refused without a panic.
        for n in 0..att.len() {
            assert!(check(&good, &att[..n]).is_some(), "{n}");
        }
    }

    #[test]
    fn assertion_checks() {
        let mut fake = FakeAuthenticator::new();
        let key = registered(&fake);
        let c = [2u8; 32];
        let cd = FakeAuthenticator::client_data("webauthn.get", &c, ORIGIN);
        let (auth, sig) = fake.assert(RP, &cd);
        let check = |cd: &[u8], auth: &[u8], sig: &[u8], key: &[u8; 65], count: u32| {
            verify_assertion(cd, auth, sig, key, count, &want(&c)).err()
        };
        // Another key, a changed byte, other client data.
        let other = registered(&FakeAuthenticator::new());
        assert_eq!(
            check(&cd, &auth, &sig, &other.key, 0),
            Some("the signature does not match")
        );
        let mut bad = sig.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert!(check(&cd, &auth, &bad, &key.key, 0).is_some());
        let replay = FakeAuthenticator::client_data("webauthn.get", &[3; 32], ORIGIN);
        assert_eq!(
            check(&replay, &auth, &sig, &key.key, 0),
            Some("wrong challenge")
        );
        // Counters must rise once in use.
        fake.count = 5;
        let (auth5, sig5) = fake.assert(RP, &cd);
        assert_eq!(check(&cd, &auth5, &sig5, &key.key, 4), None);
        assert_eq!(
            check(&cd, &auth5, &sig5, &key.key, 5),
            Some("the sign counter went back")
        );
    }

    #[test]
    fn cbor_reader_refuses_lies() {
        assert_eq!(decode(&[0x18, 0x64]), Ok((Cbor::Int(100), 2)));
        assert_eq!(decode(&[0x38, 0x63]), Ok((Cbor::Int(-100), 2)));
        // An array claiming 2^32 items in a 5-byte input.
        assert!(decode(&[0x9a, 0xff, 0xff, 0xff, 0xff]).is_err());
        assert!(decode(&[0x5b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]).is_err());
        assert!(decode(&[0x9f]).is_err(), "indefinite length");
        assert!(decode(&[0xc0, 0x01]).is_err(), "tag");
        assert!(decode(&[0x81; 64]).is_err(), "too deep");
    }
}
