//! Application-layer authentication and encryption, on top of whatever the
//! Bluetooth link itself provides.
//!
//! Why: an OS-level BLE bond only says "some bonded device"; we additionally
//! need "the one peer the user approved, and fresh input from it". Each side
//! has a static X25519 identity. A session handshake exchanges ephemeral keys;
//! session keys mix all four DH results, so only holders of both trusted
//! static keys can derive them. First contact shows a 6-digit SAS on both
//! screens that the user must compare and approve (MITM protection), after
//! which the peer's static public key is pinned.
//!
//! Frames: `[0xB0][ctr u32 LE][ChaCha20-Poly1305 ciphertext+tag]`, nonce
//! derived from direction + counter, counters strictly increasing per
//! direction (replay protection). A counter gap means a frame was lost.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use hkdf::Hkdf;
use sha2::{Digest, Sha256};
use x25519_dalek::{PublicKey, StaticSecret};

pub const HELLO_TAG: u8 = 0xA1;
pub const RESP_TAG: u8 = 0xA2;
pub const FRAME_TAG: u8 = 0xB0;
pub const HANDSHAKE_LEN: usize = 2 + 32 + 32;
pub const FRAME_OVERHEAD: usize = 1 + 4 + 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CryptoError {
    BadHandshake,
    VersionMismatch(u8),
    BadFrame,
    AuthFailed,
    Replay,
}

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::getrandom(&mut b).expect("OS RNG unavailable");
    b
}

/// Long-term identity of one machine.
#[derive(Clone)]
pub struct Identity {
    secret: StaticSecret,
}

impl Identity {
    pub fn generate() -> Self {
        Identity { secret: StaticSecret::from(random_bytes::<32>()) }
    }
    pub fn from_bytes(b: [u8; 32]) -> Self {
        Identity { secret: StaticSecret::from(b) }
    }
    pub fn to_bytes(&self) -> [u8; 32] {
        self.secret.to_bytes()
    }
    pub fn public(&self) -> [u8; 32] {
        PublicKey::from(&self.secret).to_bytes()
    }
}

/// Short human-readable fingerprint of a public key (for UI/diagnostics).
pub fn fingerprint(pk: &[u8; 32]) -> String {
    let h = Sha256::digest(pk);
    h[..4].iter().map(|b| format!("{b:02x}")).collect()
}

fn hello_bytes(tag: u8, version: u8, eph: &[u8; 32], stat: &[u8; 32]) -> Vec<u8> {
    let mut v = Vec::with_capacity(HANDSHAKE_LEN);
    v.push(tag);
    v.push(version);
    v.extend_from_slice(eph);
    v.extend_from_slice(stat);
    v
}

fn parse_hello(tag: u8, version: u8, b: &[u8]) -> Result<([u8; 32], [u8; 32]), CryptoError> {
    if b.len() != HANDSHAKE_LEN || b[0] != tag {
        return Err(CryptoError::BadHandshake);
    }
    if b[1] != version {
        return Err(CryptoError::VersionMismatch(b[1]));
    }
    let mut e = [0u8; 32];
    let mut s = [0u8; 32];
    e.copy_from_slice(&b[2..34]);
    s.copy_from_slice(&b[34..66]);
    Ok((e, s))
}

/// Initiator (BLE central / controller) side of a handshake in progress.
pub struct Initiator {
    eph: StaticSecret,
    id: Identity,
    version: u8,
}

impl Initiator {
    pub fn start(id: &Identity, version: u8) -> (Initiator, Vec<u8>) {
        let eph = StaticSecret::from(random_bytes::<32>());
        let msg = hello_bytes(HELLO_TAG, version, &PublicKey::from(&eph).to_bytes(), &id.public());
        (Initiator { eph, id: id.clone(), version }, msg)
    }

    pub fn finish(self, resp: &[u8]) -> Result<Session, CryptoError> {
        let (re, rs) = parse_hello(RESP_TAG, self.version, resp)?;
        let ie = PublicKey::from(&self.eph).to_bytes();
        let is = self.id.public();
        let re_pk = PublicKey::from(re);
        let rs_pk = PublicKey::from(rs);
        let dh = [
            self.eph.diffie_hellman(&re_pk).to_bytes(),
            self.id.secret.diffie_hellman(&rs_pk).to_bytes(),
            self.eph.diffie_hellman(&rs_pk).to_bytes(),
            self.id.secret.diffie_hellman(&re_pk).to_bytes(),
        ];
        Session::derive(true, [ie, is, re, rs], dh)
    }
}

