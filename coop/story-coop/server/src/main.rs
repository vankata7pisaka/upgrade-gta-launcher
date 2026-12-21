//! revived-server: UDP relay and session owner. Owner: Agent B (B91).
//!
//! ```text
//! revived-server [--config revived-server.toml] [--port N] [--bind ADDR] [--password PW] [--ambient] [--record DIR] [--pvp off|opt-in|on|teams]
//! ```
//! With no `--config`, `revived-server.toml` next to the working directory is read if it exists.
//! Logs go to stdout, one line each, prefixed with seconds since start.

use std::net::SocketAddr;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::time::Instant;

use revived_net::proto::coop_role;
use revived_net::Socket;
use revived_server::record::{Rec, Recorder};
use revived_server::{save_sync, Config, LogLine, Server, TICK_US};

const USAGE: &str = "usage: revived-server [--config FILE] [--port N] [--bind ADDR] [--password PW] [--ambient] [--story-coop] [--host-character jason|lucia] [--save-dir DIR] [--save-sync-port N] [--record DIR] [--pvp off|opt-in|on|teams]";

static STOP: AtomicBool = AtomicBool::new(false);

fn version() -> [u16; 3] {
    let v: Vec<u16> = env!("CARGO_PKG_VERSION").split('.').map(|x| x.parse().unwrap_or(0)).collect();
    [v[0], v[1], v[2]]
}

fn load_config(args: &[String]) -> Result<Config, String> {
    let mut path = None;
    let mut over: Vec<(&str, &str)> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        let val = || args.get(i + 1).map(|s| s.as_str()).ok_or(format!("{flag} needs a value\n{USAGE}"));
        match flag {
            "--config" => path = Some(val()?.to_string()),
            // B99: switch ambient sync on (takes no value).
            "--ambient" | "--story-coop" => {
                over.push((flag, "true"));
                i += 1;
                continue;
            }
            "--port" | "--bind" | "--password" | "--record" | "--pvp" | "--host-character" | "--save-dir" | "--save-sync-port" => {
                over.push((flag, val()?))
            }
            "-h" | "--help" => return Err(USAGE.into()),
            _ => return Err(format!("unknown argument {flag:?}\n{USAGE}")),
        }
        i += 2;
    }
    let mut cfg = match &path {
        Some(p) => {
            let text = std::fs::read_to_string(p).map_err(|e| format!("can't read {p}: {e}"))?;
            Config::parse(&text).map_err(|e| e.to_string())?
        }
        None => match std::fs::read_to_string("revived-server.toml") {
            Ok(text) => Config::parse(&text).map_err(|e| e.to_string())?,
            Err(_) => Config::default(),
        },
    };
    for (flag, v) in over {
        match flag {
            "--port" => cfg.port = v.parse().map_err(|_| format!("--port: {v:?} is not a port"))?,
            "--bind" => cfg.bind = v.to_string(),
            "--password" => cfg.password = v.to_string(),
            "--record" => cfg.record = v.to_string(),
            "--pvp" => cfg.pvp = revived_server::pvp::Rule::parse(v).ok_or(format!("--pvp: {v:?} is not off, opt-in, on or teams"))?,
            "--ambient" => cfg.ambient = true,
            "--story-coop" => {
                cfg.story_coop = true;
                cfg.ambient = true;
                cfg.pvp = revived_server::pvp::Rule::Off;
            }
            "--host-character" => {
                let r = coop_role::parse(v);
                if r == coop_role::NONE {
                    return Err(format!("--host-character: {v:?} is not jason or lucia"));
                }
                cfg.host_character = r;
            }
            "--save-dir" => cfg.save_dir = v.to_string(),
            "--save-sync-port" => cfg.save_sync_port = v.parse().map_err(|_| format!("--save-sync-port: {v:?} is not a port"))?,
            _ => unreachable!(),
        }
    }
    Ok(cfg)
}

