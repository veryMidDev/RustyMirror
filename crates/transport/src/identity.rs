//! Self-signed host identity generation and certificate fingerprinting.
//!
//! The host generates one identity per run (personal MVP; no secrets are
//! stored in the repo). The client receives the 32-byte SHA-256 fingerprint
//! out of band — in the personal ADB MVP the owner copies the hex string
//! printed by the host into the client launch/pairing step (see the Phase 3
//! pairing decision in `TODO.md`).

use std::fmt;

use quinn::rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use sha2::{Digest, Sha256};

/// 32-byte SHA-256 fingerprint of the host certificate DER.
pub type Fingerprint = [u8; 32];

/// A freshly generated host TLS identity.
#[derive(Debug)]
pub struct Identity {
    /// Self-signed end-entity certificate (DER).
    pub cert_der: CertificateDer<'static>,
    /// PKCS#8 private key (DER).
    pub key_der: PrivateKeyDer<'static>,
    /// SHA-256 fingerprint of `cert_der`.
    pub fingerprint: Fingerprint,
}

impl Clone for Identity {
    fn clone(&self) -> Self {
        Self {
            cert_der: self.cert_der.clone(),
            key_der: self.key_der.clone_key(),
            fingerprint: self.fingerprint,
        }
    }
}

impl Identity {
    /// SHA-256 fingerprint of this identity's certificate.
    pub fn fingerprint(&self) -> Fingerprint {
        self.fingerprint
    }
}

/// Compute the SHA-256 fingerprint of a DER certificate.
pub fn identity_fingerprint(cert: &CertificateDer<'_>) -> Fingerprint {
    let digest = Sha256::digest(cert.as_ref());
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

/// Generate a new self-signed identity valid for the given DNS names/IPs.
pub fn generate_identity() -> Result<Identity, String> {
    let names = vec!["rustymirror".to_string(), "localhost".to_string()];
    let certified = rcgen::generate_simple_self_signed(names)
        .map_err(|e| format!("generate self-signed cert: {e}"))?;
    let cert_der = certified.cert.der().clone();
    let key_bytes = certified.signing_key.serialize_der();
    let fingerprint = identity_fingerprint(&cert_der);
    let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_bytes));
    Ok(Identity {
        cert_der,
        key_der,
        fingerprint,
    })
}

/// Format an identity as a self-contained text blob (cert + PKCS#8 key,
/// hex) so the host can keep the same pinned fingerprint across restarts.
/// Keep the blob private: it contains the TLS private key.
pub fn encode_identity(identity: &Identity) -> String {
    format!(
        "rustymirror-identity-v1\ncert={}\nkey={}\n",
        hex_encode(identity.cert_der.as_ref()),
        hex_encode(identity.key_der.secret_der()),
    )
}

/// Parse an identity blob produced by [`encode_identity`].
pub fn decode_identity(text: &str) -> Result<Identity, String> {
    let mut lines = text.lines();
    match lines.next() {
        Some("rustymirror-identity-v1") => {}
        _ => return Err("identity file: missing rustymirror-identity-v1 header".into()),
    }
    let cert_hex = lines
        .next()
        .and_then(|l| l.strip_prefix("cert="))
        .ok_or_else(|| "identity file: missing cert= line".to_string())?;
    let key_hex = lines
        .next()
        .and_then(|l| l.strip_prefix("key="))
        .ok_or_else(|| "identity file: missing key= line".to_string())?;
    if lines.any(|l| !l.trim().is_empty()) {
        return Err("identity file: unexpected trailing data".into());
    }
    let cert_bytes = decode_hex(cert_hex).map_err(|e| format!("identity cert: {e}"))?;
    let key_bytes = decode_hex(key_hex).map_err(|e| format!("identity key: {e}"))?;
    if cert_bytes.is_empty() || key_bytes.is_empty() {
        return Err("identity file: empty cert or key".into());
    }
    let cert_der = CertificateDer::from(cert_bytes);
    let fingerprint = identity_fingerprint(&cert_der);
    let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_bytes));
    Ok(Identity {
        cert_der,
        key_der,
        fingerprint,
    })
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn decode_hex(text: &str) -> Result<Vec<u8>, String> {
    if !text.len().is_multiple_of(2) {
        return Err("odd-length hex".into());
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.as_chunks::<2>().0 {
        let nib = |c: u8| -> Result<u8, String> {
            match c {
                b'0'..=b'9' => Ok(c - b'0'),
                b'a'..=b'f' => Ok(c - b'a' + 10),
                b'A'..=b'F' => Ok(c - b'A' + 10),
                _ => Err(format!("invalid hex character {:?}", c as char)),
            }
        };
        out.push((nib(pair[0])? << 4) | nib(pair[1])?);
    }
    Ok(out)
}

impl fmt::Display for FingerprintHex<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for b in self.0 {
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}

/// Wrapper for lowercase hex formatting of a fingerprint.
pub struct FingerprintHex<'a>(pub &'a Fingerprint);