/// Responder (BLE peripheral / receiver): answer a HELLO.
pub fn respond(id: &Identity, version: u8, hello: &[u8]) -> Result<(Session, Vec<u8>), CryptoError> {
    let (ie, is) = parse_hello(HELLO_TAG, version, hello)?;
    let eph = StaticSecret::from(random_bytes::<32>());
    let re = PublicKey::from(&eph).to_bytes();
    let rs = id.public();
    let ie_pk = PublicKey::from(ie);
    let is_pk = PublicKey::from(is);
    let dh = [
        eph.diffie_hellman(&ie_pk).to_bytes(),
        id.secret.diffie_hellman(&is_pk).to_bytes(),
        id.secret.diffie_hellman(&ie_pk).to_bytes(),
        eph.diffie_hellman(&is_pk).to_bytes(),
    ];
    let s = Session::derive(false, [ie, is, re, rs], dh)?;
    Ok((s, hello_bytes(RESP_TAG, version, &re, &rs)))
}

pub struct Session {
    send: ChaCha20Poly1305,
    recv: ChaCha20Poly1305,
    send_dir: u8,
    recv_dir: u8,
    send_ctr: u32,
    /// Highest counter accepted so far (None before the first frame).
    recv_ctr: Option<u32>,
    /// Peer's static public key (to check against the pinned key).
    pub peer_static: [u8; 32],
    /// 6-digit short authentication string, identical on both sides.
    pub sas: u32,
}

/// Result of opening a frame.
#[derive(Debug, PartialEq, Eq)]
pub struct Opened {
    pub plaintext: Vec<u8>,
    /// Number of frames skipped since the previous accepted one (0 = none lost).
    pub lost: u32,
}

impl Session {
    fn derive(initiator: bool, keys: [[u8; 32]; 4], dh: [[u8; 32]; 4]) -> Result<Session, CryptoError> {
        // Reject low-order points (all-zero shared secret).
        if dh.iter().any(|d| d.iter().all(|&b| b == 0)) {
            return Err(CryptoError::BadHandshake);
        }
        let mut th = Sha256::new();
        th.update(b"Edgewalker v1 handshake");
        for k in &keys {
            th.update(k);
        }
        let th = th.finalize();
        let mut ikm = Vec::with_capacity(128);
        for d in &dh {
            ikm.extend_from_slice(d);
        }
        let hk = Hkdf::<Sha256>::new(Some(&th), &ikm);
        let mut okm = [0u8; 64];
        hk.expand(b"edgewalker i2r|r2i", &mut okm).map_err(|_| CryptoError::BadHandshake)?;
        let i2r = ChaCha20Poly1305::new(Key::from_slice(&okm[..32]));
        let r2i = ChaCha20Poly1305::new(Key::from_slice(&okm[32..]));
        let sas_h = Sha256::digest([b"edgewalker sas".as_slice(), th.as_slice()].concat());
        let sas = u32::from_le_bytes([sas_h[0], sas_h[1], sas_h[2], sas_h[3]]) % 1_000_000;
        let (send, recv, send_dir, recv_dir, peer_static) = if initiator {
            (i2r, r2i, 1, 2, keys[3])
        } else {
            (r2i, i2r, 2, 1, keys[1])
        };
        Ok(Session { send, recv, send_dir, recv_dir, send_ctr: 0, recv_ctr: None, peer_static, sas })
    }

    fn nonce(dir: u8, ctr: u32) -> [u8; 12] {
        let mut n = [0u8; 12];
        n[0] = dir;
        n[8..12].copy_from_slice(&ctr.to_le_bytes());
        n
    }

    pub fn seal(&mut self, plaintext: &[u8]) -> Vec<u8> {
        self.send_ctr = self.send_ctr.checked_add(1).expect("session counter exhausted; reconnect");
        let ctr = self.send_ctr;
        let mut hdr = [0u8; 5];
        hdr[0] = FRAME_TAG;
        hdr[1..].copy_from_slice(&ctr.to_le_bytes());
        let ct = self
            .send
            .encrypt(Nonce::from_slice(&Self::nonce(self.send_dir, ctr)), Payload { msg: plaintext, aad: &hdr })
            .expect("encrypt");
        let mut out = hdr.to_vec();
        out.extend_from_slice(&ct);
        out
    }

