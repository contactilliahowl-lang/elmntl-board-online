//! End-to-end encrypted transport for online boards (ELM4).
//!
//! Handshake (zero-CA, mutual authentication + forward secrecy, same `elmntl://addr/CODE` link):
//!   1. Client -> Server: "ELM4" (4 B) | ver (u16 LE) | c_pk (32 B) | c_nonce (16 B)
//!   2. Server checks version + IP rate limit; sends:
//!                        "ELM4" (4 B) | status (u8) [| s_pk (32 B) | s_nonce (16 B) if status == 0]
//!   3. Both compute X25519 shared secret + derive keys using BLAKE3 over
//!      (dh || stretch(code) || transcript_hash).
//!   4. Client -> Server: c_auth (32 B)  -- server checks first (rate-limited, no offline oracle).
//!   5. Server -> Client: status (u8) [| s_auth (32 B) if status == 0]
//!      Client verifies s_auth before ever sending Hello, local_token, or board data.
//!   6. Every subsequent frame is ChaCha20-Poly1305 AEAD encrypted with distinct c2s/s2c keys
//!      and monotonic 64-bit nonces.

use std::io::{self, Read, Write};

use chacha20poly1305::aead::{AeadInPlace, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use x25519_dalek::{PublicKey, StaticSecret};

use super::proto::{self, Frame, RefuseKind};

/// Wire prefix for encrypted connections (cannot collide with legacy V3 frame lengths <= 64 KB).
pub const MAGIC: [u8; 4] = *b"ELM4";
const HANDSHAKE_VER: u16 = 4;
const STRETCH_ROUNDS: u32 = 65_536;

const ST_OK: u8 = 0;
const ST_BUSY: u8 = 1;
const ST_HOST_OLD: u8 = 2;
const ST_APP_OLD: u8 = 3;
const ST_BAD_CODE: u8 = 4;

/// Fill `buf` with OS cryptographic randomness.
pub fn fill_random(buf: &mut [u8]) {
    getrandom::fill(buf).expect("OS CSPRNG unavailable");
}

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    fill_random(&mut b);
    b
}

/// Constant-time byte slice equality (no early exit on mismatch).
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

/// Stretch the studio code into a 32-byte pre-shared key (slows offline guessing ~65,536x
/// while taking only a few milliseconds per connection).
pub fn stretch_code(code: &str) -> [u8; 32] {
    let norm = code.trim().to_ascii_uppercase();
    let mut state = blake3::derive_key("elmntl-board-v4-psk-init", norm.as_bytes());
    for i in 0..STRETCH_ROUNDS {
        let mut h = blake3::Hasher::new_keyed(&state);
        h.update(&i.to_le_bytes());
        h.update(norm.as_bytes());
        state = *h.finalize().as_bytes();
    }
    state
}

struct SessionKeys {
    c_auth: [u8; 32],
    s_auth: [u8; 32],
    c2s_key: [u8; 32],
    s2c_key: [u8; 32],
}

fn derive_keys(dh: &[u8; 32], code: &str, c_pk: &[u8; 32], s_pk: &[u8; 32], c_nonce: &[u8; 16], s_nonce: &[u8; 16]) -> SessionKeys {
    derive_keys_psk(dh, &stretch_code(code), c_pk, s_pk, c_nonce, s_nonce)
}

fn derive_keys_psk(dh: &[u8; 32], psk: &[u8; 32], c_pk: &[u8; 32], s_pk: &[u8; 32], c_nonce: &[u8; 16], s_nonce: &[u8; 16]) -> SessionKeys {
    let mut th = blake3::Hasher::new();
    th.update(&MAGIC);
    th.update(&HANDSHAKE_VER.to_le_bytes());
    th.update(c_pk);
    th.update(s_pk);
    th.update(c_nonce);
    th.update(s_nonce);
    let transcript = th.finalize();

    let mut ikm = [0u8; 96];
    ikm[0..32].copy_from_slice(dh);
    ikm[32..64].copy_from_slice(psk);
    ikm[64..96].copy_from_slice(transcript.as_bytes());
    let master = blake3::derive_key("elmntl-board-v4-master", &ikm);

    SessionKeys {
        c_auth: blake3::derive_key("elmntl-board-v4-c-auth", &master),
        s_auth: blake3::derive_key("elmntl-board-v4-s-auth", &master),
        c2s_key: blake3::derive_key("elmntl-board-v4-c2s", &master),
        s2c_key: blake3::derive_key("elmntl-board-v4-s2c", &master),
    }
}

