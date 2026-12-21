//! Story Co-op Shared Save Sync HTTP Server.
//!
//! Serves the canonical co-op savegame (`current.zip`) over TCP HTTP/1.1 on `save_sync_port`
//! (default UDP port + 1) so both Host and Friend always start from and stay synced with the
//! exact same baseline save and subsequent mission autosaves / manual saves.
//!
//! Endpoints:
//! - `GET /save/meta`     -> JSON `{ revision, title, sha256, size, updated_at, host_character }`
//! - `GET /save/download` -> raw ZIP (`0009000000000001/...`) with `X-Save-Revision` & `X-Save-Sha256`
//! - `POST /save/upload`  -> updates canonical save atomically, keeps rolling backups, notifies UDP server
//! - `POST /logs/append`  -> adds to a player's log in `logs/` next to the save folder (`X-Log-Name`,
//!   `X-Log-Offset`); answers the file's length, with 409 when the offset isn't that
//!
//! Authentication: when `password` is non-empty, requests must supply `X-Coop-Password: <password>`.

use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use revived_net::proto::{coop_role, hex32, safe_entry_name, sha256};

/// Maximum savegame ZIP size accepted by `/save/upload` (32 MiB; typical GTA VI saves are ~0.5–4 MiB).
pub const MAX_SAVE_BYTES: usize = 32 * 1024 * 1024;
/// Number of rolling backup ZIPs kept under `<save_dir>/backups/`.
pub const MAX_BACKUPS: usize = 20;
/// Cap concurrent HTTP worker threads so internet scanners on a port-forwarded port can't exhaust threads.
const MAX_CONCURRENT_REQS: usize = 8;
/// Of those, this many from one address that isn't playing: one stranger can't keep the friend out.
const MAX_PER_STRANGER: usize = 3;
/// A request's headers are all here this soon.
const HEADER_TIME: Duration = Duration::from_secs(10);
/// A body, or an answer, gets this long plus a second for every 32 KiB of it. Each read had its own 15 s, and one byte
/// now and then held a slot for good.
const BODY_TIME: Duration = Duration::from_secs(30);
const SLOWEST_BYTES_PER_S: u64 = 32 * 1024;

fn time_for(len: usize) -> Duration {
    BODY_TIME + Duration::from_secs(len as u64 / SLOWEST_BYTES_PER_S)
}

/// A stream that stops giving once its time is up, however the bytes trickle in.
struct Timed {
    stream: TcpStream,
    until: Instant,
}

impl Read for Timed {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.stream.set_read_timeout(Some(left.min(Duration::from_secs(15))))?;
        self.stream.read(buf)
    }
}

/// The save as both games' unpackers take it: a whole, uncompressed ZIP of `0009000000000001/...` with something in it
/// besides settings. Anything else, made the canonical save, failed every download after it.
fn check_save_zip(zip: &[u8]) -> Result<(), &'static str> {
    let u16_at = |p: usize| zip.get(p..p + 2).map(|b| usize::from(u16::from_le_bytes([b[0], b[1]])));
    let u32_at = |p: usize| zip.get(p..p + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
    if !zip.starts_with(b"PK\x03\x04") {
        return Err("payload is not a ZIP archive");
    }
    let end = zip
        .len()
        .checked_sub(22)
        .and_then(|last| (last.saturating_sub(65_535)..=last).rev().find(|&p| &zip[p..p + 4] == b"PK\x05\x06"))
        .ok_or("ZIP is cut off")?;
    let (Some(total), Some(cd_size), Some(cd_off)) = (u16_at(end + 10), u32_at(end + 12), u32_at(end + 16)) else {
        return Err("ZIP is cut off");
    };
    if cd_off.saturating_add(cd_size) > end {
        return Err("ZIP directory is out of bounds");
    }
    let (mut p, mut seen, mut story) = (cd_off, 0, false);
    while p + 46 <= cd_off + cd_size {
        if zip[p..p + 4] != *b"PK\x01\x02" {
            return Err("ZIP directory is damaged");
        }
        if u16_at(p + 10) != Some(0) {
            return Err("compressed ZIP entry");
        }
        let (size, name_len) = (u32_at(p + 20).unwrap_or(0), u16_at(p + 28).unwrap_or(0));
        let local = u32_at(p + 42).unwrap_or(0);
        let name = zip.get(p + 46..p + 46 + name_len).ok_or("ZIP directory is damaged")?;
        if zip.get(local..local.saturating_add(4)) != Some(b"PK\x03\x04") {
            return Err("ZIP entry is missing");
        }
        let data = local + 30 + u16_at(local + 26).unwrap_or(0) + u16_at(local + 28).unwrap_or(0);
        if data.saturating_add(size) > cd_off {
            return Err("ZIP entry is cut off");
        }
        let name = String::from_utf8_lossy(name).replace('\\', "/");
        if !safe_entry_name(&name) {
            return Err("unsafe ZIP entry name");
        }
        let mut parts = name.split('/');
        story |= parts.next() == Some("0009000000000001")
            && parts.next().is_some()
            && parts.next().is_some_and(|c| !c.starts_with("SettingsProfileSettings"))
            && parts.next().is_some();
        seen += 1;
        p += 46 + name_len + u16_at(p + 30).unwrap_or(0) + u16_at(p + 32).unwrap_or(0);
    }
    if seen != total || !story {
        return Err("ZIP holds no save");
    }
    Ok(())
}
/// Players' logs: the largest piece, the largest file, and the files kept (the oldest go first).
const MAX_LOG_PIECE: usize = 1024 * 1024;
const MAX_LOG_BYTES: u64 = 64 * 1024 * 1024;
const MAX_LOG_FILES: usize = 60;
/// A save goes to a player who is in the game in pieces of this size with this pause between them (320 KB/s). Sent as
/// fast as it would go, the save of every minute filled the host's uplink for up to half a second, and the game's own
/// packets waited behind it.
const PACED_PIECE: usize = 8 * 1024;
const PACED_PAUSE: Duration = Duration::from_millis(25);
/// Cap HTTP request header size/lines so malformed requests can never OOM the server.
const MAX_HEADER_LINES: usize = 64;
const MAX_HEADER_BYTES: usize = 8192;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveMeta {
    pub revision: u32,
    pub title: String,
    pub sha256: String,
    pub size: usize,
    pub updated_at: u64,
    pub host_character: u8,
}