/// Upgrade GT(a): started by the launcher in a console of its own, the server shrinks that window to the taskbar
/// (`REVIVED_MINIMIZE=1`). Left without a window of its own, a server on the host's PC was frozen by Windows
/// within seconds (every thread suspended), and nobody could join or fetch the save.
#[cfg(windows)]
fn minimize_own_console() {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetConsoleWindow() -> isize;
        fn SetConsoleTitleW(title: *const u16) -> i32;
    }
    #[link(name = "user32")]
    extern "system" {
        fn ShowWindow(hwnd: isize, cmd: i32) -> i32;
    }
    const SW_SHOWMINNOACTIVE: i32 = 7;
    if std::env::var_os("REVIVED_MINIMIZE").is_none_or(|v| v != "1") {
        return;
    }
    let title: Vec<u16> = "Upgrade GT(a) co-op server (closes with the game)".encode_utf16().chain([0]).collect();
    // SAFETY: plain calls with this process's own console window (0 when there is none) and a NUL-ended string.
    unsafe {
        SetConsoleTitleW(title.as_ptr());
        let hwnd = GetConsoleWindow();
        if hwnd != 0 {
            ShowWindow(hwnd, SW_SHOWMINNOACTIVE);
        }
    }
}

#[cfg(not(windows))]
fn minimize_own_console() {}

fn main() -> ExitCode {
    minimize_own_console();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cfg = match load_config(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    let addr = format!("{}:{}", cfg.bind, cfg.port);
    let mut sock = match Socket::bind(&addr) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("can't listen on udp {addr}: {e}");
            return ExitCode::from(1);
        }
    };
    let start = Instant::now();
    let now_us = || start.elapsed().as_micros() as u64;
    let log = |msg: String| println!("[{:9.3}] {msg}", start.elapsed().as_secs_f64());
    log(format!(
        "revived-server {} listening on udp {} (proto {}, max {} players, password {}, build check {})",
        env!("CARGO_PKG_VERSION"),
        sock.local_addr().map(|a| a.to_string()).unwrap_or(addr),
        revived_net::proto::PROTO,
        cfg.max_players,
        if cfg.password.is_empty() { "off" } else { "on" },
        if cfg.exe_sha256.is_some() { "on" } else { "off" },
    ));
    let _ = stdin_quit();
    let mut rec = match Recording::start(&cfg.record, now_us()) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(1);
        }
    };
    if let Some(r) = &rec {
        log(format!("recording every player's path into {} (B107)", r.dir.display()));
    }
    let (save_tx, save_rx) = channel::<(u32, String)>();
    let sync_port = cfg.effective_save_sync_port();
    let save_dir = if cfg.save_dir.is_empty() && cfg.story_coop { "shared-save".to_string() } else { cfg.save_dir.clone() };
    let save_handle = if sync_port != 0 && !save_dir.is_empty() {
        match save_sync::spawn(&cfg.bind, sync_port, &save_dir, cfg.password.clone(), cfg.host_character, save_tx) {
            Ok(h) => {
                log(format!(
                    "story-coop save sync listening on http://{} (dir={}, rev={}, title={:?}, host={})",
                    h.addr,
                    save_dir,
                    h.initial_meta.revision,
                    h.initial_meta.title,
                    coop_role::name(cfg.host_character)
                ));
                Some(h)
            }
            Err(e) => {
                eprintln!("can't start save sync on tcp {}:{sync_port}: {e}", cfg.bind);
                return ExitCode::from(1);
            }
        }
    } else {
        None
    };
    let mut server = Server::new(cfg, version());
    if let Some(h) = &save_handle {
        server.set_save_state(h.initial_meta.revision, h.addr.port(), h.initial_meta.title.clone());
    }
    let send = |sock: &Socket, out: Vec<(revived_net::proto::Packet, SocketAddr)>| {
        for (p, to) in out {
            if let Err(e) = sock.send(&p, to) {
                // Over-size or a dead address: worth a line, never fatal.
                println!("[{:9.3}] send to {to} failed: {e}", start.elapsed().as_secs_f64());
            }
        }
    };
    revived_net::run_promptly();
    let mut next_tick = now_us();
    let mut next_status = 60_000_000;
    let (mut query_window, mut query_seen): ((u64, u32), Vec<SocketAddr>) = ((0, 0), Vec::new());
    while !STOP.load(Ordering::Relaxed) {
        loop {
            match sock.recv() {
                Ok(Some((p, from))) => {
                    let out = server.handle(p, from, now_us());
                    send(&sock, out);
                }
                Ok(None) => break,
                Err(e) => {
                    log(format!("recv error: {e}"));
                    break;
                }
            }
        }
        send(&sock, server.flush(now_us()));
        // A139: status queries (the launcher's server list), at most 20 answers a second in all, one per address
        // per second.
        if !sock.queries.is_empty() {
            let t = now_us();
            if t.saturating_sub(query_window.0) >= 1_000_000 {
                query_window = (t, 0);
                query_seen.clear();
            }
            let info = server.info(t);
            for (nonce, from) in std::mem::take(&mut sock.queries) {
                if query_window.1 >= 20 || query_seen.contains(&from) {
                    continue;
                }
                query_window.1 += 1;
                query_seen.push(from);
                let _ = sock.send_raw(&info.answer(nonce), from);
            }
        }
        let t = now_us();
        if let Some(h) = &save_handle {
            h.set_allowed_uploader(server.story_host_ip());
        }
        while let Ok((rev, title)) = save_rx.try_recv() {
            if let Some(h) = &save_handle {
                log(format!("shared save updated -> rev {rev} ({title:?})"));
                server.set_save_state(rev, h.addr.port(), title);
            }
        }
        if t >= next_tick {
            let out = server.tick(t);
            send(&sock, out);
            if let Some(h) = &save_handle {
                h.set_players(server.player_ips());
            }
            if let Some(r) = &mut rec {
                let recs = r.rec.feed(server.states());
                if let Err(e) = r.write(recs) {
                    log(format!("recording stopped: {e}"));
                    rec = None;
                }
            }
            next_tick += TICK_US;
            if next_tick < t {
                next_tick = t + TICK_US; // fell behind (suspend): don't burst
            }
        }
        for l in server.log.drain(..) {
            log(match l {
                LogLine::Joined { id, name, addr } => format!("join  #{id} {name:?} from {addr}"),
                LogLine::Left { id, name, why } => format!("leave #{id} {name:?} ({why})"),
                LogLine::Refused { addr, reason, text } => format!("refused {addr}: {reason:?}: {text}"),
                LogLine::Chat { id, text } => format!("chat  #{id}: {text}"),
                LogLine::AmbientSource { id, source } if id == source => format!("world #{id} hosts its own area"),
                LogLine::AmbientSource { id, source: 0 } => format!("world #{id} has no host in reach"),
                LogLine::AmbientSource { id, source } => format!("world #{id} follows #{source}"),
            });
        }
        if t >= next_status {
            next_status = t + 60_000_000;
            log(format!(
                "status: {} players {:?}, {} bad datagrams, {} unrelayed events",
                server.player_count(),
                server.player_names(),
                sock.rejected,
                server.dropped_events
            ));
        }
        std::thread::sleep(revived_net::NAP);
    }
    send(&sock, server.shutdown());
    if let Some(h) = save_handle {
        h.stop();
    }
    log("stopped".into());
    ExitCode::SUCCESS
}