pub enum HandshakeError {
    Refused(RefuseKind, String),
    Io(io::Error),
}

impl From<io::Error> for HandshakeError {
    fn from(e: io::Error) -> Self {
        HandshakeError::Io(e)
    }
}

/// Client side of the ELM4 handshake. Returns `(reader, writer)` ciphers on mutual auth success.
pub fn client_handshake(stream: &mut (impl Read + Write), code: &str) -> Result<(CipherReader, CipherWriter), HandshakeError> {
    let c_sk = StaticSecret::from(random_bytes::<32>());
    let c_pk = PublicKey::from(&c_sk);
    let c_nonce = random_bytes::<16>();

    let mut hello = Vec::with_capacity(54);
    hello.extend_from_slice(&MAGIC);
    hello.extend_from_slice(&HANDSHAKE_VER.to_le_bytes());
    hello.extend_from_slice(c_pk.as_bytes());
    hello.extend_from_slice(&c_nonce);
    stream.write_all(&hello)?;
    stream.flush()?;

    let mut head = [0u8; 5];
    stream.read_exact(&mut head)?;
    if head[0..4] != MAGIC {
        return Err(HandshakeError::Refused(
            RefuseKind::HostOld,
            "The host's ELMNTL Board Server is older than this app: it has to be updated there.".into(),
        ));
    }
    match head[4] {
        ST_OK => {}
        ST_BUSY => {
            return Err(HandshakeError::Refused(
                RefuseKind::Busy,
                "Too many wrong codes from this network: trying again in a moment.".into(),
            ));
        }
        ST_HOST_OLD => {
            return Err(HandshakeError::Refused(
                RefuseKind::HostOld,
                "The host's ELMNTL Board Server is older than this app: it has to be updated there.".into(),
            ));
        }
        ST_APP_OLD => {
            return Err(HandshakeError::Refused(
                RefuseKind::AppOld,
                "This studio uses a newer version: update ELMNTL Board Online on this PC.".into(),
            ));
        }
        _ => return Err(HandshakeError::Io(io::Error::new(io::ErrorKind::InvalidData, "bad handshake status"))),
    }

    let mut s_pub = [0u8; 32];
    let mut s_nonce = [0u8; 16];
    stream.read_exact(&mut s_pub)?;
    stream.read_exact(&mut s_nonce)?;
    let s_pk = PublicKey::from(s_pub);
    let dh = c_sk.diffie_hellman(&s_pk);
    if !dh.was_contributory() {
        return Err(HandshakeError::Io(io::Error::new(io::ErrorKind::InvalidData, "invalid server key")));
    }

    let keys = derive_keys(dh.as_bytes(), code, c_pk.as_bytes(), s_pk.as_bytes(), &c_nonce, &s_nonce);
    stream.write_all(&keys.c_auth)?;
    stream.flush()?;

    let mut st = [0u8; 1];
    stream.read_exact(&mut st)?;
    match st[0] {
        ST_OK => {}
        ST_BAD_CODE => {
            return Err(HandshakeError::Refused(
                RefuseKind::Code,
                "This studio link doesn't work any more: ask the host for the current one.".into(),
            ));
        }
        ST_BUSY => {
            return Err(HandshakeError::Refused(
                RefuseKind::Busy,
                "Too many wrong codes from this network: trying again in a moment.".into(),
            ));
        }
        _ => return Err(HandshakeError::Io(io::Error::new(io::ErrorKind::InvalidData, "handshake refused"))),
    }

    let mut their_s_auth = [0u8; 32];
    stream.read_exact(&mut their_s_auth)?;
    if !ct_eq(&their_s_auth, &keys.s_auth) {
        return Err(HandshakeError::Io(io::Error::new(io::ErrorKind::PermissionDenied, "server authentication failed")));
    }

    Ok((CipherReader::new(keys.s2c_key), CipherWriter::new(keys.c2s_key)))
}