impl SaveMeta {
    pub fn to_json(&self) -> String {
        format!(
            "{{\n  \"revision\": {},\n  \"title\": \"{}\",\n  \"sha256\": \"{}\",\n  \"size\": {},\n  \"updated_at\": {},\n  \"host_character\": \"{}\"\n}}\n",
            self.revision,
            escape_json(&self.title),
            self.sha256,
            self.size,
            self.updated_at,
            coop_role::name(self.host_character).to_ascii_lowercase(),
        )
    }

    fn parse_meta_file(text: &str, host_character: u8) -> Option<Self> {
        let rev = json_u64(text, "revision")? as u32;
        let title = json_str(text, "title").unwrap_or_else(|| "Shared Save".into());
        let sha = json_str(text, "sha256")?;
        let size = json_u64(text, "size").unwrap_or(0) as usize;
        let updated_at = json_u64(text, "updated_at").unwrap_or(0);
        Some(Self { revision: rev, title, sha256: sha, size, updated_at, host_character })
    }
}

fn escape_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

fn json_str(text: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let at = text.find(&needle)?;
    let rest = &text[at + needle.len()..];
    let colon = rest.find(':')?;
    let rest = rest[colon + 1..].trim_start();
    let rest = rest.strip_prefix('"')?;
    let mut out = String::new();
    let mut esc = false;
    for c in rest.chars() {
        if esc {
            match c {
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                other => out.push(other),
            }
            esc = false;
        } else if c == '\\' {
            esc = true;
        } else if c == '"' {
            return Some(out);
        } else {
            out.push(c);
        }
    }
    None
}

