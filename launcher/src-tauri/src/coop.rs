//! Upgrade GT(a): online Story Co-op, after Story Co-op 0.9.5 (voidlab5/story_coop_mode, GPL-3.0-or-later),
//! with our own build of its game DLL (`mods\story-coop.dll`) and server (`coop\story-coop-server.exe`).
//!
//! - **Host**: the host plays on their own save, as always. At Play the launcher copies that save (once
//!   more into `coop\backups`, then packed, settings left out) into the server's `shared-save\current.zip`,
//!   starts the server (UDP 7777, save sync TCP 7778, the password) and starts the game connected to it.
//!   Every save the host makes goes to the server from inside the game. The server stops with the game.
//! - **Join**: the launcher downloads the host's save (password, SHA-256 checked) and puts it in place of
//!   the friend's own; the first time their own saves go to `coop\personal\` (Restore puts them back).
//!   Their settings container stays theirs.
//!
//! The server is not announced anywhere: it is reached by its address (Tailscale's 100.x), with the
//! password. Both players need the same build of the DLL and server.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::config::Config;

/// The save folder of the title's one local user, under `<data>\7952987A\saves\`.
pub const USER: &str = "0009000000000001";
/// Beside the saves while they are a co-op copy (Join), so the friend's own are backed up only once.
const MARKER: &str = ".story-coop-active";
pub const GAME_PORT: u16 = 7777;
pub const SYNC_PORT: u16 = 7778;
const KEPT: usize = 5;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CoopConfig {
    /// "off", "host" or "join".
    pub mode: String,
    pub name: String,
    pub password: String,
    /// Join: the host's address (their Tailscale 100.x).
    pub host: String,
    /// Host: "jason" or "lucia" (the protagonist they start as).
    pub character: String,
    /// Host: both play the same protagonist.
    pub same_character: bool,
    /// Off: the mod's F8 menu works when playing alone too.
    pub alone: bool,
}

impl Default for CoopConfig {
    fn default() -> Self {
        Self {
            mode: "off".into(),
            name: String::new(),
            password: String::new(),
            host: String::new(),
            character: "jason".into(),
            same_character: true,
            alone: true,
        }
    }
}

impl CoopConfig {
    pub fn on(&self) -> bool {
        matches!(self.mode.as_str(), "host" | "join")
    }
}

pub fn saves_root(config: &Config) -> PathBuf {
    config.paths.data_dir.join("7952987A").join("saves")
}

/// The launcher's own co-op folder (`%APPDATA%\app.upgradegta.launcher\coop`).
pub fn coop_dir(base: &Path) -> PathBuf {
    base.join("coop")
}

/// What a Play in co-op needs: the game's variables, and the server to stop afterwards (Host).
pub struct Session {
    pub env: Vec<(String, String)>,
    pub server: Option<Watch>,
    pub note: String,
}

impl Session {
    pub fn stop(&mut self) {
        if let Some(mut w) = self.server.take() {
            w.stop();
        }
    }
}

/// The host's server for as long as the game runs: started again when it stops (its window closed, a crash), so
/// the friend's game, which tries again by itself, gets back in. In the first session a server gone after 30 min
/// left the friend out for the rest of the game.
pub struct Watch {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Watch {
    fn start(mut child: Child, exe: PathBuf, toml: PathBuf, host_dir: PathBuf) -> Watch {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("coop-server-watch".into())
            .spawn(move || {
                let mut restarts: Vec<Instant> = Vec::new();
                loop {
                    for _ in 0..10 {
                        if flag.load(Ordering::Relaxed) {
                            let _ = child.kill();
                            let _ = child.wait();
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(200));
                    }
                    let Ok(Some(status)) = child.try_wait() else { continue };
                    restarts.retain(|t| t.elapsed() < Duration::from_secs(60));
                    if restarts.len() >= 5 {
                        log_line(&host_dir, &format!("launcher: the server stopped ({status}) 5 times in a minute; not started again"));
                        return;
                    }
                    restarts.push(Instant::now());
                    log_line(&host_dir, &format!("launcher: the server stopped ({status}); starting it again"));
                    std::thread::sleep(Duration::from_secs(1));
                    match spawn_server_with(&exe, &toml, &host_dir, true) {
                        Ok(c) => child = c,
                        Err(e) => log_line(&host_dir, &format!("launcher: could not start the server again: {e:#}")),
                    }
                }
            })
            .ok();
        Watch { stop, thread }
    }

    fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn log_line(host_dir: &Path, line: &str) {
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(host_dir.join("server.log")) {
        let _ = writeln!(f, "{line}");
    }
}

fn check_name(name: &str) -> Result<String> {
    let n = name.trim();
    if n.is_empty() {
        return Ok("Player".into());
    }
    if n.chars().count() > 24 {
        bail!("Online: the player name can be at most 24 characters.");
    }
    Ok(n.to_string())
}

const MOD_ON: [(&str, &str); 7] = [
    ("REVIVED_ENABLED", "1"),
    ("REVIVED_PUPPETS", "1"),
    ("REVIVED_DEDICATED", "1"),
    ("REVIVED_OVERLAY", "0"),
    ("REVIVED_GAME_THREAD", "0"),
    ("REVIVED_AMBIENT", "1"),
    ("REVIVED_AMBIENT_PEDS", "1"),
];

/// Playing alone with the mod's F8 menu: its swap of Jason and Lucia goes through the server, so one runs that only this
/// computer reaches. It shares no save and leaves the player's own alone.
fn alone(base: &Path, root: &Path, config: &Config) -> Result<Option<Session>> {
    let mods = root.join("mods");
    let server_exe = root.join("coop").join("story-coop-server.exe");
    let here = config.coop.alone && config.mods.enabled && mods.join("story-coop.dll").is_file() && server_exe.is_file();
    // With that file the mod starts a server itself.
    if !here || mods.join("story-coop-solo.txt").is_file() {
        return Ok(None);
    }
    let dir = coop_dir(base).join("alone");
    let shared = dir.join("shared-save");
    fs::create_dir_all(&shared)?;
    // The shared copy is made anew from this game's save; an old one must not come back over it.
    for old in ["current.zip", "meta.json"] {
        let _ = fs::remove_file(shared.join(old));
    }
    let toml = write_server_toml(&dir, None)?;
    let server = Watch::start(spawn_server(&server_exe, &toml, &dir)?, server_exe, toml, dir.clone());
    let mut env = vec![
        ("REVIVED_NAME".to_string(), check_name(&config.coop.name)?),
        ("REVIVED_SAVE_DIR".to_string(), dir.join("no-shared-save").display().to_string()),
        ("REVIVED_MINE_FILE".to_string(), dir.join("mine.txt").display().to_string()),
        ("REVIVED_LOG".to_string(), dir.join("game.log").display().to_string()),
        ("REVIVED_SERVER".to_string(), format!("127.0.0.1:{GAME_PORT}")),
    ];
    env.extend(MOD_ON.map(|(k, v)| (k.to_string(), v.to_string())));
    Ok(Some(Session { env, server: Some(server), note: "F8 opens the menu (Jason/Lucia, skip a mission).".into() }))
}

/// Prepares a Play in co-op (`root`: the folder of vodka.exe). For "off" only the F8 menu, if that is wanted.
pub fn prepare(base: &Path, root: &Path, config: &Config) -> Result<Option<Session>> {
    let c = &config.coop;
    if !c.on() {
        // A menu is no reason to keep someone from playing.
        return Ok(alone(base, root, config).unwrap_or_else(|why| {
            let note = format!("F8 menu: off this time ({why:#})");
            Some(Session { env: Vec::new(), server: None, note })
        }));
    }
    let dll = root.join("mods").join("story-coop.dll");
    if !dll.is_file() {
        bail!("Online: {} is missing. Reinstall the launcher package.", dll.display());
    }
    if !config.mods.enabled {
        bail!("Online needs mods: turn on Enable mods in MODS.");
    }
    let name = check_name(&c.name)?;
    let user_dir = saves_root(config).join(USER);
    let dir = coop_dir(base);
    fs::create_dir_all(&dir)?;
    let mut env = vec![
        ("REVIVED_NAME".to_string(), name),
        ("REVIVED_PASSWORD".to_string(), c.password.clone()),
        ("REVIVED_SAVE_DIR".to_string(), user_dir.display().to_string()),
        ("REVIVED_MINE_FILE".to_string(), dir.join("story-coop-mine.txt").display().to_string()),
        ("REVIVED_LOG".to_string(), dir.join("story-coop-game.log").display().to_string()),
    ];
    // As Story Co-op's own launcher starts it. Without REVIVED_DEDICATED the mod ran only half (no partner's
    // body, missions, wallet or car slots) and crashed the game when the host sat in a car.
    env.extend(MOD_ON.map(|(k, v)| (k.to_string(), v.to_string())));
    if c.mode == "host" {
        let server_exe = root.join("coop").join("story-coop-server.exe");
        if !server_exe.is_file() {
            bail!("Online: {} is missing. Reinstall the launcher package.", server_exe.display());
        }
        if !user_dir.is_dir() {
            bail!("Online: no save of yours yet ({}). Play once alone and save first.", user_dir.display());
        }
        if c.password.trim().is_empty() {
            bail!("Online: set a password for your server first.");
        }
        if saves_root(config).join(MARKER).is_file() {
            bail!("Online: your saves are still a copy of someone else's (from Join). Press Restore my saves first, then Host.");
        }
        let host_dir = dir.join("host");
        let shared = host_dir.join("shared-save");
        fs::create_dir_all(&shared)?;
        keep_copy(&user_dir, &dir.join("backups"), "host")?;
        let zip = pack(&user_dir)?;
        replace_current(&shared, &zip)?;
        let toml = write_server_toml(&host_dir, Some(c))?;
        let server = spawn_server(&server_exe, &toml, &host_dir)?;
        let server = Watch::start(server, server_exe.clone(), toml.clone(), host_dir.clone());
        env.push(("REVIVED_SERVER".into(), format!("127.0.0.1:{GAME_PORT}")));
        let note = format!(
            "Online: hosting (password on, {}{}); your friend joins at your Tailscale address. Server log: {}",
            if c.character.eq_ignore_ascii_case("lucia") { "Lucia" } else { "Jason" },
            if c.same_character { ", both the same character" } else { ", partner plays the other one" },
            host_dir.join("server.log").display()
        );
        return Ok(Some(Session { env, server: Some(server), note }));
    }
    let host = c.host.trim();
    if host.is_empty() {
        bail!("Online: type your host's address (their Tailscale IP, 100.x.x.x) first.");
    }
    let (meta, bytes) = download_host_save(host, SYNC_PORT, &c.password).context("Online: could not get the host's save")?;
    let personal = install_save(config, &dir, &bytes)?;
    env.push(("REVIVED_SERVER".into(), format!("{host}:{GAME_PORT}")));
    env.push(("REVIVED_INITIAL_SAVE_REV".into(), meta.revision.to_string()));
    let mut note = format!("Online: joined {host}; the host's save \"{}\" (revision {}) is loaded.", meta.title, meta.revision);
    if let Some(p) = personal {
        note.push_str(&format!(" Your own saves were kept in {} (Restore my saves puts them back).", p.display()));
    }
    Ok(Some(Session { env, server: None, note }))
}

/// The save folder packed as the DLL and the server expect it: an uncompressed ZIP of `0009000000000001/...`,
/// without the settings container (each player's own).
pub fn pack(user_dir: &Path) -> Result<Vec<u8>> {
    let mut files = Vec::new();
    collect(user_dir, user_dir, &mut files)?;
    files.sort();
    if files.is_empty() {
        bail!("Online: there are no save files in {}", user_dir.display());
    }
    let mut buf = io::Cursor::new(Vec::new());
    {
        let mut zw = zip::ZipWriter::new(&mut buf);
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (rel, path) in files {
            zw.start_file(format!("{USER}/{rel}"), opts)?;
            zw.write_all(&fs::read(&path)?)?;
        }
        zw.finish()?;
    }
    Ok(buf.into_inner())
}

fn collect(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || name.ends_with(".coop_tmp") || name.ends_with(".gone") {
            continue;
        }
        let p = entry.path();
        if p.is_dir() {
            if !name.starts_with("SettingsProfileSettings") {
                collect(root, &p, out)?;
            }
        } else if p.is_file() {
            let rel = p.strip_prefix(root).unwrap_or(&p).to_string_lossy().replace('\\', "/");
            out.push((rel, p));
        }
    }
    Ok(())
}

fn replace_current(shared: &Path, bytes: &[u8]) -> Result<()> {
    let current = shared.join("current.zip");
    if fs::read(&current).is_ok_and(|b| b == bytes) {
        return Ok(());
    }
    let tmp = shared.join("current.zip.tmp");
    fs::write(&tmp, bytes)?;
    fs::rename(&tmp, &current)?;
    Ok(())
}

fn stamp() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    format!("{secs}")
}

