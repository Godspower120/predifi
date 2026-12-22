//! Safe signing-key rotation for webhook subscriptions (#496).
//!
//! Supports an active signing key alongside a time-bounded previous key during
//! rotation windows so subscribers can verify signatures without downtime.

use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebhookSigningKey {
    pub key_id: String,
    pub secret: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebhookKeyRing {
    pub active: WebhookSigningKey,
    pub previous: Option<WebhookSigningKey>,
}

impl WebhookKeyRing {
    /// Sign `payload` with the active key, returning `(key_id, hex_signature)`.
    pub fn sign_payload(&self, timestamp: i64, payload: &[u8]) -> (String, String) {
        let sig = compute_hmac_sha256_hex(self.active.secret.as_bytes(), timestamp, payload);
        (self.active.key_id.clone(), sig)
    }

    /// Verify a webhook signature against the active key or (during rotation)
    /// the previous key using constant-time comparison.
    pub fn verify_payload(&self, timestamp: i64, payload: &[u8], signature_hex: &str) -> bool {
        let active_sig =
            compute_hmac_sha256_hex(self.active.secret.as_bytes(), timestamp, payload);
        if constant_time_eq(active_sig.as_bytes(), signature_hex.as_bytes()) {
            return true;
        }

        if let Some(prev) = &self.previous {
            let prev_sig = compute_hmac_sha256_hex(prev.secret.as_bytes(), timestamp, payload);
            if constant_time_eq(prev_sig.as_bytes(), signature_hex.as_bytes()) {
                return true;
            }
        }

        false
    }

    /// Promote a new signing key while retaining the old active key as `previous`.
    pub fn rotate(&self, next: WebhookSigningKey) -> Self {
        Self {
            active: next,
            previous: Some(self.active.clone()),
        }
    }
}

fn compute_hmac_sha256_hex(secret: &[u8], timestamp: i64, payload: &[u8]) -> String {
    const BLOCK_SIZE: usize = 64;
    let mut key_block = [0u8; BLOCK_SIZE];
    if secret.len() > BLOCK_SIZE {
        let hashed = Sha256::digest(secret);
        key_block[..32].copy_from_slice(&hashed);
    } else {
        key_block[..secret.len()].copy_from_slice(secret);
    }

    let mut ipad = [0x36u8; BLOCK_SIZE];
    let mut opad = [0x5cu8; BLOCK_SIZE];
    for i in 0..BLOCK_SIZE {
        ipad[i] ^= key_block[i];
        opad[i] ^= key_block[i];
    }

    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(timestamp.to_string().as_bytes());
    inner.update(b".");
    inner.update(payload);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    let mac = outer.finalize();

    mac.iter().map(|b| format!("{b:02x}")).collect()
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_previous_key_during_rotation_window() {
        let initial = WebhookKeyRing {
            active: WebhookSigningKey {
                key_id: "k1".into(),
                secret: "secret-one".into(),
            },
            previous: None,
        };

        let payload = br#"{"event":"market.settled"}"#;
        let ts = 1_700_000_000;
        let (kid1, sig1) = initial.sign_payload(ts, payload);
        assert_eq!(kid1, "k1");

        let rotated = initial.rotate(WebhookSigningKey {
            key_id: "k2".into(),
            secret: "secret-two".into(),
        });
        let (kid2, sig2) = rotated.sign_payload(ts, payload);
        assert_eq!(kid2, "k2");

        assert!(rotated.verify_payload(ts, payload, &sig1));
        assert!(rotated.verify_payload(ts, payload, &sig2));
        assert!(!rotated.verify_payload(ts, payload, "deadbeef"));
    }
}
