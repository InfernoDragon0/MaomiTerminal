//! HTTPS on Tailscale listeners, with the Let's Encrypt cert tailscaled holds for this PC's `*.ts.net` name.
//!
//! The cert and key come from `tailscale cert` through its output and stay in memory. tailscaled caches and renews
//! the cert, so the server only asks again every few hours and swaps in the new config without a restart.

use std::fmt;
use std::sync::Arc;

use rustls::ServerConfig;
use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};

/// Where the HTTPS cert comes from.
#[derive(Clone, Default)]
pub enum TlsSource {
    /// `tailscale cert` for the name in `tailscale status` (`CertDomains`). Without one, Tailscale is plain HTTP.
    #[default]
    Tailscale,
    /// Plain HTTP everywhere.
    Off,
    /// A fixed cert chain and key (PEM) for `domain`, for tests.
    Fixed { domain: String, pem: Vec<u8> },
}

impl fmt::Debug for TlsSource {
    // The PEM holds the private key: never printed.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Tailscale => f.write_str("Tailscale"),
            Self::Off => f.write_str("Off"),
            Self::Fixed { domain, .. } => write!(f, "Fixed {{ domain: {domain:?} }}"),
        }
    }
}

/// The served cert: the name phones open and the TLS config for it.
pub struct TlsCert {
    pub domain: String,
    pub config: Arc<ServerConfig>,
}

/// A TLS config from PEM text holding the cert chain and the private key. Repeated certs are dropped
/// (`tailscale cert` with both outputs on stdout writes the chain twice).
pub fn server_config(pem: &[u8]) -> Result<Arc<ServerConfig>, String> {
    let mut certs: Vec<CertificateDer<'static>> = Vec::new();
    for cert in CertificateDer::pem_slice_iter(pem) {
        let cert = cert.map_err(|_| "the certificate is not valid PEM".to_owned())?;
        if !certs.contains(&cert) {
            certs.push(cert);
        }
    }
    if certs.is_empty() {
        return Err("no certificate in the answer".into());
    }
    let key = PrivateKeyDer::from_pem_slice(pem)
        .map_err(|_| "no private key in the answer".to_owned())?;
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|err| err.to_string())?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|err| format!("the certificate and key do not fit: {err}"))?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

/// True for a DNS name made of lowercase labels (`a-z`, `0-9`, `-`), as in `name.tailnet.ts.net`.
pub fn is_dns_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 253
        && s.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dns_names() {
        assert!(is_dns_name("infernopc.tail5a3c46.ts.net"));
        assert!(!is_dns_name("Infernopc.ts.net"));
        assert!(!is_dns_name("a..b"));
        assert!(!is_dns_name("-a.b"));
        assert!(!is_dns_name("a b.net"));
        assert!(!is_dns_name(""));
    }

    #[test]
    fn config_needs_a_cert_and_its_key() {
        let cert = rcgen::generate_simple_self_signed(vec!["pc.tail.ts.net".into()]).unwrap();
        let chain = cert.cert.pem();
        let key = cert.key_pair.serialize_pem();
        // Chain twice, as `tailscale cert` writes it: still fine.
        let pem = format!("{chain}{chain}{key}");
        assert!(server_config(pem.as_bytes()).is_ok());
        assert!(server_config(chain.as_bytes()).is_err());
        assert!(server_config(key.as_bytes()).is_err());
        let other = rcgen::generate_simple_self_signed(vec!["x".into()]).unwrap();
        let mismatched = format!("{chain}{}", other.key_pair.serialize_pem());
        assert!(server_config(mismatched.as_bytes()).is_err());
    }
}