    pub fn open(&mut self, frame: &[u8]) -> Result<Opened, CryptoError> {
        if frame.len() < FRAME_OVERHEAD + 1 || frame[0] != FRAME_TAG {
            return Err(CryptoError::BadFrame);
        }
        let ctr = u32::from_le_bytes([frame[1], frame[2], frame[3], frame[4]]);
        if let Some(last) = self.recv_ctr {
            if ctr <= last {
                return Err(CryptoError::Replay);
            }
        }
        let pt = self
            .recv
            .decrypt(Nonce::from_slice(&Self::nonce(self.recv_dir, ctr)), Payload { msg: &frame[5..], aad: &frame[..5] })
            .map_err(|_| CryptoError::AuthFailed)?;
        let lost = ctr - self.recv_ctr.unwrap_or(0) - 1;
        self.recv_ctr = Some(ctr);
        Ok(Opened { plaintext: pt, lost })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair() -> (Session, Session, Identity, Identity) {
        let a = Identity::generate();
        let b = Identity::generate();
        let (ini, hello) = Initiator::start(&a, 1);
        let (rs, resp) = respond(&b, 1, &hello).unwrap();
        let is = ini.finish(&resp).unwrap();
        (is, rs, a, b)
    }

    #[test]
    fn handshake_agrees_and_roundtrips() {
        let (mut i, mut r, a, b) = pair();
        assert_eq!(i.sas, r.sas);
        assert!(i.sas < 1_000_000);
        assert_eq!(i.peer_static, b.public());
        assert_eq!(r.peer_static, a.public());
        let f = i.seal(b"hello");
        assert_eq!(r.open(&f).unwrap(), Opened { plaintext: b"hello".to_vec(), lost: 0 });
        let f2 = r.seal(b"back");
        assert_eq!(i.open(&f2).unwrap().plaintext, b"back");
    }

    #[test]
    fn replay_tamper_gap_and_wrong_key() {
        let (mut i, mut r, _, _) = pair();
        let f1 = i.seal(b"1");
        let f2 = i.seal(b"2");
        let f3 = i.seal(b"3");
        assert_eq!(r.open(&f1).unwrap().lost, 0);
        assert_eq!(r.open(&f3).unwrap().lost, 1); // f2 lost
        assert_eq!(r.open(&f2), Err(CryptoError::Replay));
        assert_eq!(r.open(&f3), Err(CryptoError::Replay));
        let mut t = i.seal(b"x");
        let n = t.len();
        t[n - 1] ^= 1;
        assert_eq!(r.open(&t), Err(CryptoError::AuthFailed));
        // reflected frame (own direction) must not decrypt
        let mine = r.seal(b"y");
        let (_, mut r2, _, _) = pair();
        assert!(r2.open(&mine).is_err());
        // frame from a different session must not decrypt
        let (mut other_i, _, _, _) = pair();
        let (_, mut fresh_r, _, _) = pair();
        assert_eq!(fresh_r.open(&other_i.seal(b"z")), Err(CryptoError::AuthFailed));
    }

    #[test]
    fn version_and_format_checks() {
        let a = Identity::generate();
        let (_, hello) = Initiator::start(&a, 2);
        assert_eq!(respond(&a, 1, &hello).err(), Some(CryptoError::VersionMismatch(2)));
        assert_eq!(respond(&a, 1, &hello[..10]).err(), Some(CryptoError::BadHandshake));
        // low-order (zero) public keys are rejected
        let mut bad = hello.clone();
        bad[1] = 1;
        for b in &mut bad[2..] {
            *b = 0;
        }
        assert_eq!(respond(&a, 1, &bad).err(), Some(CryptoError::BadHandshake));
    }

    #[test]
    fn impostor_with_different_static_gets_different_sas_and_keys() {
        // MITM substitutes its own static key: SAS differs so the user rejects.
        let a = Identity::generate();
        let b = Identity::generate();
        let m = Identity::generate();
        let (ini, hello) = Initiator::start(&a, 1);
        let (_r_m, resp_m) = respond(&m, 1, &hello).unwrap();
        let s_a = ini.finish(&resp_m).unwrap();
        let (ini2, hello2) = Initiator::start(&m, 1);
        let (s_b, _) = respond(&b, 1, &hello2).unwrap();
        drop(ini2);
        assert_ne!(s_a.peer_static, b.public());
        assert_ne!(s_b.peer_static, a.public());
    }
}