fn json_u64(text: &str, key: &str) -> Option<u64> {
    let needle = format!("\"{key}\"");
    let at = text.find(&needle)?;
    let rest = &text[at + needle.len()..];
    let colon = rest.find(':')?;
    let digits: String = rest[colon + 1..].trim_start().chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// On-disk canonical save store with rolling backups.
pub struct SaveStore {
    dir: PathBuf,
    host_character: u8,
    meta: SaveMeta,
}

impl SaveStore {
    /// Opens or initializes `<dir>`: if `current.zip` is missing and `baseline-save.zip` exists,
    /// copies the baseline into `current.zip`.
    pub fn open(dir: impl AsRef<Path>, host_character: u8) -> io::Result<Self> {
        let dir = dir.as_ref().to_path_buf();
        fs::create_dir_all(&dir)?;
        let current = dir.join("current.zip");
        let baseline = dir.join("baseline-save.zip");
        if !current.is_file() && baseline.is_file() {
            fs::copy(&baseline, &current)?;
        }
        let meta_path = dir.join("meta.json");
        let mut meta = fs::read_to_string(&meta_path)
            .ok()
            .and_then(|t| SaveMeta::parse_meta_file(&t, host_character))
            .unwrap_or(SaveMeta {
                revision: 0,
                title: "Shared Story Save".into(),
                sha256: String::new(),
                size: 0,
                updated_at: unix_now(),
                host_character,
            });
        if current.is_file() {
            let bytes = fs::read(&current)?;
            let digest = hex32(&sha256(&bytes));
            if meta.revision == 0 || meta.sha256 != digest || meta.size != bytes.len() {
                if meta.revision > 0 && meta.sha256 != digest {
                    meta.revision = meta.revision.saturating_add(1);
                } else {
                    meta.revision = meta.revision.max(1);
                }
                if let Some(detected) = detect_zip_story_title(&bytes) {
                    meta.title = detected;
                }
                meta.sha256 = digest;
                meta.size = bytes.len();
                meta.updated_at = unix_now();
                fs::write(&meta_path, meta.to_json())?;
            }
        }
        Ok(Self { dir, host_character, meta })
    }

    pub fn meta(&self) -> SaveMeta {
        self.meta.clone()
    }

    pub fn read_zip(&self) -> io::Result<Vec<u8>> {
        fs::read(self.dir.join("current.zip"))
    }

    /// Atomically replaces `current.zip` if `bytes` is a valid ZIP and differs from the stored SHA-256.
    /// Returns `(changed, new_meta)`.
    pub fn store_zip(&mut self, bytes: &[u8], title: Option<&str>) -> io::Result<(bool, SaveMeta)> {
        check_save_zip(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        if bytes.len() > MAX_SAVE_BYTES {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "save archive exceeds 32 MiB limit"));
        }
        let digest = hex32(&sha256(bytes));
        if digest == self.meta.sha256 && self.dir.join("current.zip").is_file() {
            return Ok((false, self.meta.clone()));
        }
        let next_rev = self.meta.revision.saturating_add(1);
        let tmp = self.dir.join("current.zip.tmp");
        let cur = self.dir.join("current.zip");
        fs::write(&tmp, bytes)?;
        rename_over(&tmp, &cur)?;

        // Rolling backup
        let backups = self.dir.join("backups");
        let _ = fs::create_dir_all(&backups);
        let _ = fs::write(backups.join(format!("rev-{next_rev:04}.zip")), bytes);
        prune_backups(&backups);

        let clean_title = title
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(|t| t.chars().take(60).collect::<String>())
            .unwrap_or_else(|| self.meta.title.clone());
        self.meta = SaveMeta {
            revision: next_rev,
            title: clean_title,
            sha256: digest,
            size: bytes.len(),
            updated_at: unix_now(),
            host_character: self.host_character,
        };
        // The save is in: without its description (made good at the next start) it still is to be told to the others.
        let meta_tmp = self.dir.join("meta.json.tmp");
        if let Err(e) = fs::write(&meta_tmp, self.meta.to_json()).and_then(|()| rename_over(&meta_tmp, &self.dir.join("meta.json"))) {
            eprintln!("save-sync: can't write meta.json: {e}");
        }
        Ok((true, self.meta.clone()))
    }
}

/// The launcher and virus scanners have these files open for a moment now and then.
fn rename_over(from: &Path, to: &Path) -> io::Result<()> {
    for _ in 0..10 {
        if fs::rename(from, to).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    fs::rename(from, to)
}

fn prune_backups(dir: &Path) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    // Ours alone: the launcher and the host's script keep their own copies in here. By number: by name, revision 10000
    // came before 9999.
    let mut files: Vec<(u32, PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let rev = e.file_name().to_string_lossy().strip_prefix("rev-")?.strip_suffix(".zip")?.parse().ok()?;
            Some((rev, e.path()))
        })
        .collect();
    files.sort();
    if files.len() > MAX_BACKUPS {
        for (_, old) in &files[..files.len() - MAX_BACKUPS] {
            let _ = fs::remove_file(old);
        }
    }
}

pub struct SaveSyncHandle {
    pub addr: SocketAddr,
    pub initial_meta: SaveMeta,
    allowed_uploader: Arc<Mutex<Option<IpAddr>>>,
    players: Arc<Mutex<Vec<IpAddr>>>,
    stop: Arc<AtomicBool>,
}

impl SaveSyncHandle {
    /// The connected players' addresses: they (and this PC) may send logs.
    pub fn set_players(&self, ips: Vec<IpAddr>) {
        if let Ok(mut g) = self.players.lock() {
            *g = ips;
        }
    }

    /// Updates which non-loopback client IP is currently allowed to `POST /save/upload`
    /// (always synced with the UDP server's active `story_host_id` IP).
    pub fn set_allowed_uploader(&self, ip: Option<IpAddr>) {
        if let Ok(mut g) = self.allowed_uploader.lock() {
            *g = ip;
        }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// The folder for players' logs; its lock keeps two pieces of one file from crossing.
struct LogStore(Mutex<PathBuf>);

impl LogStore {
    /// Adds `piece` to `name` if it starts at `offset`. `Ok((taken, length now))`.
    fn append(&self, name: &str, offset: u64, piece: &[u8]) -> io::Result<(bool, u64)> {
        if !log_name_ok(name) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "bad log name"));
        }
        let dir: MutexGuard<PathBuf> = self.0.lock().map_err(|_| io::Error::other("lock"))?;
        fs::create_dir_all(&*dir)?;
        let path = dir.join(name);
        let len = fs::metadata(&path).map_or(0, |m| m.len());
        if offset != len {
            return Ok((false, len));
        }
        if len + piece.len() as u64 > MAX_LOG_BYTES {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "log is full"));
        }
        if len == 0 {
            prune_logs(&dir);
            println!("logs: receiving {name}");
        }
        fs::OpenOptions::new().create(true).append(true).open(&path)?.write_all(piece)?;
        Ok((true, len + piece.len() as u64))
    }
}