pub enum ServerAuth {
    /// The last number: which of the codes they knew (`server_handshake`'s `psks`).
    Ok(CipherReader, CipherWriter, usize),
    LegacyClient,
    Refused(RefuseKind),
    Io(io::Error),
}

/// Server side of the ELM4 handshake. `psks`: the codes that may come in (`stretch_code`: the
/// studio code, then the boards' own invite codes); every one is tried, the same way.
/// `is_locked` checks IP rate-limiting before accepting a guess; `on_guess(ok)` updates rate limits.
pub fn server_handshake(
    stream: &mut (impl Read + Write),
    psks: &[[u8; 32]],
    is_locked: impl FnOnce() -> bool,
    on_guess: impl FnOnce(bool),
) -> ServerAuth {
    let mut magic = [0u8; 4];
    if let Err(e) = stream.read_exact(&mut magic) {
        return ServerAuth::Io(e);
    }
    if magic != MAGIC {
        // Legacy unencrypted V3 client: reply with a V3 Refused(AppOld) so it triggers update check.
        // Its frame is read first (no more than a Hello's worth, into nothing): closing with
        // unread bytes would reset the connection before it gets the answer.
        let len = u32::from_le_bytes(magic) as u64;
        let _ = io::copy(&mut Read::take(&mut *stream, len.min(proto::MAX_HELLO as u64)), &mut io::sink());
        let _ = proto::write_msg(
            stream,
            &proto::Msg::Refused {
                reason: "This studio uses a newer encrypted version: update ELMNTL Board Online on this PC.".into(),
                kind: RefuseKind::AppOld,
            },
        );
        return ServerAuth::LegacyClient;
    }

    let mut rest = [0u8; 50];
    if let Err(e) = stream.read_exact(&mut rest) {
        return ServerAuth::Io(e);
    }
    let ver = u16::from_le_bytes([rest[0], rest[1]]);
    if ver < HANDSHAKE_VER {
        let _ = write_status(stream, ST_APP_OLD);
        return ServerAuth::Refused(RefuseKind::AppOld);
    }
    if ver > HANDSHAKE_VER {
        let _ = write_status(stream, ST_HOST_OLD);
        return ServerAuth::Refused(RefuseKind::HostOld);
    }
    if is_locked() {
        let _ = write_status(stream, ST_BUSY);
        return ServerAuth::Refused(RefuseKind::Busy);
    }

    let mut c_pub = [0u8; 32];
    let mut c_nonce = [0u8; 16];
    c_pub.copy_from_slice(&rest[2..34]);
    c_nonce.copy_from_slice(&rest[34..50]);
    let c_pk = PublicKey::from(c_pub);

    let s_sk = StaticSecret::from(random_bytes::<32>());
    let s_pk = PublicKey::from(&s_sk);
    let s_nonce = random_bytes::<16>();
    let dh = s_sk.diffie_hellman(&c_pk);
    if !dh.was_contributory() {
        return ServerAuth::Io(io::Error::new(io::ErrorKind::InvalidData, "invalid client key"));
    }

    let mut reply = Vec::with_capacity(53);
    reply.extend_from_slice(&MAGIC);
    reply.push(ST_OK);
    reply.extend_from_slice(s_pk.as_bytes());
    reply.extend_from_slice(&s_nonce);
    if let Err(e) = stream.write_all(&reply).and_then(|()| stream.flush()) {
        return ServerAuth::Io(e);
    }

    let mut their_c_auth = [0u8; 32];
    if let Err(e) = stream.read_exact(&mut their_c_auth) {
        on_guess(false);
        return ServerAuth::Io(e);
    }
    // All of them, without stopping at the first that fits (no timing hint of which one).
    let mut found: Option<(usize, SessionKeys)> = None;
    for (i, psk) in psks.iter().enumerate() {
        let keys = derive_keys_psk(dh.as_bytes(), psk, c_pk.as_bytes(), s_pk.as_bytes(), &c_nonce, &s_nonce);
        if ct_eq(&their_c_auth, &keys.c_auth) && found.is_none() {
            found = Some((i, keys));
        }
    }
    let Some((which, keys)) = found else {
        on_guess(false);
        let _ = stream.write_all(&[ST_BAD_CODE]).and_then(|()| stream.flush());
        return ServerAuth::Refused(RefuseKind::Code);
    };
    on_guess(true);

    let mut ok = [0u8; 33];
    ok[0] = ST_OK;
    ok[1..33].copy_from_slice(&keys.s_auth);
    if let Err(e) = stream.write_all(&ok).and_then(|()| stream.flush()) {
        return ServerAuth::Io(e);
    }

    ServerAuth::Ok(CipherReader::new(keys.c2s_key), CipherWriter::new(keys.s2c_key), which)
}

