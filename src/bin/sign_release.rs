//! Ed25519 signing CLI for ELMNTL Board Online releases.
//!
//! Usage:
//!   elmntl-sign keygen <secret-key-file>         (creates a new keypair; prints public key hex)
//!   elmntl-sign pubkey <secret-key-file>         (prints public key hex)
//!   elmntl-sign sign   <secret-key-file> <file>  (writes <file>.sig)
//!   elmntl-sign verify <pubkey-hex> <file> <sig> (exits 0 if valid)

use std::fs::File;
use std::path::Path;

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};

const SIGN_DOMAIN: &[u8] = b"elmntl-board-update-v1:";

fn file_message(path: &Path) -> Result<[u8; 55], String> {
    let mut h = blake3::Hasher::new();
    let f = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    h.update_reader(f).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut msg = [0u8; 55];
    msg[..23].copy_from_slice(SIGN_DOMAIN);
    msg[23..55].copy_from_slice(h.finalize().as_bytes());
    Ok(msg)
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn from_hex<const N: usize>(s: &str) -> Result<[u8; N], String> {
    let s = s.trim();
    if s.len() != N * 2 {
        return Err(format!("expected {} hex chars, got {}", N * 2, s.len()));
    }
    let mut out = [0u8; N];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).map_err(|e| format!("bad hex: {e}"))?;
    }
    Ok(out)
}

fn load_secret(path: &Path) -> Result<SigningKey, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(SigningKey::from_bytes(&from_hex::<32>(&text)?))
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("keygen") => {
            let out = args.get(1).ok_or("usage: elmntl-sign keygen <secret-key-file>")?;
            let path = Path::new(out);
            if path.exists() {
                return Err(format!("refusing to overwrite existing key at {}", path.display()));
            }
            let mut secret = [0u8; 32];
            getrandom::fill(&mut secret).map_err(|e| format!("RNG error: {e}"))?;
            let sk = SigningKey::from_bytes(&secret);
            if let Some(p) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
            }
            std::fs::write(path, format!("{}\n", to_hex(&secret))).map_err(|e| e.to_string())?;
            println!("{}", to_hex(sk.verifying_key().as_bytes()));
            Ok(())
        }
        Some("pubkey") => {
            let key_path = args.get(1).ok_or("usage: elmntl-sign pubkey <secret-key-file>")?;
            let sk = load_secret(Path::new(key_path))?;
            println!("{}", to_hex(sk.verifying_key().as_bytes()));
            Ok(())
        }
        Some("sign") => {
            let (Some(key_path), Some(file_path)) = (args.get(1), args.get(2)) else {
                return Err("usage: elmntl-sign sign <secret-key-file> <file>".into());
            };
            let sk = load_secret(Path::new(key_path))?;
            let msg = file_message(Path::new(file_path))?;
            let sig = sk.sign(&msg);
            let sig_path = format!("{file_path}.sig");
            std::fs::write(&sig_path, format!("{}\n", to_hex(&sig.to_bytes()))).map_err(|e| e.to_string())?;
            println!("Signed {file_path} -> {sig_path}");
            Ok(())
        }
        Some("verify") => {
            let (Some(pub_hex), Some(file_path), Some(sig_path)) = (args.get(1), args.get(2), args.get(3)) else {
                return Err("usage: elmntl-sign verify <pubkey-hex> <file> <sig>".into());
            };
            let vk = VerifyingKey::from_bytes(&from_hex::<32>(pub_hex)?).map_err(|e| e.to_string())?;
            let sig_text = std::fs::read_to_string(sig_path).map_err(|e| e.to_string())?;
            let sig = Signature::from_bytes(&from_hex::<64>(&sig_text)?);
            let msg = file_message(Path::new(file_path))?;
            vk.verify(&msg, &sig).map_err(|_| "signature verification failed".to_string())?;
            println!("OK");
            Ok(())
        }
        _ => Err("usage: elmntl-sign <keygen|pubkey|sign|verify> ...".into()),
    }
}

fn main() {
    if let Err(e) = run() {
        eprintln!("elmntl-sign: {e}");
        std::process::exit(1);
    }
}