/// `host-...` or `friend-...`, plain characters, `.log` or `.jsonl`: nothing that could leave the folder.
fn log_name_ok(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".log").or_else(|| name.strip_suffix(".jsonl")) else { return false };
    name.len() <= 96
        && (stem.starts_with("host-") || stem.starts_with("friend-"))
        && stem.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

fn prune_logs(dir: &Path) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    let mut files: Vec<_> = rd
        .flatten()
        .filter(|e| log_name_ok(&e.file_name().to_string_lossy()))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    files.sort();
    for (_, p) in files.iter().take((files.len() + 1).saturating_sub(MAX_LOG_FILES)) {
        let _ = fs::remove_file(p);
    }
}

struct ActiveGuard(Arc<Mutex<Vec<(IpAddr, bool)>>>, (IpAddr, bool));
impl Drop for ActiveGuard {
    fn drop(&mut self) {
        if let Ok(mut a) = self.0.lock() {
            if let Some(i) = a.iter().position(|e| *e == self.1) {
                a.swap_remove(i);
            }
        }
    }
}

/// Spawns the Save Sync HTTP server on a background thread.
/// Whenever a new save revision is uploaded, sends `(revision, title)` on `on_update`.
pub fn spawn(
    bind: &str,
    port: u16,
    save_dir: impl AsRef<Path>,
    password: String,
    host_character: u8,
    on_update: Sender<(u32, String)>,
) -> io::Result<SaveSyncHandle> {
    let logs = Arc::new(LogStore(Mutex::new(save_dir.as_ref().parent().unwrap_or(Path::new("")).join("logs"))));
    let store = SaveStore::open(save_dir, host_character)?;
    let initial_meta = store.meta();
    let listener = TcpListener::bind((bind, port))?;
    listener.set_nonblocking(true)?;
    let addr = listener.local_addr()?;
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let shared = Arc::new(Mutex::new(store));
    let allowed_uploader: Arc<Mutex<Option<IpAddr>>> = Arc::new(Mutex::new(None));
    let allowed_bg = Arc::clone(&allowed_uploader);
    let players: Arc<Mutex<Vec<IpAddr>>> = Arc::default();
    let players_bg = Arc::clone(&players);
    // Who has a request open: their address, and whether they are playing (or this PC).
    let active: Arc<Mutex<Vec<(IpAddr, bool)>>> = Arc::default();

    std::thread::Builder::new().name("save-sync".into()).spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, peer)) => {
                    let playing = players_bg.lock().is_ok_and(|g| g.contains(&peer.ip()));
                    let known = peer.ip().is_loopback() || playing;
                    // Players and strangers each have their own slots.
                    let taken = active.lock().is_ok_and(|mut a| {
                        let full = a.iter().filter(|(_, k)| *k == known).count() >= MAX_CONCURRENT_REQS
                            || (!known && a.iter().filter(|(ip, _)| *ip == peer.ip()).count() >= MAX_PER_STRANGER);
                        if !full {
                            a.push((peer.ip(), known));
                        }
                        !full
                    });
                    if !taken {
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
                        let _ = write_resp(&mut stream, "503 Service Unavailable", "text/plain", &[], b"busy\n");
                        continue;
                    }
                    let shared = Arc::clone(&shared);
                    let password = password.clone();
                    let on_update = on_update.clone();
                    let allowed = Arc::clone(&allowed_bg);
                    let logs = Arc::clone(&logs);
                    let paced = playing && !peer.ip().is_loopback();
                    let guard = ActiveGuard(Arc::clone(&active), (peer.ip(), known));
                    // (A thread that can't be started drops the closure, and the guard with it.)
                    let _ = std::thread::Builder::new().name("save-sync-req".into()).spawn(move || {
                        let _guard = guard;
                        let _ = handle_client(stream, peer.ip(), &allowed, &shared, known.then_some(&*logs), paced, &password, &on_update);
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(100)),
            }
        }
    })?;

    Ok(SaveSyncHandle { addr, initial_meta, allowed_uploader, players, stop })
}

fn read_bounded_line(reader: &mut BufReader<Timed>, max_bytes: usize) -> io::Result<Option<String>> {
    let mut buf = Vec::new();
    let mut limited = Read::take(reader, max_bytes as u64);
    let n = limited.read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Ok(None);
    }
    if n == max_bytes && !buf.ends_with(b"\n") {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "header line too long"));
    }
    Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
}

