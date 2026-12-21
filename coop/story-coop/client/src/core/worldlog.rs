//! The world log: what this game shows, several times a second, stamped with the server's clock, so the host's
//! and the friend's logs can be laid over each other (`tools/diagnose/compare_worlds.py`).
//!
//! The game thread only formats lines; one thread here writes them, another sends the files to the host's server
//! (`POST /logs/append` on the save-sync port). `REVIVED_WORLD_LOG=0` turns the log off and `REVIVED_LOG_UPLOAD=0`
//! the sending.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering::Relaxed};
use std::sync::mpsc::{sync_channel, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// A world log goes on in a new file past this size.
const PART_BYTES: u64 = 32 * 1024 * 1024;
/// World log files kept on this PC.
const KEEP_FILES: usize = 20;
/// Sent to the host at most per file and round: a late start catches up without filling the uplink the game needs.
const CHUNK_BYTES: usize = 128 * 1024;
const ROUND: Duration = Duration::from_secs(2);
/// What goes to another PC while we play goes in pieces of this size with this pause between them (320 KB/s), as the
/// server sends saves. All at once, a piece of the log filled a home uplink for up to a quarter of a second every two
/// seconds, and this player's own movements waited behind it.
const PACED_PIECE: usize = 8 * 1024;
const PACED_PAUSE: Duration = Duration::from_millis(25);

/// Sends `body` to `to`, leaving room for the game's own packets unless that is this PC.
pub(super) fn send_paced(s: &mut impl Write, body: &[u8], to: IpAddr) -> io::Result<()> {
    if to.is_loopback() {
        return s.write_all(body);
    }
    for piece in body.chunks(PACED_PIECE) {
        s.write_all(piece)?;
        std::thread::sleep(PACED_PAUSE);
    }
    Ok(())
}

static EPOCH: OnceLock<Instant> = OnceLock::new();
static OFFSET_US: AtomicI64 = AtomicI64::new(i64::MIN);
static LINES: OnceLock<SyncSender<String>> = OnceLock::new();
static FOLDER: OnceLock<PathBuf> = OnceLock::new();

/// The folder the mod's files are in (`mods`), once the session has started.
pub fn folder() -> Option<&'static Path> {
    FOLDER.get().map(PathBuf::as_path)
}

/// Per player (id modulo the length): how far behind the server they are drawn (ms), and samples that had no
/// fresh snapshot.
pub static DELAY_MS: [AtomicU32; 32] = [const { AtomicU32::new(0) }; 32];
pub static MISSED: [AtomicU32; 32] = [const { AtomicU32::new(0) }; 32];

/// The server's clock, relative to the client clock that started at [`start`]'s `epoch`.
pub fn set_clock(offset_us: i64) {
    OFFSET_US.store(offset_us, Relaxed);
}

/// The client clock now in microseconds (0 before [`start`]).
pub fn client_us() -> u64 {
    EPOCH.get().map_or(0, |e| e.elapsed().as_micros() as u64)
}

/// The server's clock now in microseconds, once it is known.
pub fn server_us() -> Option<u64> {
    let offset = OFFSET_US.load(Relaxed);
    let now = EPOCH.get()?.elapsed().as_micros() as i64;
    (offset != i64::MIN).then(|| now.saturating_add(offset).max(0) as u64)
}

/// [`server_us`] in ms.
pub fn server_ms() -> Option<u64> {
    server_us().map(|t| t / 1000)
}

pub fn on() -> bool {
    LINES.get().is_some()
}

/// Queues one JSON line. Never waits: a full queue loses the line.
pub fn write(line: String) {
    if let Some(tx) = LINES.get() {
        let _ = tx.try_send(line);
    }
}

/// Something that happened once, for finding the moment in the log.
pub fn event(what: &str, detail: &str) {
    if let (true, Some(t)) = (on(), server_ms()) {
        write(format!("{{\"k\":\"e\",\"t\":{t},\"ev\":{},\"d\":{}}}", json_str(what), json_str(detail)));
    }
}

pub fn json_str(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A file that goes to the host.
#[derive(Clone)]
struct Sent {
    path: PathBuf,
    name: String,
    /// Bytes the host has.
    at: u64,
}

/// Letters, digits, `-` and `_` only, as the server takes them.
fn plain(name: &str) -> String {
    let s: String = name.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).take(24).collect();
    if s.is_empty() { "player".into() } else { s }
}

pub struct Start<'a> {
    pub epoch: Instant,
    /// The mod's own log (it goes to the host as well).
    pub main_log: &'a Path,
    pub player: &'a str,
    pub server: IpAddr,
    pub password: String,
    pub stop: Arc<AtomicBool>,
}

