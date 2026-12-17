//! Pairing: both ends agree on a secret that is never sent, and show a short code made from it.
//! The tablet commits to its key before it sees the PC's, so someone in the middle can't search
//! for a pair of keys that shows the same code on both screens.

use ring::rand::{SecureRandom, SystemRandom};
use ring::{agreement, digest, hkdf, hmac};

/// What the tablet broadcasts to find PCs, and how a reply starts (the PC's name follows).
pub const DISCOVER: &[u8] = b"STARPANEL?1";
pub const HERE: &[u8] = b"STARPANEL!1";

pub struct Ephemeral(agreement::EphemeralPrivateKey);

/// The long-lived secret of one tablet and one PC.
pub struct Secret(pub [u8; 32]);

/// Random bytes from the system.
pub fn random<const N: usize>() -> [u8; N] {
    let mut out = [0; N];
    // without randomness there is nothing safe to do
    SystemRandom::new().fill(&mut out).expect("system randomness");
    out
}

impl Ephemeral {
    #[allow(clippy::new_without_default)]
    pub fn new() -> (Self, [u8; 32]) {
        let rng = SystemRandom::new();
        let private = agreement::EphemeralPrivateKey::generate(&agreement::X25519, &rng).expect("system randomness");
        let mut public = [0; 32];
        public.copy_from_slice(private.compute_public_key().expect("x25519 public key").as_ref());
        (Ephemeral(private), public)
    }

    pub fn agree(self, peer: &[u8; 32]) -> Option<Secret> {
        let peer = agreement::UnparsedPublicKey::new(&agreement::X25519, peer);
        agreement::agree_ephemeral(self.0, &peer, |shared| {
            let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, b"star-panel-mfd v1").extract(shared);
            let mut out = [0; 32];
            prk.expand(&[b"pairing"], hkdf::HKDF_SHA256).and_then(|k| k.fill(&mut out)).expect("32 bytes of hkdf");
            Secret(out)
        })
        .ok()
    }
}

fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    let mut ctx = digest::Context::new(&digest::SHA256);
    parts.iter().for_each(|p| ctx.update(p));
    let mut out = [0; 32];
    out.copy_from_slice(ctx.finish().as_ref());
    out
}

pub fn commit(public: &[u8; 32]) -> [u8; 32] {
    sha256(&[public])
}

/// The four digits both screens show.
pub fn check_code(s: &Secret, tablet_pub: &[u8; 32], pc_pub: &[u8; 32]) -> String {
    let h = sha256(&[&s.0, tablet_pub, pc_pub]);
    format!("{:04}", u32::from_be_bytes([h[0], h[1], h[2], h[3]]) % 10_000)
}

pub fn mac(s: &Secret, nonce: &[u8; 32]) -> [u8; 32] {
    let mut out = [0; 32];
    out.copy_from_slice(hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, &s.0), nonce).as_ref());
    out
}

pub fn verify(s: &Secret, nonce: &[u8; 32], tag: &[u8; 32]) -> bool {
    hmac::verify(&hmac::Key::new(hmac::HMAC_SHA256, &s.0), nonce, tag).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_sides_get_the_same_code_and_secret() {
        let (t, tp) = Ephemeral::new();
        let (p, pp) = Ephemeral::new();
        let (a, b) = (t.agree(&pp).unwrap(), p.agree(&tp).unwrap());
        assert_eq!(a.0, b.0);
        let code = check_code(&a, &tp, &pp);
        assert_eq!(code, check_code(&b, &tp, &pp));
        assert!(code.len() == 4 && code.chars().all(|c| c.is_ascii_digit()), "{code}");
    }

    #[test]
    fn a_substituted_key_changes_the_secret() {
        let (t, tp) = Ephemeral::new();
        let (_, pp) = Ephemeral::new();
        let (other, other_pub) = Ephemeral::new();
        let with_pc = t.agree(&pp).unwrap();
        let with_attacker = other.agree(&tp).unwrap();
        assert_ne!(with_pc.0, with_attacker.0);
        assert_ne!(commit(&tp), commit(&other_pub));
    }

    #[test]
    fn mac_verifies_only_with_the_same_secret_and_nonce() {
        let s = Secret([1; 32]);
        let tag = mac(&s, &[2; 32]);
        assert!(verify(&s, &[2; 32], &tag));
        assert!(!verify(&s, &[3; 32], &tag));
        assert!(!verify(&Secret([9; 32]), &[2; 32], &tag));
    }
}