fn handle_client(
    stream: TcpStream,
    peer_ip: IpAddr,
    allowed_uploader: &Mutex<Option<IpAddr>>,
    shared: &Arc<Mutex<SaveStore>>,
    logs: Option<&LogStore>,
    paced: bool,
    password: &str,
    on_update: &Sender<(u32, String)>,
) -> io::Result<()> {
    // On Windows an accepted socket takes over the listener's non-blocking mode: a read then fails as soon as
    // the next packet isn't there yet, and the timeouts below don't apply.
    stream.set_nonblocking(false)?;
    let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));
    let mut reader = BufReader::new(Timed { stream: stream.try_clone()?, until: Instant::now() + HEADER_TIME });
    let mut stream = stream;

    let Some(req_line) = read_bounded_line(&mut reader, 1024)? else {
        return Ok(());
    };
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_path = parts.next().unwrap_or("");
    let path = raw_path.split('?').next().unwrap_or(raw_path);

    let mut content_len: usize = 0;
    let mut auth_pw = String::new();
    let mut save_title: Option<String> = None;
    let (mut log_name, mut log_offset) = (String::new(), 0u64);
    let mut header_bytes = req_line.len();

    for _ in 0..MAX_HEADER_LINES {
        let Some(line) = read_bounded_line(&mut reader, 1024)? else { break };
        header_bytes += line.len();
        if header_bytes > MAX_HEADER_BYTES {
            return write_resp(&mut stream, "431 Request Header Fields Too Large", "text/plain", &[], b"headers too large\n");
        }
        if line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            let k = k.trim().to_ascii_lowercase();
            let v = v.trim();
            match k.as_str() {
                "content-length" => content_len = v.parse().unwrap_or(0),
                "x-coop-password" => auth_pw = v.to_string(),
                "x-log-name" => log_name = v.to_string(),
                "x-log-offset" => log_offset = v.parse().unwrap_or(0),
                "x-save-title" => save_title = Some(v.to_string()),
                _ => {}
            }
        }
    }

    if !password.is_empty() && auth_pw != password {
        return write_resp(&mut stream, "403 Forbidden", "text/plain", &[], b"invalid password\n");
    }

    match (method, path) {
        ("GET", "/save/meta") => {
            let meta = shared.lock().map_err(|_| io::Error::other("lock"))?.meta();
            write_resp(&mut stream, "200 OK", "application/json", &[], meta.to_json().as_bytes())
        }
        ("GET", "/save/download") => {
            let (meta, bytes) = {
                let s = shared.lock().map_err(|_| io::Error::other("lock"))?;
                (s.meta(), s.read_zip())
            };
            match bytes {
                Ok(data) => {
                    let rev = meta.revision.to_string();
                    let headers = [
                        ("X-Save-Revision", rev.as_str()),
                        ("X-Save-Sha256", meta.sha256.as_str()),
                        ("X-Save-Title", meta.title.as_str()),
                    ];
                    write_head(&mut stream, "200 OK", "application/zip", &headers, data.len())?;
                    write_body(&mut stream, &data, paced)
                }
                Err(_) => write_resp(&mut stream, "404 Not Found", "text/plain", &[], b"no shared save yet\n"),
            }
        }
        ("POST", "/save/upload") => {
            // Only the connected Story Host, at this PC or not: behind a tunnel or a proxy everybody comes from
            // loopback. Asked again once the body is here, as the host may have changed while it was on the way.
            let may_upload = || allowed_uploader.lock().is_ok_and(|g| *g == Some(peer_ip));
            if !may_upload() {
                return write_resp(&mut stream, "403 Forbidden", "text/plain", &[], b"only active Story Host may upload\n");
            }
            if content_len == 0 || content_len > MAX_SAVE_BYTES {
                return write_resp(&mut stream, "400 Bad Request", "text/plain", &[], b"invalid content length\n");
            }
            let mut body = vec![0u8; content_len];
            reader.get_mut().until = Instant::now() + time_for(content_len);
            reader.read_exact(&mut body)?;
            let res = {
                let mut s = shared.lock().map_err(|_| io::Error::other("lock"))?;
                if !may_upload() {
                    drop(s);
                    return write_resp(&mut stream, "403 Forbidden", "text/plain", &[], b"only active Story Host may upload\n");
                }
                s.store_zip(&body, save_title.as_deref())
            };
            match res {
                Ok((changed, meta)) => {
                    if changed {
                        let _ = on_update.send((meta.revision, meta.title.clone()));
                    }
                    write_resp(&mut stream, "200 OK", "application/json", &[], meta.to_json().as_bytes())
                }
                Err(e) => write_resp(&mut stream, "400 Bad Request", "text/plain", &[], format!("{e}\n").as_bytes()),
            }
        }
        ("POST", "/logs/append") => {
            let Some(logs) = logs else {
                return write_resp(&mut stream, "403 Forbidden", "text/plain", &[], b"only connected players may send logs\n");
            };
            if content_len > MAX_LOG_PIECE {
                return write_resp(&mut stream, "413 Content Too Large", "text/plain", &[], b"piece too large\n");
            }
            let mut piece = vec![0u8; content_len];
            reader.get_mut().until = Instant::now() + time_for(content_len);
            reader.read_exact(&mut piece)?;
            match logs.append(&log_name, log_offset, &piece) {
                Ok((taken, len)) => {
                    let status = if taken { "200 OK" } else { "409 Conflict" };
                    write_resp(&mut stream, status, "text/plain", &[], format!("{len}\n").as_bytes())
                }
                Err(e) => write_resp(&mut stream, "400 Bad Request", "text/plain", &[], format!("{e}\n").as_bytes()),
            }
        }
        _ => write_resp(&mut stream, "404 Not Found", "text/plain", &[], b"not found\n"),
    }
}