/// Starts the log and the sending. Returns a line for the mod's log.
pub fn start(s: Start, log: impl Fn(String) + Send + Clone + 'static) -> String {
    let _ = EPOCH.set(s.epoch);
    let _ = FOLDER.set(s.main_log.parent().unwrap_or(Path::new(".")).to_path_buf());
    let switch = |k: &str| std::env::var(k).map_or(true, |v| v.trim() != "0");
    if !switch("REVIVED_WORLD_LOG") {
        return "world log off (REVIVED_WORLD_LOG=0)".into();
    }
    // The server runs on the host's PC.
    let role = if s.server.is_loopback() { "host" } else { "friend" };
    let unix = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let stem = format!("{role}-{}-{unix}", plain(s.player));
    let dir = s.main_log.parent().unwrap_or(Path::new(".")).join("story-coop-logs");
    if let Err(e) = fs::create_dir_all(&dir) {
        return format!("world log off: can't create {}: {e}", dir.display());
    }
    prune(&dir, KEEP_FILES);
    let head = format!(
        "{{\"k\":\"hdr\",\"v\":1,\"role\":\"{role}\",\"name\":{},\"mod\":\"{}\",\"unix\":{unix}}}",
        json_str(s.player),
        env!("CARGO_PKG_VERSION")
    );
    let sent = Arc::new(Mutex::new(vec![Sent { path: s.main_log.to_path_buf(), name: format!("{stem}-mod.log"), at: 0 }]));
    let (tx, rx) = sync_channel::<String>(4096);
    let (wdir, wstem, wsent, wlog) = (dir.clone(), stem.clone(), sent.clone(), log.clone());
    let writer = std::thread::Builder::new().name("coop-world-log".into()).spawn(move || {
        let mut part = 0;
        let mut file: Option<(io::BufWriter<File>, u64)> = None;
        loop {
            let line = match rx.recv_timeout(Duration::from_millis(500)) {
                Ok(l) => l,
                Err(RecvTimeoutError::Timeout) => {
                    if let Some((f, _)) = file.as_mut() {
                        let _ = f.flush();
                    }
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => return,
            };
            if file.as_ref().is_none_or(|(_, n)| *n >= PART_BYTES) {
                part += 1;
                let name = format!("{wstem}-world-{part}.jsonl");
                let path = wdir.join(&name);
                // The old part is written out when it is dropped here.
                file = match File::create(&path) {
                    Ok(f) => Some((io::BufWriter::new(f), 0)),
                    Err(e) => {
                        wlog(format!("world log stopped: {e}"));
                        return;
                    }
                };
                if let Some((f, n)) = file.as_mut() {
                    let _ = writeln!(f, "{head}");
                    *n += head.len() as u64 + 1;
                }
                if let Ok(mut s) = wsent.lock() {
                    s.push(Sent { path, name, at: 0 });
                }
            }
            if let Some((f, n)) = file.as_mut() {
                let _ = writeln!(f, "{line}");
                *n += line.len() as u64 + 1;
            }
        }
    });
    if let Err(e) = writer {
        return format!("world log off: {e}");
    }
    let _ = LINES.set(tx);
    let upload = switch("REVIVED_LOG_UPLOAD");
    if upload {
        let (server, password, stop) = (s.server, s.password, s.stop);
        let _ = std::thread::Builder::new().name("coop-log-send".into()).spawn(move || send_loop(server, &password, &sent, &stop, log));
    }
    format!("world log in {} ({})", dir.display(), if upload { "and sent to the host" } else { "not sent: REVIVED_LOG_UPLOAD=0" })
}

fn prune(dir: &Path, keep: usize) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    let mut files: Vec<(SystemTime, PathBuf)> = rd
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    files.sort();
    for (_, p) in files.iter().take(files.len().saturating_sub(keep)) {
        let _ = fs::remove_file(p);
    }
}

fn send_loop(server: IpAddr, password: &str, sent: &Mutex<Vec<Sent>>, stop: &AtomicBool, log: impl Fn(String)) {
    let (mut told, mut failing) = (false, false);
    while !stop.load(Relaxed) {
        std::thread::sleep(ROUND);
        let Some(port) = crate::game::SAVE_SYNC_IN.lock().ok().and_then(|g| g.as_ref().map(|s| s.1)).filter(|p| *p != 0) else { continue };
        let addr = SocketAddr::new(server, port);
        let mut files = sent.lock().map(|s| s.clone()).unwrap_or_default();
        for f in files.iter_mut() {
            match send_more(addr, password, f) {
                Ok(0) => {}
                Ok(_) => {
                    if !told {
                        told = true;
                        log(format!("logs: going to the host as {}", f.name));
                        if let Some(mut q) = (!server.is_loopback()).then(|| crate::game::COOP_ALERTS.lock().ok()).flatten() {
                            q.push("Your co-op logs are sent to the host".into());
                        }
                    }
                    failing = false;
                }
                Err(e) => {
                    if !failing {
                        failing = true;
                        log(format!("logs: can't send {} to the host: {e} (tried again every 2 s)", f.name));
                    }
                    // Refused (a full log): the other files may still go. Not reached: neither will they.
                    if e.kind() != io::ErrorKind::Other {
                        break;
                    }
                }
            }
        }
        if let Ok(mut s) = sent.lock() {
            for f in &files {
                if let Some(x) = s.iter_mut().find(|x| x.name == f.name) {
                    x.at = f.at;
                }
            }
        }
    }
}