/// Format a fingerprint as lowercase hex (64 chars).
pub fn fingerprint_hex(fp: &Fingerprint) -> String {
    fp.iter().map(|b| format!("{b:02x}")).collect()
}

/// Parse a 64-char hex fingerprint (whitespace/colons allowed).
pub fn parse_fingerprint_hex(text: &str) -> Result<Fingerprint, String> {
    let clean: String = text
        .chars()
        .filter(|c| !c.is_whitespace() && *c != ':' && *c != '-')
        .collect();
    if clean.len() != 64 {
        return Err(format!(
            "fingerprint must be 64 hex chars, got {}",
            clean.len()
        ));
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        let hi = clean.as_bytes()[i * 2];
        let lo = clean.as_bytes()[i * 2 + 1];
        let val = |c: u8| -> Result<u8, String> {
            match c {
                b'0'..=b'9' => Ok(c - b'0'),
                b'a'..=b'f' => Ok(c - b'a' + 10),
                b'A'..=b'F' => Ok(c - b'A' + 10),
                _ => Err(format!("invalid hex character {:?}", c as char)),
            }
        };
        *byte = (val(hi)? << 4) | val(lo)?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_fingerprint_matches_cert() {
        let id = generate_identity().unwrap();
        assert_eq!(id.fingerprint(), identity_fingerprint(&id.cert_der));
        assert_eq!(identity_fingerprint(&id.cert_der).len(), 32);
        // Two generated identities differ.
        let id2 = generate_identity().unwrap();
        assert_ne!(id.fingerprint(), id2.fingerprint());
    }

    #[test]
    fn identity_blob_round_trips_the_pinned_fingerprint() {
        let id = generate_identity().unwrap();
        let blob = encode_identity(&id);
        let back = decode_identity(&blob).unwrap();
        assert_eq!(back.fingerprint(), id.fingerprint());
        assert_eq!(back.cert_der.as_ref(), id.cert_der.as_ref());
        assert_eq!(back.key_der.secret_der(), id.key_der.secret_der());
        // The decoded identity still builds a valid TLS server config.
        let _ = crate::server_config(&back).unwrap();
        assert!(decode_identity(&blob.replace("v1", "v2")).is_err());
        assert!(decode_identity(&blob.replace("cert=", "cert=zz")).is_err());
        assert!(decode_identity("rustymirror-identity-v1\ncert=00\nkey=00\nextra").is_err());
    }

    #[test]
    fn hex_round_trip() {
        let id = generate_identity().unwrap();
        let hex = fingerprint_hex(&id.fingerprint());
        assert_eq!(hex.len(), 64);
        assert_eq!(parse_fingerprint_hex(&hex).unwrap(), id.fingerprint());
        // Colons and uppercase accepted.
        let spaced = hex
            .as_bytes()
            .chunks(2)
            .map(|c| std::str::from_utf8(c).unwrap().to_uppercase())
            .collect::<Vec<_>>()
            .join(":");
        assert_eq!(parse_fingerprint_hex(&spaced).unwrap(), id.fingerprint());
        assert!(parse_fingerprint_hex("abcd").is_err());
        assert!(parse_fingerprint_hex(&"zz".repeat(32)).is_err());
    }
}