fn write_status(w: &mut impl Write, st: u8) -> io::Result<()> {
    let mut b = [0u8; 5];
    b[0..4].copy_from_slice(&MAGIC);
    b[4] = st;
    w.write_all(&b)?;
    w.flush()
}

fn make_nonce(seq: u64) -> [u8; 12] {
    let mut n = [0u8; 12];
    n[4..12].copy_from_slice(&seq.to_le_bytes());
    n
}

fn make_aad(ct_len: u32, seq: u64) -> [u8; 12] {
    let mut aad = [0u8; 12];
    aad[0..4].copy_from_slice(&ct_len.to_le_bytes());
    aad[4..12].copy_from_slice(&seq.to_le_bytes());
    aad
}

/// AEAD frame writer (owns one direction's ChaCha20-Poly1305 state + monotonic nonce).
pub struct CipherWriter {
    cipher: ChaCha20Poly1305,
    seq: u64,
}

impl CipherWriter {
    pub fn new(key: [u8; 32]) -> Self {
        Self { cipher: ChaCha20Poly1305::new(Key::from_slice(&key)), seq: 0 }
    }

    /// Encrypt and write a plaintext frame produced by `proto::encode_msg` or `proto::encode_chunk`
    /// (`[u32 len][kind][payload]`). The inner `[kind][payload]` is AEAD-encrypted.
    pub fn write_encoded(&mut self, w: &mut impl Write, encoded: Vec<u8>) -> io::Result<()> {
        if encoded.len() < 5 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "short encoded frame"));
        }
        let seq = self.seq;
        self.seq = self.seq.checked_add(1).ok_or_else(|| io::Error::other("nonce exhausted"))?;
        let mut buf = encoded;
        // Strip the unencrypted 4-byte length prefix so we encrypt just `[kind][payload]`.
        let mut body = buf.split_off(4);
        let ct_len = u32::try_from(body.len() + 16).map_err(|_| io::Error::other("frame too large"))?;
        let nonce_bytes = make_nonce(seq);
        let aad = make_aad(ct_len, seq);
        let tag = self
            .cipher
            .encrypt_in_place_detached(Nonce::from_slice(&nonce_bytes), &aad, &mut body)
            .map_err(|_| io::Error::other("encryption failed"))?;
        w.write_all(&ct_len.to_le_bytes())?;
        w.write_all(&body)?;
        w.write_all(tag.as_slice())
    }

    pub fn write_msg(&mut self, w: &mut impl Write, m: &proto::Msg) -> io::Result<()> {
        self.write_encoded(w, proto::encode_msg(m))?;
        w.flush()
    }
}

/// AEAD frame reader (owns one direction's ChaCha20-Poly1305 state + monotonic nonce).
pub struct CipherReader {
    cipher: ChaCha20Poly1305,
    seq: u64,
}

impl CipherReader {
    pub fn new(key: [u8; 32]) -> Self {
        Self { cipher: ChaCha20Poly1305::new(Key::from_slice(&key)), seq: 0 }
    }

    pub fn read_frame(&mut self, r: &mut impl Read) -> io::Result<Frame> {
        self.read_frame_max(r, proto::MAX_FRAME)
    }