/// A copy of `user_dir` in `backups\<what>-<time>`; the newest few are kept.
fn keep_copy(user_dir: &Path, backups: &Path, what: &str) -> Result<PathBuf> {
    fs::create_dir_all(backups)?;
    let dst = backups.join(format!("{what}-{}", stamp())).join(USER);
    copy_dir(user_dir, &dst)?;
    let mut old: Vec<PathBuf> = fs::read_dir(backups)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(&format!("{what}-"))))
        .collect();
    old.sort();
    for p in &old[..old.len().saturating_sub(KEPT)] {
        let _ = fs::remove_dir_all(p);
    }
    Ok(dst)
}

pub fn copy_dir(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for e in fs::read_dir(from)? {
        let e = e?;
        let p = e.path();
        let dst = to.join(e.file_name());
        if p.is_dir() {
            copy_dir(&p, &dst)?;
        } else {
            fs::copy(&p, &dst)?;
        }
    }
    Ok(())
}

/// The server's settings for a host's friends, or (`None`) for this computer alone.
fn write_server_toml(host_dir: &Path, host: Option<&CoopConfig>) -> Result<PathBuf> {
    let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
    let one = CoopConfig::default();
    let c = host.unwrap_or(&one);
    let (bind, players) = if host.is_some() { ("0.0.0.0", 4) } else { ("127.0.0.1", 1) };
    let ch = if c.character.eq_ignore_ascii_case("lucia") { "lucia" } else { "jason" };
    let text = format!(
        "port = {GAME_PORT}\n\
         save_sync_port = {SYNC_PORT}\n\
         bind = \"{bind}\"\n\
         password = \"{}\"\n\
         max_players = {players}\n\
         name = \"Upgrade GT(a) Story Co-op\"\n\
         lobby = \"local\"\n\
         story_coop = true\n\
         host_character = \"{ch}\"\n\
         same_character = {}\n\
         save_dir = \"shared-save\"\n\
         ambient = true\n\
         pvp = \"off\"\n",
        esc(c.password.trim()),
        c.same_character
    );
    let path = host_dir.join("story-coop-server.toml");
    fs::write(&path, text)?;
    Ok(path)
}