fn write_resp(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    extra: &[(&str, &str)],
    body: &[u8],
) -> io::Result<()> {
    write_head(stream, status, content_type, extra, body.len())?;
    write_body(stream, body, false)
}

fn write_head(stream: &mut TcpStream, status: &str, content_type: &str, extra: &[(&str, &str)], len: usize) -> io::Result<()> {
    write!(stream, "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {len}\r\nConnection: close\r\n")?;
    for (k, v) in extra {
        write!(stream, "{k}: {v}\r\n")?;
    }
    stream.write_all(b"\r\n")
}

fn write_body(stream: &mut impl Write, body: &[u8], paced: bool) -> io::Result<()> {
    // A reader that takes a little now and then must not hold the slot for good either.
    let until = Instant::now() + time_for(body.len());
    for piece in body.chunks(PACED_PIECE) {
        if Instant::now() > until {
            return Err(io::ErrorKind::TimedOut.into());
        }
        stream.write_all(piece)?;
        stream.flush()?;
        if paced {
            std::thread::sleep(PACED_PAUSE);
        }
    }
    Ok(())
}

/// Scans a STORE ZIP archive for `SARC*/v<N>/0` `ASAV` headers and returns the mission title.
fn detect_zip_story_title(zip_bytes: &[u8]) -> Option<String> {
    let min_eocd = zip_bytes.len().saturating_sub(65_557);
    if zip_bytes.len() < 22 {
        return None;
    }
    for pos in (min_eocd..=zip_bytes.len() - 22).rev() {
        if &zip_bytes[pos..pos + 4] != b"PK\x05\x06" {
            continue;
        }
        let cd_size = u32::from_le_bytes(zip_bytes[pos + 12..pos + 16].try_into().unwrap()) as usize;
        let cd_off = u32::from_le_bytes(zip_bytes[pos + 16..pos + 20].try_into().unwrap()) as usize;
        if cd_off.saturating_add(cd_size) > pos {
            continue;
        }
        let mut p = cd_off;
        let cd_end = cd_off + cd_size;
        let mut best: Option<(u32, String)> = None;
        while p + 46 <= cd_end && &zip_bytes[p..p + 4] == b"PK\x01\x02" {
            let method = u16::from_le_bytes(zip_bytes[p + 10..p + 12].try_into().unwrap());
            let dos_dt = u32::from_le_bytes([zip_bytes[p + 12], zip_bytes[p + 13], zip_bytes[p + 14], zip_bytes[p + 15]]);
            let comp_sz = u32::from_le_bytes(zip_bytes[p + 20..p + 24].try_into().unwrap()) as usize;
            let name_len = u16::from_le_bytes(zip_bytes[p + 28..p + 30].try_into().unwrap()) as usize;
            let extra_len = u16::from_le_bytes(zip_bytes[p + 30..p + 32].try_into().unwrap()) as usize;
            let comment_len = u16::from_le_bytes(zip_bytes[p + 32..p + 34].try_into().unwrap()) as usize;
            let local_off = u32::from_le_bytes(zip_bytes[p + 42..p + 46].try_into().unwrap()) as usize;
            let name_end = p + 46 + name_len;
            let next_cd = name_end + extra_len + comment_len;
            if next_cd > cd_end {
                break;
            }
            if method == 0 && comp_sz >= 44 && local_off + 30 <= zip_bytes.len() {
                let name = String::from_utf8_lossy(&zip_bytes[p + 46..name_end]).replace('\\', "/");
                if name.contains("/SARC") && name.ends_with("/0") {
                    let lh_nlen = u16::from_le_bytes(zip_bytes[local_off + 26..local_off + 28].try_into().unwrap()) as usize;
                    let lh_elen = u16::from_le_bytes(zip_bytes[local_off + 28..local_off + 30].try_into().unwrap()) as usize;
                    let ds = local_off + 30 + lh_nlen + lh_elen;
                    let de = ds.saturating_add(comp_sz.min(320));
                    if de <= zip_bytes.len() && &zip_bytes[ds..ds + 4] == b"ASAV" {
                        let units: Vec<u16> = zip_bytes[ds + 40..de]
                            .chunks_exact(2)
                            .map(|c| u16::from_le_bytes([c[0], c[1]]))
                            .take_while(|&u| u != 0)
                            .take(60)
                            .collect();
                        let t = String::from_utf16_lossy(&units).trim().to_string();
                        if !t.is_empty() && best.as_ref().is_none_or(|(bdt, _)| dos_dt >= *bdt) {
                            best = Some((dos_dt, t));
                        }
                    }
                }
            }
            p = next_cd;
        }
        return best.map(|(_, t)| t);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    fn http_req(addr: SocketAddr, req: &[u8]) -> (String, Vec<u8>) {
        let mut s = TcpStream::connect(addr).unwrap();
        s.write_all(req).unwrap();
        let mut raw = Vec::new();
        s.read_to_end(&mut raw).unwrap();
        let sep = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        (String::from_utf8_lossy(&raw[..sep]).into_owned(), raw[sep + 4..].to_vec())
    }

    /// One stored file in a ZIP.
    fn save_zip(name: &str, data: &[u8]) -> Vec<u8> {
        let (n, d) = ((name.len() as u16).to_le_bytes(), (data.len() as u32).to_le_bytes());
        let mut z = b"PK\x03\x04".to_vec();
        z.extend([0; 14]);
        z.extend(d);
        z.extend(d);
        z.extend(n);
        z.extend([0; 2]);
        z.extend(name.as_bytes());
        z.extend(data);
        let at = z.len() as u32;
        z.extend(b"PK\x01\x02");
        z.extend([0; 16]);
        z.extend(d);
        z.extend(d);
        z.extend(n);
        z.extend([0; 16]);
        z.extend(name.as_bytes());
        let size = z.len() as u32 - at;
        z.extend(b"PK\x05\x06");
        z.extend([0, 0, 0, 0, 1, 0, 1, 0]);
        z.extend(size.to_le_bytes());
        z.extend(at.to_le_bytes());
        z.extend([0; 2]);
        z
    }

    #[test]
    fn only_a_whole_save_is_taken() {
        let good = save_zip("0009000000000001/cfg/SARC0005~a/v1/0", b"data");
        assert_eq!(check_save_zip(&good), Ok(()));
        assert!(check_save_zip(b"PK\x03\x04junk").is_err());
        assert!(check_save_zip(&good[..good.len() - 1]).is_err(), "cut off");
        assert!(check_save_zip(&save_zip("0009000000000001/cfg/SettingsProfileSettings~b/v1/0", b"x")).is_err(), "settings only");
        assert!(check_save_zip(&save_zip("elsewhere/file", b"x")).is_err());
        let mut packed = good.clone();
        let at = packed.len() - 22 - (46 + 36);
        packed[at + 10] = 8;
        assert!(check_save_zip(&packed).is_err(), "compressed");
    }

    #[test]
    fn backups_are_dropped_oldest_first_and_only_ours() {
        let tmp = std::env::temp_dir().join(format!("story-coop-prune-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        for rev in 9_990..9_990 + MAX_BACKUPS as u32 + 2 {
            fs::write(tmp.join(format!("rev-{rev:04}.zip")), b"x").unwrap();
        }
        fs::write(tmp.join("before-switch-1.zip"), b"x").unwrap();
        prune_backups(&tmp);
        assert!(!tmp.join("rev-9990.zip").exists() && !tmp.join("rev-9991.zip").exists());
        assert!(tmp.join("rev-9992.zip").exists() && tmp.join("rev-10011.zip").exists());
        assert!(tmp.join("before-switch-1.zip").exists());
        let _ = fs::remove_dir_all(&tmp);
    }

    /// Somebody reads `meta.json` while a save comes in: the save was taken, but the friend never heard of it.
    #[cfg(windows)]
    #[test]
    fn a_save_is_news_also_when_its_description_cannot_be_written() {
        use std::os::windows::fs::OpenOptionsExt;
        let tmp = std::env::temp_dir().join(format!("story-coop-meta-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let name = "0009000000000001/cfg/SARC0005~a/v1/0";
        let mut store = SaveStore::open(&tmp, coop_role::JASON).unwrap();
        assert!(store.store_zip(&save_zip(name, b"one"), None).unwrap().0);
        let held = fs::OpenOptions::new().read(true).share_mode(1).open(tmp.join("meta.json")).unwrap();
        let (changed, meta) = store.store_zip(&save_zip(name, b"two"), None).unwrap();
        assert!(changed && meta.revision == 2);
        drop(held);
        assert_eq!(SaveStore::open(&tmp, coop_role::JASON).unwrap().meta().revision, 2, "made good at the next start");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn one_stranger_cannot_take_every_slot() {
        // Loopback counts as a player here, so the rule for strangers is checked on the slot list itself.
        let tmp = std::env::temp_dir().join(format!("story-coop-slots-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let (tx, _rx) = channel();
        let handle = spawn("127.0.0.1", 0, tmp.join("shared-save"), String::new(), coop_role::JASON, tx).unwrap();
        let held: Vec<TcpStream> = (0..MAX_CONCURRENT_REQS).map(|_| TcpStream::connect(handle.addr).unwrap()).collect();
        std::thread::sleep(Duration::from_millis(300));
        // (It is turned away unread: a request sent to it could end in a reset before the answer is in.)
        let mut turned_away = String::new();
        TcpStream::connect(handle.addr).unwrap().read_to_string(&mut turned_away).unwrap();
        assert!(turned_away.starts_with("HTTP/1.1 503"), "{turned_away}");
        drop(held);
        std::thread::sleep(Duration::from_millis(300));
        let (hdr, _) = http_req(handle.addr, b"GET /save/meta HTTP/1.1\r\n\r\n");
        assert!(hdr.starts_with("HTTP/1.1 200"), "free again: {hdr}");
        handle.stop();
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn logs_only_grow_and_stay_in_their_folder() {
        let tmp = std::env::temp_dir().join(format!("story-coop-logs-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let logs = LogStore(Mutex::new(tmp.join("logs")));
        let name = "friend-Bob-17-world-1.jsonl";
        assert_eq!(logs.append(name, 0, b"one\n").unwrap(), (true, 4));
        assert_eq!(logs.append(name, 0, b"one\n").unwrap(), (false, 4), "sent twice");
        assert_eq!(logs.append(name, 4, b"two\n").unwrap(), (true, 8));
        assert_eq!(fs::read(tmp.join("logs").join(name)).unwrap(), b"one\ntwo\n");
        for bad in ["", "friend-a.exe", "friend-../x.log", "friend-a\\b.log", "other-a.log", "friend-a:b.log", "C:friend-.log"] {
            assert!(logs.append(bad, 0, b"x").is_err(), "{bad}");
        }
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn a_save_for_someone_who_plays_goes_out_slowly_and_whole() {
        let body: Vec<u8> = (0..100_000u32).map(|i| i as u8).collect();
        let (mut paced, mut fast) = (Vec::new(), Vec::new());
        let t = std::time::Instant::now();
        write_body(&mut paced, &body, true).unwrap();
        assert!(t.elapsed() >= PACED_PAUSE * 12, "{:?} for 13 pieces", t.elapsed());
        write_body(&mut fast, &body, false).unwrap();
        assert!(paced == body && fast == body);
    }

    /// Over a network a body arrives in pieces with gaps between them. Here the two games were on one PC in every
    /// other test, and a friend's log stopped arriving after its first pieces.
    #[test]
    fn a_body_that_arrives_in_pieces_is_taken_whole() {
        let tmp = std::env::temp_dir().join(format!("story-coop-pieces-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let (tx, _rx) = channel();
        let handle = spawn("127.0.0.1", 0, tmp.join("shared-save"), String::new(), coop_role::JASON, tx).unwrap();
        let mut s = TcpStream::connect(handle.addr).unwrap();
        s.write_all(b"POST /logs/append HTTP/1.1\r\nX-Log-Name: friend-a-1-mod.log\r\nX-Log-Offset: 0\r\nContent-Length: 8\r\n\r\nhalf").unwrap();
        std::thread::sleep(Duration::from_millis(300));
        s.write_all(b"rest").unwrap();
        let mut answer = String::new();
        s.read_to_string(&mut answer).unwrap();
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer:?}");
        assert_eq!(fs::read(tmp.join("logs").join("friend-a-1-mod.log")).unwrap(), b"halfrest");
        handle.stop();
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn meta_download_upload_and_auth() {
        let tmp = std::env::temp_dir().join(format!("story-coop-save-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let fake_zip_1 = &save_zip("0009000000000001/cfg/SARC0005~a/v1/0", b"baseline-content-v1");
        fs::write(tmp.join("baseline-save.zip"), fake_zip_1).unwrap();

        let (tx, rx) = channel();
        let handle = spawn("127.0.0.1", 0, &tmp, "secret".into(), coop_role::JASON, tx).unwrap();
        assert_eq!(handle.initial_meta.revision, 1);

        // Wrong password refused
        let (hdr, _) = http_req(handle.addr, b"GET /save/meta HTTP/1.1\r\nHost: x\r\n\r\n");
        assert!(hdr.starts_with("HTTP/1.1 403"));

        // Download baseline
        let (hdr, body) = http_req(
            handle.addr,
            b"GET /save/download HTTP/1.1\r\nHost: x\r\nX-Coop-Password: secret\r\n\r\n",
        );
        assert!(hdr.starts_with("HTTP/1.1 200"));
        assert_eq!(&body, fake_zip_1);

        // Upload new revision
        let fake_zip_2 = &save_zip("0009000000000001/cfg/SARC0005~a/v2/0", b"updated-mission-v2");
        let mut req = format!(
            "POST /save/upload HTTP/1.1\r\nHost: x\r\nX-Coop-Password: secret\r\nX-Save-Title: Mission 2\r\nContent-Length: {}\r\n\r\n",
            fake_zip_2.len()
        )
        .into_bytes();
        req.extend_from_slice(fake_zip_2);
        let (hdr, _) = http_req(handle.addr, &req);
        assert!(hdr.starts_with("HTTP/1.1 403"), "from this PC, but not the Story Host: {hdr}");
        handle.set_allowed_uploader(Some(handle.addr.ip()));
        let (hdr, body) = http_req(handle.addr, &req);
        assert!(hdr.starts_with("HTTP/1.1 200"));
        let body_str = String::from_utf8_lossy(&body);
        assert!(body_str.contains("\"revision\": 2"));
        assert!(body_str.contains("Mission 2"));
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), (2, "Mission 2".into()));

        // Duplicate upload is a no-op (stays rev 2)
        let (hdr2, body2) = http_req(handle.addr, &req);
        assert!(hdr2.starts_with("HTTP/1.1 200"));
        assert!(String::from_utf8_lossy(&body2).contains("\"revision\": 2"));

        handle.stop();
        let _ = fs::remove_dir_all(&tmp);
    }
}