    pub fn read_frame_max(&mut self, r: &mut impl Read, max: usize) -> io::Result<Frame> {
        let mut len_b = [0u8; 4];
        r.read_exact(&mut len_b)?;
        let ct_len = u32::from_le_bytes(len_b) as usize;
        if ct_len <= 16 || ct_len > max.saturating_add(16) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "bad encrypted frame length"));
        }
        let seq = self.seq;
        self.seq = self.seq.checked_add(1).ok_or_else(|| io::Error::other("nonce exhausted"))?;
        let mut buf = vec![0u8; ct_len];
        r.read_exact(&mut buf)?;
        let tag_start = ct_len - 16;
        let tag = chacha20poly1305::Tag::clone_from_slice(&buf[tag_start..]);
        buf.truncate(tag_start);
        let nonce_bytes = make_nonce(seq);
        let aad = make_aad(ct_len as u32, seq);
        self.cipher
            .decrypt_in_place_detached(Nonce::from_slice(&nonce_bytes), &aad, &mut buf, &tag)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "tampered or corrupt frame"))?;
        proto::decode_body(buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};

    #[test]
    fn encrypted_handshake_and_frames_work() {
        let ln = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = ln.local_addr().unwrap();
        let srv = std::thread::spawn(move || {
            let (mut s, _) = ln.accept().unwrap();
            let psks = [stretch_code("K7Q2XM9P4T"), stretch_code("BOARD12345")];
            let ServerAuth::Ok(mut cr, mut cw, 0) = server_handshake(&mut s, &psks, || false, |_| {}) else {
                panic!("server handshake failed");
            };
            let Frame::Msg(proto::Msg::Ping) = cr.read_frame(&mut s).unwrap() else { panic!() };
            cw.write_msg(&mut s, &proto::Msg::Ack { seq: 42 }).unwrap();
            // A board's own code: the second one.
            let (mut s, _) = ln.accept().unwrap();
            assert!(matches!(server_handshake(&mut s, &psks, || false, |_| {}), ServerAuth::Ok(_, _, 1)));
        });
        let mut c = TcpStream::connect(addr).unwrap();
        let (mut cr, mut cw) = client_handshake(&mut c, "k7q2xm9p4t").ok().unwrap();
        cw.write_msg(&mut c, &proto::Msg::Ping).unwrap();
        let Frame::Msg(proto::Msg::Ack { seq: 42 }) = cr.read_frame(&mut c).unwrap() else { panic!() };
        let mut c = TcpStream::connect(addr).unwrap();
        assert!(client_handshake(&mut c, "board12345").is_ok());
        srv.join().unwrap();
    }

    #[test]
    fn wrong_code_is_rejected_and_tampered_ciphertext_fails() {
        let ln = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = ln.local_addr().unwrap();
        let srv = std::thread::spawn(move || {
            let (mut s, _) = ln.accept().unwrap();
            assert!(matches!(server_handshake(&mut s, &[stretch_code("K7Q2XM9P4T")], || false, |_| {}), ServerAuth::Refused(RefuseKind::Code)));
        });
        let mut c = TcpStream::connect(addr).unwrap();
        assert!(matches!(client_handshake(&mut c, "WRONG12345"), Err(HandshakeError::Refused(RefuseKind::Code, _))));
        srv.join().unwrap();

        // Tampered ciphertext must fail authentication.
        let key = random_bytes::<32>();
        let mut cw = CipherWriter::new(key);
        let mut cr = CipherReader::new(key);
        let mut wire = Vec::new();
        cw.write_msg(&mut wire, &proto::Msg::Ping).unwrap();
        wire[6] ^= 0x01;
        let mut slice = &wire[..];
        assert!(cr.read_frame(&mut slice).is_err());

        // Legacy plaintext V3 client gets a clean AppOld refusal.
        let ln = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = ln.local_addr().unwrap();
        let srv = std::thread::spawn(move || {
            let psks = [stretch_code("K7Q2XM9P4T")]; // (before: the old app's frame is read at once)
            let (mut s, _) = ln.accept().unwrap();
            assert!(matches!(server_handshake(&mut s, &psks, || false, |_| {}), ServerAuth::LegacyClient));
        });
        let mut c = TcpStream::connect(addr).unwrap();
        proto::write_msg(&mut c, &proto::Msg::Ping).unwrap();
        let Frame::Msg(proto::Msg::Refused { kind: RefuseKind::AppOld, .. }) = proto::read_frame(&mut c).unwrap() else {
            panic!("expected legacy refusal");
        };
        srv.join().unwrap();
    }
}