fn spawn_server(exe: &Path, toml: &Path, host_dir: &Path) -> Result<Child> {
    spawn_server_with(exe, toml, host_dir, false)
}

fn spawn_server_with(exe: &Path, toml: &Path, host_dir: &Path, append: bool) -> Result<Child> {
    let log = fs::OpenOptions::new().create(true).write(true).append(append).truncate(!append).open(host_dir.join("server.log"))?;
    let mut cmd = Command::new(exe);
    cmd.arg("--config")
        .arg(toml)
        .current_dir(host_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log))
        .env("REVIVED_MINIMIZE", "1");
    // A console of its own, which the server shrinks to the taskbar: started with no window (CREATE_NO_WINDOW),
    // it was frozen by Windows within 10 to 20 seconds on the host's PC, all threads suspended.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
        cmd.creation_flags(CREATE_NEW_CONSOLE);
    }
    let mut child = cmd.spawn().with_context(|| format!("Online: could not start {}", exe.display()))?;
    // A server that cannot have its ports (one still running from before) stops at once.
    std::thread::sleep(Duration::from_millis(700));
    if let Some(status) = child.try_wait()? {
        let said = fs::read_to_string(host_dir.join("server.log")).unwrap_or_default();
        bail!(
            "Online: the server stopped at once ({status}): {}. Is another server or game still open?",
            said.lines().last().unwrap_or("no message")
        );
    }
    Ok(child)
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Meta {
    #[serde(default)]
    pub revision: u32,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub sha256: String,
}

