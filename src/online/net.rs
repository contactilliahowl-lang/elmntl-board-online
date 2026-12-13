//! Address helpers: finding the server inside the office network, the public address, free
//! disk space, and who is using our port.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// Office network search (UDP): "is the server with my code here?"
// The app shouts ASK + nonce + proof that it knows the code; only then the server answers,
// with its own proof, so the code itself is never shouted around.
// ---------------------------------------------------------------------------

const ASK: &[u8; 8] = b"ELMNTLq4";
const ANSWER: &[u8; 8] = b"ELMNTLa4";

fn proof(tag: &[u8; 8], psk: &[u8; 32], nonce: &[u8]) -> [u8; 32] {
    let mut h = blake3::Hasher::new_keyed(psk);
    h.update(tag).update(nonce);
    *h.finalize().as_bytes()
}

/// Only answer LAN discovery packets originating from local/private network addresses (never WAN).
fn is_lan_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_loopback() || v4.is_link_local(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local(),
    }
}

/// Answer searches on our port until `stop`. `code` is asked each time (it can be reset).
pub fn serve_lan(port: u16, code: Arc<dyn Fn() -> String + Send + Sync>, stop: Arc<AtomicBool>) {
    let ip = if crate::ffmpeg::test_copy() { "127.0.0.1" } else { "0.0.0.0" };
    let sock = match UdpSocket::bind((ip, port)) {
        Ok(s) => s,
        Err(e) => {
            log::warn!("server: the office search is off: {e}");
            return;
        }
    };
    let _ = sock.set_read_timeout(Some(Duration::from_millis(200)));
    std::thread::spawn(move || {
        let mut buf = [0u8; 256];
        let mut cached: Option<(String, [u8; 32])> = None;
        while !stop.load(Ordering::Relaxed) {
            let Ok((n, from)) = sock.recv_from(&mut buf) else { continue };
            if !is_lan_ip(from.ip()) {
                continue;
            }
            let m = &buf[..n];
            if m.len() != 48 || &m[..8] != ASK {
                continue;
            }
            let (nonce, theirs) = (&m[8..16], &m[16..48]);
            let cur = code();
            let psk = match &cached {
                Some((c, p)) if *c == cur => *p,
                _ => {
                    let p = super::crypto::stretch_code(&cur);
                    cached = Some((cur, p));
                    p
                }
            };
            if super::crypto::ct_eq(&proof(ASK, &psk, nonce), theirs) {
                let mut out = ANSWER.to_vec();
                out.extend(proof(ANSWER, &psk, nonce));
                let _ = sock.send_to(&out, from);
            }
        }
    });
}

/// Look for the server with this code in the local network.
pub fn find_on_lan(code: &str, port: u16, wait: Duration) -> Option<SocketAddr> {
    find(code, SocketAddr::from((Ipv4Addr::BROADCAST, port)), wait)
}

fn find(code: &str, to: SocketAddr, wait: Duration) -> Option<SocketAddr> {
    let psk = super::crypto::stretch_code(code);
    let nonce = super::random_u64().to_le_bytes();
    let mut ask = ASK.to_vec();
    ask.extend(nonce);
    ask.extend(proof(ASK, &psk, &nonce));
    let want = proof(ANSWER, &psk, &nonce);

    // Ask out of every network card (Windows sends a plain broadcast out of one only).
    let mut socks = Vec::new();
    for ip in local_ips().into_iter().chain([Ipv4Addr::UNSPECIFIED]) {
        if let Ok(s) = UdpSocket::bind((ip, 0)) {
            let _ = s.set_broadcast(true);
            let _ = s.set_read_timeout(Some(Duration::from_millis(30)));
            socks.push(s);
        }
    }
    let end = Instant::now() + wait;
    let mut asked: Option<Instant> = None;
    let mut buf = [0u8; 256];
    while Instant::now() < end && !socks.is_empty() {
        if asked.is_none_or(|t| t.elapsed() > Duration::from_millis(500)) {
            asked = Some(Instant::now());
            for s in &socks {
                let _ = s.send_to(&ask, to);
            }
        }
        for s in &socks {
            if let Ok((n, from)) = s.recv_from(&mut buf)
                && n == 40
                && &buf[..8] == ANSWER
                && super::crypto::ct_eq(&buf[8..40], &want)
            {
                return Some(SocketAddr::new(from.ip(), to.port()));
            }
        }
    }
    None
}

/// This PC's own IPv4 addresses (asks the name service about our own name).
fn local_ips() -> Vec<Ipv4Addr> {
    let Ok(name) = std::env::var("COMPUTERNAME") else { return Vec::new() };
    let Ok(addrs) = (name.as_str(), 0u16).to_socket_addrs() else { return Vec::new() };
    let mut v: Vec<Ipv4Addr> = addrs
        .filter_map(|s| match s.ip() {
            IpAddr::V4(v4) if !v4.is_loopback() => Some(v4),
            _ => None,
        })
        .collect();
    v.sort();
    v.dedup();
    v
}

