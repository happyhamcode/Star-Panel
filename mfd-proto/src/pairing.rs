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

/// One signed-in connection. Its key comes from the shared secret and both ends' nonces, so a
/// proof or a message from one connection is no use on another.
pub struct Session {
    key: hmac::Key,
    count: u64,
}

const TAG: usize = 32;

impl Session {
    pub fn new(secret: &Secret, pc_nonce: &[u8; 32], tablet_nonce: &[u8; 32]) -> Session {
        let shared = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, &secret.0), &[&b"session"[..], pc_nonce, tablet_nonce].concat());
        Session { key: hmac::Key::new(hmac::HMAC_SHA256, shared.as_ref()), count: 0 }
    }

    fn tag(&self, parts: &[&[u8]]) -> [u8; TAG] {
        let mut ctx = hmac::Context::with_key(&self.key);
        parts.iter().for_each(|p| ctx.update(p));
        let mut out = [0; TAG];
        out.copy_from_slice(ctx.sign().as_ref());
        out
    }

    /// What the PC shows first: it knows the secret too.
    pub fn pc_proof(&self) -> [u8; 32] {
        self.tag(&[b"pc"])
    }

    pub fn tablet_proof(&self) -> [u8; 32] {
        self.tag(&[b"tablet"])
    }

    pub fn pc_proved(&self, proof: &[u8; 32]) -> bool {
        hmac::verify(&self.key, b"pc", proof).is_ok()
    }

    pub fn tablet_proved(&self, proof: &[u8; 32]) -> bool {
        hmac::verify(&self.key, b"tablet", proof).is_ok()
    }

    /// A message from the tablet, stamped with its place in line.
    pub fn seal(&mut self, mut message: Vec<u8>) -> Vec<u8> {
        let tag = self.tag(&[b"message", &self.count.to_le_bytes(), &message]);
        self.count += 1;
        message.extend_from_slice(&tag);
        message
    }

    /// The message inside, if it is genuine and the next in line.
    pub fn open<'a>(&mut self, frame: &'a [u8]) -> Option<&'a [u8]> {
        let (message, tag) = frame.split_at(frame.len().checked_sub(TAG)?);
        hmac::verify(&self.key, &[&b"message"[..], &self.count.to_le_bytes(), message].concat(), tag).ok()?;
        self.count += 1;
        Some(message)
    }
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

    fn session(secret: u8, pc: u8, tablet: u8) -> Session {
        Session::new(&Secret([secret; 32]), &[pc; 32], &[tablet; 32])
    }

    #[test]
    fn a_proof_holds_only_for_its_secret_nonces_and_side() {
        let s = session(1, 2, 3);
        assert!(s.pc_proved(&s.pc_proof()) && s.tablet_proved(&s.tablet_proof()));
        assert!(!s.pc_proved(&s.tablet_proof()) && !s.tablet_proved(&s.pc_proof()));
        for other in [session(9, 2, 3), session(1, 9, 3), session(1, 2, 9)] {
            assert!(!other.pc_proved(&s.pc_proof()) && !other.tablet_proved(&s.tablet_proof()));
        }
    }

    #[test]
    fn sealed_messages_open_once_in_order_and_unaltered() {
        let (mut from, mut to) = (session(1, 2, 3), session(1, 2, 3));
        let (a, b) = (from.seal(b"down".to_vec()), from.seal(b"up".to_vec()));
        assert_eq!(to.open(&b), None, "out of order");
        assert_eq!(to.open(&a), Some(&b"down"[..]));
        assert_eq!(to.open(&a), None, "replayed");
        let mut altered = b.clone();
        altered[0] ^= 1;
        assert_eq!(to.open(&altered), None);
        assert_eq!(to.open(b"short"), None);
        assert_eq!(session(9, 2, 3).open(&a), None, "another secret");
        assert_eq!(to.open(&b), Some(&b"up"[..]));
    }
}