fn http_get(host: &str, port: u16, path: &str, password: &str) -> Result<(String, BTreeMap<String, String>, Vec<u8>)> {
    let addr = resolve(host, port)?;
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(6))
        .with_context(|| format!("no answer from {host}:{port}. Is the host's game started with Host, and are you both on Tailscale?"))?;
    s.set_read_timeout(Some(Duration::from_secs(40)))?;
    s.set_write_timeout(Some(Duration::from_secs(15)))?;
    let mut req = format!("GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\n");
    if !password.is_empty() {
        req.push_str(&format!("X-Coop-Password: {password}\r\n"));
    }
    req.push_str("Connection: close\r\n\r\n");
    s.write_all(req.as_bytes())?;
    let mut raw = Vec::new();
    s.read_to_end(&mut raw)?;
    let sep = raw.windows(4).position(|w| w == b"\r\n\r\n").context("a broken answer from the host")?;
    let head = String::from_utf8_lossy(&raw[..sep]).into_owned();
    let mut lines = head.lines();
    let status = lines.next().unwrap_or("").to_string();
    let hdrs = lines
        .filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string())))
        .collect();
    Ok((status, hdrs, raw[sep + 4..].to_vec()))
}

fn resolve(host: &str, port: u16) -> Result<SocketAddr> {
    let mut addrs: Vec<SocketAddr> = (host.trim(), port).to_socket_addrs().with_context(|| format!("unknown address {host}"))?.collect();
    addrs.sort_by_key(|a| a.is_ipv6());
    addrs.into_iter().next().with_context(|| format!("unknown address {host}"))
}

pub fn download_host_save(host: &str, port: u16, password: &str) -> Result<(Meta, Vec<u8>)> {
    let (status, _, body) = http_get(host, port, "/save/meta", password)?;
    if !status.contains(" 200") {
        let said = String::from_utf8_lossy(&body).trim().to_string();
        if status.contains(" 401") || status.contains(" 403") {
            bail!("wrong password");
        }
        bail!("the host answered {status} {said}");
    }
    let mut meta: Meta = serde_json::from_slice(&body).context("the host's save information")?;
    let (status, hdrs, body) = http_get(host, port, "/save/download", password)?;
    if !status.contains(" 200") {
        bail!("the download was refused: {status}");
    }
    if let Some(sha) = hdrs.get("x-save-sha256") {
        meta.sha256.clone_from(sha);
    }
    if let Some(rev) = hdrs.get("x-save-revision").and_then(|v| v.parse().ok()) {
        meta.revision = rev;
    }
    let got: String = Sha256::digest(&body).iter().map(|b| format!("{b:02x}")).collect();
    if !meta.sha256.is_empty() && !got.eq_ignore_ascii_case(&meta.sha256) {
        bail!("the save arrived damaged (SHA-256 does not match); try again");
    }
    Ok((meta, body))
}

/// Puts the host's save (a ZIP of `0009000000000001/...`) in place of ours. Our own saves are copied to
/// `coop\personal` the first time (no marker yet). Returns where they went, when they did.
pub fn install_save(config: &Config, dir: &Path, zip_bytes: &[u8]) -> Result<Option<PathBuf>> {
    let root = saves_root(config);
    let user = root.join(USER);
    let marker = root.join(MARKER);
    fs::create_dir_all(&root)?;
    let mut personal = None;
    if user.is_dir() && !marker.is_file() {
        let p = dir.join("personal");
        if p.join(USER).exists() {
            let _ = fs::rename(&p, dir.join(format!("personal-before-{}", stamp())));
        }
        copy_dir(&user, &p.join(USER))?;
        personal = Some(p);
    }
    let unpack = dir.join("incoming-unpack");
    let _ = fs::remove_dir_all(&unpack);
    fs::create_dir_all(&unpack)?;
    let mut z = zip::ZipArchive::new(io::Cursor::new(zip_bytes)).context("the host's save is not a ZIP")?;
    // `extract` keeps every entry inside the folder (names leaving it are refused).
    z.extract(&unpack).context("unpacking the host's save")?;
    let from = unpack.join(USER);
    if !from.is_dir() {
        bail!("the host's save has no {USER} folder");
    }
    let incoming = root.join(".story-coop-incoming");
    let _ = fs::remove_dir_all(&incoming);
    copy_dir(&from, &incoming)?;
    let _ = fs::remove_dir_all(&unpack);
    // Our settings container stays ours.
    for cfg in subdirs(&incoming) {
        for sp in subdirs(&cfg).into_iter().filter(|p| is_settings(p)) {
            fs::remove_dir_all(sp)?;
        }
    }
    if let (Some(our_cfg), Some(new_cfg)) = (subdirs(&user).into_iter().next(), subdirs(&incoming).into_iter().next()) {
        for sp in subdirs(&our_cfg).into_iter().filter(|p| is_settings(p)) {
            if let Some(n) = sp.file_name() {
                copy_dir(&sp, &new_cfg.join(n))?;
            }
        }
    }
    fs::write(&marker, "managed-by-upgrade-gta-coop\r\n")?;
    replace_dir(&incoming, &user, &dir.join("backups"))?;
    Ok(personal)
}