// ---------------------------------------------------------------------------
// The outside world
// ---------------------------------------------------------------------------

fn quiet(cmd: &str) -> std::process::Command {
    #[allow(unused_mut)]
    let mut c = std::process::Command::new(crate::install::system_program(cmd));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c
}

/// Our public address, and whether `port` is reachable on it from the internet: ifconfig.co
/// tries to connect back to us (it only sees our address; nothing else is sent). If that
/// service is down, the address alone comes from api.ipify.org (reachable = unknown).
pub fn check_public(port: u16) -> (Option<String>, Option<bool>) {
    let curl = |url: &str, json: bool| -> Option<Vec<u8>> {
        let mut c = quiet(if cfg!(windows) { "curl.exe" } else { "curl" });
        c.args(["-sS", "-f", "-4", "-m", "12", "-A", "elmntl-board-online"]);
        if json {
            c.args(["-H", "Accept: application/json"]);
        }
        let out = c.arg(url).output().ok()?;
        out.status.success().then_some(out.stdout)
    };
    if let Some(b) = curl(&format!("https://ifconfig.co/port/{port}"), true)
        && let Ok(v) = serde_json::from_slice::<serde_json::Value>(&b)
        && let Some(ip) = v["ip"].as_str()
    {
        return (Some(ip.to_string()), v["reachable"].as_bool());
    }
    let ip = curl("https://api.ipify.org", false)
        .and_then(|b| String::from_utf8(b).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| s.parse::<IpAddr>().is_ok());
    (ip, None)
}

/// Name of the program listening on `port` (for "port 47800 is used by ...").
pub fn port_owner(port: u16) -> Option<String> {
    if !cfg!(windows) {
        return None;
    }
    let out = quiet("netstat.exe").args(["-ano", "-p", "TCP"]).output().ok()?;
    let pid = listening_pid(&String::from_utf8_lossy(&out.stdout), port)?;
    let out = quiet("tasklist.exe").args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"]).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let name = text.trim().strip_prefix('"')?.split('"').next()?.to_string();
    (!name.is_empty()).then_some(name)
}

/// A listening line has port 0 on the other side (the state's name is translated by Windows).
fn listening_pid(netstat: &str, port: u16) -> Option<u32> {
    netstat.lines().find_map(|l| {
        let f: Vec<&str> = l.split_whitespace().collect();
        let here = f.get(1)?.rsplit_once(':')?.1 == port.to_string();
        let listening = f.get(2)?.ends_with(":0");
        if f[0] != "TCP" || !here || !listening {
            return None;
        }
        f.last()?.parse().ok()
    })
}

/// Free bytes on the disk that holds `path` (None = can't tell).
pub fn free_space(path: &Path) -> Option<u64> {
    // The folder may not exist yet: ask about the nearest parent that does.
    let dir = path.ancestors().find(|p| p.is_dir())?;
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetDiskFreeSpaceExW(dir: *const u16, free: *mut u64, total: *mut u64, all_free: *mut u64) -> i32;
        }
        let w: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
        let mut free = 0u64;
        // SAFETY: `w` is a zero-terminated string and `free` outlives the call; the other two
        // outputs may be null.
        let ok = unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
        (ok != 0).then_some(free)
    }
    #[cfg(not(windows))]
    {
        let out = quiet("df").arg("-Pk").arg(dir).output().ok()?;
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        text.lines().nth(1)?.split_whitespace().nth(3)?.parse::<u64>().ok().map(|k| k * 1024)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_finds_only_with_the_right_code() {
        let port = UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        serve_lan(port, Arc::new(|| "K7Q2XM9P4T".into()), stop.clone());
        let to = SocketAddr::from(([127, 0, 0, 1], port));
        assert_eq!(find("k7q2xm9p4t", to, Duration::from_secs(5)), Some(to));
        assert_eq!(find("AAAAAAAAAA", to, Duration::from_millis(700)), None);
        stop.store(true, Ordering::Relaxed);
    }

    #[test]
    fn helpers_answer() {
        assert!(free_space(&std::env::temp_dir().join("not there yet")).unwrap() > 0);
        let text = "\r\n  TCP    0.0.0.0:47800          0.0.0.0:0              ПРОСЛУШИВАНИЕ       1234\r\n  TCP    1.2.3.4:47800          5.6.7.8:999              ESTABLISHED       77\r\n";
        assert_eq!(listening_pid(text, 47800), Some(1234));
        assert_eq!(listening_pid(text, 4780), None);
    }
}