/// Sends the next piece of `f`, if it has grown. Returns the bytes sent.
fn send_more(addr: SocketAddr, password: &str, f: &mut Sent) -> io::Result<usize> {
    let mut file = File::open(&f.path)?;
    let len = file.metadata()?.len();
    if len <= f.at {
        return Ok(0);
    }
    file.seek(SeekFrom::Start(f.at))?;
    let mut body = Vec::new();
    file.take(CHUNK_BYTES as u64).read_to_end(&mut body)?;
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(5))?;
    s.set_read_timeout(Some(Duration::from_secs(15)))?;
    s.set_write_timeout(Some(Duration::from_secs(15)))?;
    let auth = if password.is_empty() { String::new() } else { format!("X-Coop-Password: {password}\r\n") };
    write!(
        s,
        "POST /logs/append HTTP/1.1\r\nHost: {addr}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nX-Log-Name: {}\r\nX-Log-Offset: {}\r\n{auth}Connection: close\r\n\r\n",
        body.len(),
        f.name,
        f.at
    )?;
    send_paced(&mut s, &body, addr.ip())?;
    let mut resp = Vec::new();
    s.take(4096).read_to_end(&mut resp)?;
    let resp = String::from_utf8_lossy(&resp).into_owned();
    let (head, answer) = resp.split_once("\r\n\r\n").ok_or_else(|| io::Error::other("no answer"))?;
    let status = head.split_whitespace().nth(1).unwrap_or("");
    let has: Option<u64> = answer.trim().parse().ok();
    match (status, has) {
        // 409: the host has another length (it lost the file, or our last answer got lost): go on from there.
        ("200" | "409", Some(n)) => {
            f.at = n.min(len);
            Ok(body.len())
        }
        _ => Err(io::Error::other(format!("{status} {}", answer.trim()))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The real sender against the real server: the copy on the host ends up byte for byte the same, also after
    /// the host lost it.
    #[test]
    fn a_log_arrives_whole_at_the_host() {
        let tmp = std::env::temp_dir().join(format!("story-coop-log-send-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let h = revived_server::save_sync::spawn("127.0.0.1", 0, tmp.join("shared-save"), "pw".into(), 1, tx).unwrap();
        let path = tmp.join("local.jsonl");
        let mut want: Vec<u8> = (0..300_000u32).map(|i| b'a' + (i % 23) as u8).collect();
        fs::write(&path, &want).unwrap();
        let mut f = Sent { path: path.clone(), name: "friend-Bob-1-world-1.jsonl".into(), at: 0 };
        let drain = |f: &mut Sent| while send_more(h.addr, "pw", f).unwrap() > 0 {};
        drain(&mut f);
        let copy = tmp.join("logs").join(&f.name);
        assert!(fs::read(&copy).unwrap() == want);
        want.extend_from_slice(b"more\n");
        fs::write(&path, &want).unwrap();
        drain(&mut f);
        assert!(fs::read(&copy).unwrap() == want);
        fs::remove_file(&copy).unwrap();
        want.extend_from_slice(b"after the loss\n");
        fs::write(&path, &want).unwrap();
        drain(&mut f);
        assert!(fs::read(&copy).unwrap() == want);
        assert!(send_more(h.addr, "wrong", &mut Sent { at: 0, ..f.clone() }).is_err());
        h.stop();
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn what_goes_to_another_pc_leaves_room_for_the_game() {
        let body: Vec<u8> = (0..5 * PACED_PIECE + 7).map(|i| i as u8).collect();
        for (to, pauses) in [("127.0.0.1", 0), ("203.0.113.5", 6)] {
            let (mut out, t) = (Vec::new(), Instant::now());
            send_paced(&mut out, &body, to.parse().unwrap()).unwrap();
            assert!(out == body && t.elapsed() >= PACED_PAUSE * pauses, "{to}");
        }
    }

    #[test]
    fn names_are_plain() {
        assert_eq!(plain("Ali cucu../77"), "Alicucu77");
        assert_eq!(plain("žž"), "player");
        assert_eq!(json_str("a\"b\\c\n"), "\"a\\\"b\\\\c \"");
    }
}