/// Puts the friend's own saves back (from `coop\personal`), and the co-op copy aside.
pub fn restore_saves(base: &Path, config: &Config) -> Result<String> {
    let dir = coop_dir(base);
    let from = dir.join("personal").join(USER);
    let root = saves_root(config);
    if !root.join(MARKER).is_file() {
        return Ok("Your saves are already your own.".into());
    }
    if !from.is_dir() {
        bail!("No copy of your own saves was found in {}", from.display());
    }
    let incoming = root.join(".story-coop-incoming");
    let _ = fs::remove_dir_all(&incoming);
    copy_dir(&from, &incoming)?;
    replace_dir(&incoming, &root.join(USER), &dir.join("backups"))?;
    fs::remove_file(root.join(MARKER))?;
    Ok("Your own saves are back.".into())
}

fn replace_dir(incoming: &Path, target: &Path, backups: &Path) -> Result<()> {
    let aside = target.with_file_name(".story-coop-previous");
    let had = target.is_dir();
    if had {
        if aside.exists() {
            fs::create_dir_all(backups)?;
            fs::rename(&aside, backups.join(format!("previous-left-{}", stamp())))?;
        }
        fs::rename(target, &aside).context("close the game first: the save folder is in use")?;
    }
    if let Err(e) = fs::rename(incoming, target) {
        if had {
            fs::rename(&aside, target)?;
        }
        return Err(e.into());
    }
    if had {
        fs::create_dir_all(backups)?;
        let dst = backups.join(format!("previous-{}", stamp()));
        if fs::rename(&aside, &dst).is_err() {
            copy_dir(&aside, &dst)?;
            fs::remove_dir_all(&aside)?;
        }
        let mut old: Vec<PathBuf> = subdirs(backups)
            .into_iter()
            .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("previous-")))
            .collect();
        old.sort();
        for p in &old[..old.len().saturating_sub(KEPT)] {
            let _ = fs::remove_dir_all(p);
        }
    }
    Ok(())
}

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> =
        fs::read_dir(dir).map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect()).unwrap_or_default();
    v.sort();
    v
}

fn is_settings(p: &Path) -> bool {
    p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("SettingsProfileSettings"))
}

/// This PC's IPv4 addresses, Tailscale's (100.64.0.0/10) first: what the host tells their friend.
pub fn local_addresses() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    // Without a crate: ask Windows which address it would use towards each network, and read them all from
    // `ipconfig`-free sources: the hostname's addresses.
    if let Ok(addrs) = (hostname().as_str(), 0).to_socket_addrs() {
        for a in addrs {
            if let std::net::IpAddr::V4(ip) = a.ip()
                && !ip.is_loopback()
            {
                out.push(ip.to_string());
            }
        }
    }
    out.sort_by_key(|ip| !is_tailscale(ip));
    out.dedup();
    out
}

pub fn is_tailscale(ip: &str) -> bool {
    let p: Vec<u8> = ip.split('.').filter_map(|x| x.parse().ok()).collect();
    p.len() == 4 && p[0] == 100 && (64..=127).contains(&p[1])
}