/// B107: `--record DIR` / `record = "DIR"`: the recorder plus its open files.
struct Recording {
    dir: std::path::PathBuf,
    rec: Recorder,
    files: std::collections::HashMap<String, std::fs::File>,
}

impl Recording {
    fn start(dir: &str, now_us: u64) -> Result<Option<Self>, String> {
        if dir.is_empty() {
            return Ok(None);
        }
        // A folder per run, so a restart never overwrites an earlier recording.
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let dir = std::path::Path::new(dir).join(format!("session-{stamp}"));
        std::fs::create_dir_all(&dir).map_err(|e| format!("can't create recording folder {}: {e}", dir.display()))?;
        Ok(Some(Self { dir, rec: Recorder::new(now_us, env!("CARGO_PKG_VERSION")), files: Default::default() }))
    }

    fn write(&mut self, recs: Vec<Rec>) -> std::io::Result<()> {
        use std::io::Write;
        for r in recs {
            match r {
                Rec::Open { file, header } => {
                    let mut f = std::fs::File::create(self.dir.join(&file))?;
                    f.write_all(header.as_bytes())?;
                    self.files.insert(file, f);
                }
                Rec::Line { file, line } => {
                    if let Some(f) = self.files.get_mut(&file) {
                        writeln!(f, "{line}")?;
                    }
                }
                Rec::Close { file } => {
                    self.files.remove(&file);
                }
            }
        }
        Ok(())
    }
}

/// A stdin line "quit" stops the server cleanly (Bye to everyone). Ctrl+C or killing the process
/// also works; players then time out after 10 s.
fn stdin_quit() -> std::io::Result<()> {
    std::thread::Builder::new().name("stdin".into()).spawn(|| {
        let mut line = String::new();
        while std::io::stdin().read_line(&mut line).map(|n| n > 0).unwrap_or(false) {
            if line.trim() == "quit" {
                STOP.store(true, Ordering::Relaxed);
                return;
            }
            line.clear();
        }
    })?;
    Ok(())
}
