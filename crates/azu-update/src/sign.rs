//! Ed25519 signatures over the exact bytes of the update list.
//!
//! The signature file is one line: `azu-update-sig/1 <key id> <128 hex digits>`.
//! Programs carry the public keys below; the private key stays offline with the
//! publisher (never in git). A key id lets a new key be added before an old one
//! is retired.

use ed25519_dalek::{Signature, VerifyingKey};

/// Key id and public key (64 hex digits) of every key a release may be signed with.
pub const PUBLIC_KEYS: &[(&str, &str)] = &[
    // KEYS-BEGIN
    // 2026-12-25 產生；私鑰離線保存在發版的電腦上（另有備份），不在 git 裡。
    ("azu-2026-12", "cd0c42bfe10f37c468cf0709d45572d9a5427f50052afefc52b0f9f15c288f38"),
    // KEYS-END
];

const SIG_TAG: &str = "azu-update-sig/1";

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex<const N: usize>(s: &str) -> Option<[u8; N]> {
    let s = s.trim();
    if s.len() != N * 2 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; N];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

fn valid_key_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 40 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// `(key id, signature)` from the signature file, or None if it is not one.
pub fn parse_signature(text: &str) -> Option<(String, [u8; 64])> {
    let mut parts = text.trim().split(' ');
    let (tag, id, sig) = (parts.next()?, parts.next()?, parts.next()?);
    if tag != SIG_TAG || parts.next().is_some() || !valid_key_id(id) {
        return None;
    }
    Some((id.to_string(), unhex::<64>(sig)?))
}

/// The built-in keys, plus extra ones only where the `test-keys` feature allows it.
pub fn trusted_keys(extra: &[(String, [u8; 32])]) -> Vec<(String, [u8; 32])> {
    let mut keys: Vec<(String, [u8; 32])> = PUBLIC_KEYS
        .iter()
        .filter_map(|(id, k)| Some((id.to_string(), unhex::<32>(k)?)))
        .collect();
    if cfg!(feature = "test-keys") {
        keys.extend(extra.iter().cloned());
    }
    keys
}

/// True only when the signature names a trusted key and matches these exact bytes.
pub fn verify(bytes: &[u8], signature_file: &str, keys: &[(String, [u8; 32])]) -> bool {
    let Some((id, sig)) = parse_signature(signature_file) else { return false };
    let Some((_, key)) = keys.iter().find(|(k, _)| *k == id) else { return false };
    let Ok(key) = VerifyingKey::from_bytes(key) else { return false };
    key.verify_strict(bytes, &Signature::from_bytes(&sig)).is_ok()
}

#[cfg(feature = "sign")]
pub mod signing {
    //! For the release tool only.
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    const KEY_TAG: &str = "azu-update-private-key/1";

    pub fn public_key(seed: &[u8; 32]) -> [u8; 32] {
        SigningKey::from_bytes(seed).verifying_key().to_bytes()
    }

    pub fn sign(seed: &[u8; 32], key_id: &str, bytes: &[u8]) -> String {
        let sig = SigningKey::from_bytes(seed).sign(bytes);
        format!("{SIG_TAG} {key_id} {}\n", hex(&sig.to_bytes()))
    }

    pub fn private_key_file(seed: &[u8; 32], key_id: &str) -> String {
        format!("{KEY_TAG} {key_id} {}\n", hex(seed))
    }

    pub fn parse_private_key_file(text: &str) -> Option<(String, [u8; 32])> {
        let mut parts = text.trim().split(' ');
        let (tag, id, seed) = (parts.next()?, parts.next()?, parts.next()?);
        if tag != KEY_TAG || parts.next().is_some() || !valid_key_id(id) {
            return None;
        }
        Some((id.to_string(), unhex::<32>(seed)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    fn key(n: u8) -> ([u8; 32], (String, [u8; 32])) {
        let seed = [n; 32];
        let public = SigningKey::from_bytes(&seed).verifying_key().to_bytes();
        (seed, (format!("test-{n}"), public))
    }

    fn sig_file(seed: &[u8; 32], id: &str, bytes: &[u8]) -> String {
        format!("{SIG_TAG} {id} {}\n", hex(&SigningKey::from_bytes(seed).sign(bytes).to_bytes()))
    }

    #[test]
    fn a_good_signature_passes() {
        let (seed, k) = key(7);
        let body = br#"{"app":"AzuMeow"}"#;
        assert!(verify(body, &sig_file(&seed, &k.0, body), &[k]));
    }

    #[test]
    fn changed_bytes_wrong_key_or_unknown_id_fail() {
        let (seed, k) = key(7);
        let (other_seed, other) = key(9);
        let body = br#"{"app":"AzuMeow","version":"1.0"}"#;
        let good = sig_file(&seed, &k.0, body);
        assert!(!verify(br#"{"app":"AzuMeow","version":"9.0"}"#, &good, std::slice::from_ref(&k)));
        // Signed by a key the program does not carry.
        assert!(!verify(body, &sig_file(&other_seed, &k.0, body), std::slice::from_ref(&k)));
        assert!(!verify(body, &sig_file(&other_seed, &other.0, body), std::slice::from_ref(&k)));
        assert!(!verify(body, "", std::slice::from_ref(&k)));
        assert!(!verify(body, &good.replace(SIG_TAG, "azu-update-sig/2"), std::slice::from_ref(&k)));
        assert!(!verify(body, &format!("{} extra", good.trim()), &[k]));
    }

    #[test]
    fn every_built_in_key_is_a_real_key() {
        assert!(!PUBLIC_KEYS.is_empty(), "a program must carry at least one key");
        for (id, hex) in PUBLIC_KEYS {
            assert!(valid_key_id(id), "{id}");
            let k = unhex::<32>(hex).expect(id);
            assert!(VerifyingKey::from_bytes(&k).is_ok(), "{id}");
        }
        assert_eq!(trusted_keys(&[]).len(), PUBLIC_KEYS.len());
    }

    #[test]
    fn hex_round_trip_and_bad_hex() {
        let b = [0u8, 1, 0xab, 0xff];
        assert_eq!(unhex::<4>(&hex(&b)), Some(b));
        assert_eq!(unhex::<4>("0001abf"), None);
        assert_eq!(unhex::<4>("zz01abff"), None);
    }

    #[test]
    fn extra_keys_only_with_the_test_feature() {
        let (_, k) = key(3);
        let keys = trusted_keys(std::slice::from_ref(&k));
        assert_eq!(keys.contains(&k), cfg!(feature = "test-keys"));
    }
}