fn hostname() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "localhost".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alone_only_this_computer_reaches_the_server() {
        let dir = tmp("alone-toml");
        let friends = CoopConfig { password: "p".into(), character: "lucia".into(), ..CoopConfig::default() };
        let text = |host: Option<&CoopConfig>| fs::read_to_string(write_server_toml(&dir, host).unwrap()).unwrap();
        let (one, many) = (text(None), text(Some(&friends)));
        assert!(one.contains("bind = \"127.0.0.1\"") && one.contains("max_players = 1\n") && one.contains("password = \"\""));
        assert!(many.contains("bind = \"0.0.0.0\"") && many.contains("max_players = 4\n") && many.contains("password = \"p\""));
        assert!(many.contains("host_character = \"lucia\""));
    }

    #[test]
    fn alone_without_the_mod_or_its_switch_nothing_starts() {
        let (base, root) = (tmp("alone-base"), tmp("alone-root"));
        let mut config = Config::default();
        config.mods.enabled = true;
        assert!(prepare(&base, &root, &config).unwrap().is_none(), "no mod in the package");
        fs::create_dir_all(root.join("mods")).unwrap();
        fs::create_dir_all(root.join("coop")).unwrap();
        fs::write(root.join("mods").join("story-coop.dll"), b"x").unwrap();
        fs::write(root.join("coop").join("story-coop-server.exe"), b"no program").unwrap();
        config.coop.alone = false;
        assert!(prepare(&base, &root, &config).unwrap().is_none(), "switched off");
        config.coop.alone = true;
        config.mods.enabled = false;
        assert!(prepare(&base, &root, &config).unwrap().is_none(), "mods off");
        config.mods.enabled = true;
        let session = prepare(&base, &root, &config).unwrap().expect("a note");
        assert!(session.env.is_empty() && session.server.is_none(), "the game starts without the menu");
        assert!(session.note.contains("off this time"), "{}", session.note);
        fs::write(root.join("mods").join("story-coop-solo.txt"), b"").unwrap();
        assert!(prepare(&base, &root, &config).unwrap().is_none(), "the mod does it itself");
    }

    /// Live: the installed server, started as Play starts it, still answers after 30 s (it was frozen by Windows
    /// within 20 s when started with no window). `UGTA_COOP_SERVER=<exe> cargo test -- --ignored server_stays_awake`
    #[test]
    #[ignore]
    fn server_stays_awake() {
        let exe = PathBuf::from(std::env::var("UGTA_COOP_SERVER").expect("UGTA_COOP_SERVER"));
        let dir = tmp("awake");
        let toml = dir.join("s.toml");
        fs::create_dir_all(dir.join("shared-save")).unwrap();
        fs::write(
            &toml,
            "port = 7837\nsave_sync_port = 7838\nbind = \"127.0.0.1\"\npassword = \"x\"\nstory_coop = true\nsave_dir = \"shared-save\"\n",
        )
        .unwrap();
        let mut child = spawn_server(&exe, &toml, &dir).unwrap();
        for _ in 0..30 {
            std::thread::sleep(Duration::from_secs(1));
            assert!(child.try_wait().unwrap().is_none(), "server stopped: {}", fs::read_to_string(dir.join("server.log")).unwrap_or_default());
        }
        let answer = ureq_like_get("127.0.0.1:7838", "/save/meta");
        let _ = child.kill();
        let _ = child.wait();
        assert!(answer.starts_with("HTTP/1.1"), "no answer after 30 s: {answer:?}");
    }

    /// Live: a server whose process is ended is started again by the watch, and answers. Same env as above.
    #[test]
    #[ignore]
    fn the_watch_starts_a_stopped_server_again() {
        let exe = PathBuf::from(std::env::var("UGTA_COOP_SERVER").expect("UGTA_COOP_SERVER"));
        let dir = tmp("watch");
        let toml = dir.join("s.toml");
        fs::create_dir_all(dir.join("shared-save")).unwrap();
        fs::write(
            &toml,
            "port = 7847\nsave_sync_port = 7848\nbind = \"127.0.0.1\"\npassword = \"x\"\nstory_coop = true\nsave_dir = \"shared-save\"\n",
        )
        .unwrap();
        let child = spawn_server(&exe, &toml, &dir).unwrap();
        let pid = child.id();
        let mut watch = Watch::start(child, exe, toml, dir.clone());
        let _ = Command::new("taskkill").args(["/PID", &pid.to_string(), "/F"]).output();
        std::thread::sleep(Duration::from_secs(6));
        let answer = ureq_like_get("127.0.0.1:7848", "/save/meta");
        watch.stop();
        let log = fs::read_to_string(dir.join("server.log")).unwrap_or_default();
        assert!(log.contains("starting it again"), "{log}");
        assert!(answer.starts_with("HTTP/1.1"), "no answer after the restart: {answer:?}\n{log}");
        std::thread::sleep(Duration::from_secs(1));
        assert!(ureq_like_get("127.0.0.1:7848", "/save/meta") == "no connection", "the server outlived stop()");
    }

    /// Live: Join's download from a running Story Co-op server, as the friend's launcher does it, and the wrong
    /// password refused. `UGTA_COOP_JOIN=host:port:password cargo test -- --ignored join_downloads`
    #[test]
    #[ignore]
    fn join_downloads_the_hosts_save() {
        let spec = std::env::var("UGTA_COOP_JOIN").expect("UGTA_COOP_JOIN");
        let mut it = spec.splitn(3, ':');
        let (host, port, pw) = (it.next().unwrap(), it.next().unwrap().parse::<u16>().unwrap(), it.next().unwrap());
        let (meta, zip) = download_host_save(host, port, pw).unwrap();
        assert!(zip.len() > 100_000 && zip.starts_with(b"PK"), "{} bytes", zip.len());
        println!("downloaded rev {} {:?}: {} bytes", meta.revision, meta.title, zip.len());
        let err = download_host_save(host, port, "wrong").unwrap_err();
        println!("wrong password: {err:#}");
        // And it installs into a friend's saves, keeping their own aside.
        let base = tmp("join");
        let data = base.join("data");
        save_tree(&data.join("7952987A").join("saves"), "friend's story", "friend's settings");
        let mut config = Config::default();
        config.paths.data_dir = data.clone();
        install_save(&config, &base.join("coop"), &zip).unwrap();
        let installed = data.join("7952987A").join("saves").join(USER);
        assert!(installed.is_dir());
        println!("installed: {:?}", fs::read_dir(&installed).unwrap().flatten().map(|e| e.file_name()).collect::<Vec<_>>());
    }

    fn ureq_like_get(addr: &str, path: &str) -> String {
        use std::io::{Read, Write};
        let Ok(mut s) = std::net::TcpStream::connect(addr) else { return "no connection".into() };
        let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = write!(s, "GET {path} HTTP/1.1\r\nHost: x\r\nX-Coop-Password: x\r\n\r\n");
        let mut out = String::new();
        let _ = s.read_to_string(&mut out);
        out
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ugta-coop-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn save_tree(root: &Path, story: &str, settings: &str) -> PathBuf {
        let user = root.join(USER);
        let cfg = user.join("00000000-0000-0000-0000-00007952987a");
        fs::create_dir_all(cfg.join("SARC0000~a")).unwrap();
        fs::create_dir_all(cfg.join("SettingsProfileSettings~b")).unwrap();
        fs::write(cfg.join("SARC0000~a").join("data"), story).unwrap();
        fs::write(cfg.join("SettingsProfileSettings~b").join("data"), settings).unwrap();
        user
    }

    #[test]
    fn the_pack_leaves_settings_out_and_installs_keeping_ours() {
        let d = tmp("pack");
        let host_user = save_tree(&d.join("host"), "host story", "host settings");
        let zip = pack(&host_user).unwrap();
        let mut config = Config::default();
        config.paths.data_dir = d.join("friend-data");
        let friend_root = saves_root(&config);
        save_tree(&friend_root, "friend story", "friend settings");
        let coop = d.join("coop");
        let personal = install_save(&config, &coop, &zip).unwrap();
        let cfg = friend_root.join(USER).join("00000000-0000-0000-0000-00007952987a");
        assert_eq!(fs::read_to_string(cfg.join("SARC0000~a").join("data")).unwrap(), "host story");
        assert_eq!(fs::read_to_string(cfg.join("SettingsProfileSettings~b").join("data")).unwrap(), "friend settings");
        let kept = personal.unwrap().join(USER).join("00000000-0000-0000-0000-00007952987a").join("SARC0000~a").join("data");
        assert_eq!(fs::read_to_string(kept).unwrap(), "friend story");
        // A second join keeps the first copy of their own saves.
        assert!(install_save(&config, &coop, &zip).unwrap().is_none());
        assert_eq!(restore_saves(&d, &config).unwrap(), "Your own saves are back.");
        assert_eq!(restore_saves(&d, &config).unwrap(), "Your saves are already your own.");
        assert_eq!(fs::read_to_string(cfg.join("SARC0000~a").join("data")).unwrap(), "friend story");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn tailscale_addresses_are_told_apart() {
        assert!(is_tailscale("100.101.5.7"));
        assert!(!is_tailscale("100.20.5.7"));
        assert!(!is_tailscale("192.168.1.5"));
    }
}
