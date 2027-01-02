//! revived.dll's entry under larp (A71 overflow for B92).
//!
//! `DllMain` only starts the `revived-main` thread (nothing else may run under the loader lock).
//! That thread:
//! 1. reads `revived.toml` next to the DLL plus `REVIVED_*` env (core `config`); opens `revived.log`
//!    next to the DLL (or `REVIVED_LOG`) and logs the version and larp.exe's SHA-256;
//! 2. **stays off** unless a server is set: one log line, and the thread ends;
//! 3. waits for larp to map the title (`larp-image-*.dll`, A65) and hands its base to `game::mem`;
//! 4. starts the net thread and runs the tick at `tick_hz` against `RealGame`: no title code is hooked,
//!    and game memory is only written with `puppets` on (A68 test, off by default);
//! 5. every second writes the status file (`REVIVED_CLIENT_STATUS`, for the runner); every 5 s logs a
//!    summary and the budget line.

use std::ffi::c_void;
use std::fs::File;
use std::io::Write as _;
use std::net::ToSocketAddrs;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use windows_sys::Win32::Foundation::{BOOL, FALSE, HMODULE, TRUE};
use windows_sys::Win32::System::LibraryLoader::{DisableThreadLibraryCalls, GetModuleFileNameW};
use windows_sys::Win32::System::ProcessStatus::{EnumProcessModules, GetModuleBaseNameW};
use windows_sys::Win32::System::SystemServices::{DLL_PROCESS_ATTACH, DLL_PROCESS_DETACH};
use windows_sys::Win32::System::Threading::{CreateThread, GetCurrentProcess};

use super::tick::Ticker;
use super::config::Config;
use super::session::{Phase, Session};
use crate::game::mem;
use crate::game::real::RealGame;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

static OUR_MODULE: AtomicUsize = AtomicUsize::new(0);

struct Log {
    start: Instant,
    /// The Windows user folder, left out of every line: this log goes to the host.
    user_dir: Option<String>,
    file: Mutex<Option<File>>,
}

impl Log {
    fn line(&self, msg: &str) {
        let msg = match &self.user_dir {
            Some(d) => msg.replace(d.as_str(), "%USERPROFILE%"),
            None => msg.to_string(),
        };
        if let Ok(mut f) = self.file.lock() {
            if let Some(f) = f.as_mut() {
                let _ = writeln!(f, "[{:9.3}] {msg}", self.start.elapsed().as_secs_f64());
                let _ = f.flush();
            }
        }
    }
}

/// The folder this DLL was loaded from.
pub fn dll_dir() -> Option<std::path::PathBuf> {
    let module = OUR_MODULE.load(Ordering::Relaxed);
    if module == 0 {
        return None;
    }
    std::path::Path::new(&module_path(module as HMODULE)).parent().map(|p| p.to_path_buf())
}

fn module_path(module: HMODULE) -> String {
    let mut buf = [0u16; 1024];
    // SAFETY: our buffer and its length.
    let n = unsafe { GetModuleFileNameW(module, buf.as_mut_ptr(), buf.len() as u32) } as usize;
    String::from_utf16_lossy(&buf[..n])
}

fn sha256_file(path: &str) -> Option<[u8; 32]> {
    let bytes = std::fs::read(path).ok()?;
    Some(Sha256::digest(&bytes).into())
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The base of larp's title image, if it is mapped.
fn title_image() -> Option<(usize, String)> {
    let mut handles = vec![std::ptr::null_mut::<c_void>(); 1024];
    let mut needed = 0u32;
    // SAFETY: our buffer and its size in bytes.
    if unsafe { EnumProcessModules(GetCurrentProcess(), handles.as_mut_ptr(), (handles.len() * 8) as u32, &mut needed) } == 0 {
        return None;
    }
    let count = (needed as usize / 8).min(handles.len());
    handles[..count].iter().find_map(|&h| {
        let mut name = [0u16; 260];
        // SAFETY: our buffer and its length.
        let n = unsafe { GetModuleBaseNameW(GetCurrentProcess(), h, name.as_mut_ptr(), name.len() as u32) } as usize;
        let name = String::from_utf16_lossy(&name[..n]);
        name.to_ascii_lowercase().starts_with("larp-image-").then_some((h as usize, name))
    })
}

fn write_status(path: &str, json: &str) {
    let tmp = format!("{path}.tmp");
    if std::fs::write(&tmp, json).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

unsafe extern "system" fn main_thread(_: *mut c_void) -> u32 {
    let epoch = Instant::now();
    let dll = module_path(OUR_MODULE.load(Ordering::Relaxed) as HMODULE);
    let dir = std::path::Path::new(&dll).parent().map(|p| p.to_path_buf()).unwrap_or_default();

    let solo = super::solo::start(&dir);
    let mut config_note: String;
    let cfg = {
        let file = dir.join("revived.toml");
        let mut c = match std::fs::read_to_string(&file) {
            Ok(text) => match Config::parse(&text) {
                Ok(c) => {
                    config_note = format!("config {}", file.display());
                    Some(c)
                }
                Err(e) => {
                    config_note = format!("{e}: ReVIved stays off");
                    None
                }
            },
            Err(_) => {
                config_note = "no revived.toml".into();
                Some(Config::default())
            }
        };
        if let Some(cc) = c.as_mut() {
            if let Err(e) = cc.apply_env(|k| std::env::var(k).ok()) {
                config_note = format!("{e}: ReVIved stays off");
                c = None;
            }
        }
        c
    };
    let log_path = cfg.as_ref().and_then(|c| c.log.clone()).unwrap_or_else(|| dir.join("revived.log").display().to_string());
    let log = Arc::new(Log { start: epoch, user_dir: std::env::var("USERPROFILE").ok().filter(|d| d.len() > 3), file: Mutex::new(File::create(&log_path).ok()) });
    let exe = module_path(std::ptr::null_mut());
    let exe_hash = sha256_file(&exe);
    log.line(&format!("ReVIved {VERSION} loaded from {dll}"));
    log.line(&format!("larp exe {exe} SHA-256 {}", exe_hash.map(|h| hex(&h)).unwrap_or("unreadable".into())));
    if let Some(note) = solo {
        log.line(&note);
    }
    log.line(&config_note);
    let Some(cfg) = cfg else { return 0 };
    // A121: split screen's one controller per game, before the title starts reading pads.
    if let Some(pad) = cfg.pad {
        log.line(&match super::pads::install(pad) {
            Ok(note) => {
                if matches!(pad, super::pads::Pad::Slot(_)) {
                    // 0.0.67: nobody watches this game's title screen; continue past it with A until in the world.
                    super::pads::set_auto_continue(true);
                    format!("{note}; auto-continue: A on this controller every 2 s until in the world")
                } else {
                    note
                }
            }
            Err(e) => format!("controllers: can't limit this game to one ({e}); it reads them all"),
        });
    }
    if !cfg.active() {
        log.line(if cfg.enabled { "off: no server set (revived.toml `server` or REVIVED_SERVER)" } else { "off: enabled = false" });
        return 0;
    }
    let server = match cfg.server.to_socket_addrs().ok().and_then(|addrs| {
        let v: Vec<_> = addrs.collect();
        v.iter().find(|a| a.is_ipv4()).or_else(|| v.first()).copied()
    }) {
        Some(a) => a,
        None => {
            log.line(&format!("off: can't resolve server {:?}", cfg.server));
            return 0;
        }
    };

    // Wait for the title image (larp maps it a few hundred ms after loading mods; A65).
    let wait = Instant::now();
    let base = loop {
        if let Some((b, name)) = title_image() {
            log.line(&format!("title image {name} at {b:#x}"));
            break b;
        }
        if wait.elapsed() > Duration::from_secs(600) {
            log.line("off: no larp-image-*.dll after 10 minutes");
            return 0;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    mem::set_base(base);
    let dedicated = cfg.puppets && std::env::var("REVIVED_DEDICATED").as_deref() == Ok("1");
    let mut dedicated_ready = false;
    let mut pause_found = false;
    if dedicated {
        if let Some(path) = std::env::var_os("REVIVED_PRESETS") {
            let result = crate::game::menu::load_presets(std::path::Path::new(&path));
            log.line(&format!("preset import: {result:?}"));
        }
        match crate::game::dedicated::install(base) {
            Ok(()) => {
                dedicated_ready = true;
                log.line("dedicated: validated Xbox home callback installed");
                // This thread asks the game about the people and cars around.
                if crate::game::own_tls::take(base) {
                    log.line("the game's thread-local storage is apart: this thread has its own");
                }
            }
            Err(e) => log.line(&format!("dedicated disabled: {e}")),
        }
        if std::env::var("REVIVED_MENU_PAUSES").as_deref() == Ok("1") {
            log.line("the pause menu pauses the game (REVIVED_MENU_PAUSES=1)");
        } else if !dedicated_ready || !crate::game::dedicated::controls_known(base) {
            log.line("the pause menu goes on pausing the game: the controls can't be held back meanwhile");
        } else {
            // SAFETY: the mapped title image.
            match unsafe { crate::game::pause::init(base) } {
                Ok(()) => pause_found = true,
                Err(e) => log.line(&format!("the pause menu goes on pausing the game: {e}")),
            }
        }
    }
    // B92: frame mode (session tick from the look_pull hook) is the default; REVIVED_TICK_ON_FRAME=0 or
    // REVIVED_GAME_THREAD=0 keeps the tick on revived-main (see core::tick::hook_modes).
    let (game_thread, tick_on_frame) = super::tick::hook_modes(
        std::env::var("REVIVED_TICK_ON_FRAME").ok().as_deref(),
        std::env::var("REVIVED_GAME_THREAD").ok().as_deref(),
    );
    let mut frame_hooked = false;
    if game_thread {
        match super::frame::install(base) {
            Ok(()) => {
                frame_hooked = true;
                let writes = cfg.puppets;
                crate::game::puppet::FRAME_WRITES.store(writes, Ordering::Relaxed);
                log.line(if writes {
                    "game-thread hook: look_pull entry hooked; puppet writes happen there (frame mode)"
                } else {
                    "game-thread hook: look_pull entry hooked (counting calls only)"
                });
            }
            Err(e) => log.line(&format!("game-thread hook: not installed: {e}")),
        }
    }
    let mut last_calls = 0u64;
    if std::env::var("REVIVED_TRACE_PEDS").is_ok_and(|v| v == "1") {
        let tlog = log.clone();
        let _ = std::thread::Builder::new()
            .name("revived-trace".into())
            .spawn(move || crate::game::trace::run(crate::game::real::LOCAL_PLAYER, move |l| tlog.line(&l)));
    }

    let (to_tick, from_net) = channel();
    let (to_net, from_tick) = channel();
    // Never set: larp ends the process without unloading mods. The leave on exit is the parting Bye
    // that DllMain sends on DLL_PROCESS_DETACH (core/parting.rs).
    let stop = Arc::new(AtomicBool::new(false));
    let link_cfg = revived_net::ClientConfig {
        name: cfg.name.clone(),
        password: cfg.password.clone(),
        version: version(),
        exe_sha256: exe_hash.unwrap_or([0; 32]),
    };
    let nlog = log.clone();
    let nstop = stop.clone();
    if let Err(e) = std::thread::Builder::new()
        .name("revived-net".into())
        .spawn(move || super::net::run(server, link_cfg, epoch, to_tick, from_tick, nstop, true, move |l| nlog.line(&l)))
    {
        log.line(&format!("off: can't start the net thread: {e}"));
        return 0;
    }
    if let Some(save_dir) = super::save_watcher::detect_save_dir(&exe) {
        let slog = log.clone();
        super::save_watcher::spawn(server.ip(), cfg.password.clone(), save_dir, stop.clone(), move |l| slog.line(&l));
    }
    let wlog = log.clone();
    let world_log = super::worldlog::Start {
        epoch,
        main_log: std::path::Path::new(&log_path),
        player: &cfg.name,
        server: server.ip(),
        password: cfg.password.clone(),
        stop: stop.clone(),
    };
    log.line(&super::worldlog::start(world_log, move |l| wlog.line(&l)));
    log.line(&format!("tick at {} Hz on revived-main ({})", cfg.tick_hz, if cfg.puppets { "writes: puppets" } else { "read-only" }));

    let frame = Arc::new(Mutex::new(crate::overlay::Frame::default()));
    if cfg.overlay {
        let olog = log.clone();
        crate::overlay::win::start(frame.clone(), move |l| olog.line(&l));
    } else {
        log.line("overlay off (overlay = false / REVIVED_OVERLAY=0)");
    }

    revived_net::run_promptly();
    let mut session = Session::new();
    let game = RealGame::with_puppets(cfg.puppets && !dedicated);
    // B99: ambient sync (A80 does the game side through GameApi::ambient_*).
    session.ambient.on = cfg.ambient;
    if cfg.ambient {
        log.line("ambient sync ON (B99): offering to host; the host's traffic and peds go to the game");
    }
    session.puppets_on = cfg.puppets && !dedicated;
    if session.puppets_on {
        log.line("puppets ON (A68 test): nearby peds are borrowed as bodies for other players; this writes game memory");
    }
    // B92: the tick lives in a Ticker; in frame mode the look_pull hook runs it on the game's thread.
    let ticker = Arc::new(Mutex::new(Ticker::new(session, game, cfg.tick_hz, from_net, to_net)));
    let frame_mode = frame_hooked && tick_on_frame;
    if frame_mode {
        super::frame::set_ticker(ticker.clone(), epoch);
        log.line("tick on the game thread (frame mode): the look_pull hook ticks; revived-main takes over after 500 ms without a frame tick");
    } else if tick_on_frame {
        log.line("tick on the game thread requested but the frame hook isn't installed: ticking on revived-main");
    }
    let mut last_frame_ticks = 0u64;
    let mut last_report = None;
    let period = Duration::from_micros(1_000_000 / cfg.tick_hz as u64);
    let mut next = Instant::now();
    let mut next_status = Instant::now();
    let mut next_summary = Instant::now() + Duration::from_secs(5);
    // The game has made a frame, something has come in, or what another player did is to be shown now: that doesn't wait
    // for our next beat.
    let mut woken = false;
    let (mut frame_seen, mut news_seen) = (0, 0);
    let mut was_in_world = false;
    let mut was_in_front = true;
    let mut stable_since = Instant::now();
    // REVIVED_RECORD_PATH: the local player's walk in revived-bot's path format, 10 lines a second.
    let mut record = std::env::var("REVIVED_RECORD_PATH").ok().and_then(|p| {
        let f = File::create(&p).ok();
        log.line(&format!("recording the local player's path to {p}: {}", if f.is_some() { "on" } else { "can't create it" }));
        f
    });
    let mut record_t0: Option<Instant> = None;
    let mut next_record = Instant::now();
    if let Some(f) = record.as_mut() {
        let _ = writeln!(f, "# revived-bot path recorded by ReVIved {VERSION}: t x y z heading move");
    }
    let mut hide_fkeys = crate::game::fkeys::needed();
    let mut guard_views = true;
    let mut views_skipped = 0;
    loop {
        let now_us = epoch.elapsed().as_micros() as u64;
        let mut out_log = Lines::default();
        let mut status_json = None;
        let mut rec_line = None;
        let ended;
        let held_us;
        {
            let mut guard = ticker.lock().unwrap_or_else(|e| e.into_inner());
            if super::tick::main_should_tick(frame_mode, now_us) {
                if woken {
                    guard.step_now(now_us);
                } else {
                    guard.step(now_us);
                }
            }
            let t = &mut *guard;
            out_log.0.append(&mut t.lines);
            let (session, game, budget) = (&mut t.session, &mut t.game, &mut t.budget);
            // A menu is not a load: nothing has to settle after it.
            if !session.in_world && !session.in_menu { stable_since = Instant::now(); }
            if dedicated_ready && session.in_world && stable_since.elapsed() >= Duration::from_secs(3) && !session.join_alerts.is_empty() {
                crate::game::dedicated::announce(session.join_alerts.drain(..));
            }
            if dedicated_ready {
                crate::game::dedicated::set_session(session.rtt_us, session.player_id);
                crate::game::dedicated::publish(&session.views, session.views_at_us, session.camera.as_ref(), session.in_world && stable_since.elapsed() >= Duration::from_secs(3), session.in_menu);
                let with_others = session.has_other_players();
                if pause_found && crate::game::pause::keep_running(with_others) {
                    out_log.line(if with_others {
                        "the pause menu no longer pauses the game (another player connected)"
                    } else {
                        "the pause menu pauses the game again (playing alone)"
                    });
                }
            }
            if cfg.overlay {
                if let Ok(mut f) = frame.lock() {
                    f.in_world = session.in_world;
                    f.hud = session.hud(VERSION);
                    f.ghosts.clone_from(&session.views);
                }
            }
            if record.is_some() && Instant::now() >= next_record {
                next_record = Instant::now() + Duration::from_millis(100);
                let t = record_t0.get_or_insert_with(Instant::now).elapsed().as_secs_f64();
                rec_line = session.path_line(t);
            }
            let front = crate::game::real::in_front();
            if front != was_in_front {
                was_in_front = front;
                out_log.line(if front { "the game's window is in front again" } else { "another window is in front of the game's" });
            }
            if guard_views {
                // SAFETY: the mapped title image.
                match unsafe { super::texguard::install(base) } {
                    Ok(false) => {}
                    Ok(true) => {
                        guard_views = false;
                        out_log.line("textures: changes to an emptied view are left out");
                    }
                    Err(e) => {
                        guard_views = false;
                        out_log.line(&format!("textures: no guard for emptied views: {e}"));
                    }
                }
            }
            if hide_fkeys && front {
                hide_fkeys = false;
                out_log.line(&match crate::game::fkeys::install() {
                    Ok(()) => "F5 and F8: only for the menus, the runner's own switches on them are off".to_string(),
                    Err(e) => format!("F5 and F8: can't keep them from the runner: {e}"),
                });
            }
            if session.in_world != was_in_world {
                was_in_world = session.in_world;
                if !was_in_world && session.in_menu {
                    out_log.line(&format!("stopped by: {}", crate::game::real::RealGame::frozen_by()));
                }
                out_log.line(if was_in_world {
                    "in the world"
                } else if session.in_menu {
                    if crate::game::real::RealGame::frozen() {
                        "in a menu (paused)"
                    } else {
                        "in a menu (the world goes on)"
                    }
                } else {
                    "left the world (loading, menu or cutscene)"
                });
                if was_in_world && cfg.pad.is_some() {
                    super::pads::set_auto_continue(false);
                    out_log.line(&format!("auto-continue off: in the world ({} presses)", super::pads::AUTO_PRESSES.load(Ordering::Relaxed)));
                }
            }
            let now = Instant::now();
            if now >= next_summary {
                let skipped = super::texguard::SKIPPED.load(Ordering::Relaxed);
                if skipped != views_skipped {
                    views_skipped = skipped;
                    out_log.line(&format!(
                        "textures: {skipped} changes to an emptied view left out, the last at {:#x}",
                        super::texguard::LAST.load(Ordering::Relaxed)
                    ));
                }
                next_summary = now + Duration::from_secs(5);
                out_log.line(&session.summary());
                if game_thread {
                    let c = super::frame::CALLS.load(Ordering::Relaxed);
                    out_log.line(&format!(
                        "game-thread hook: {} calls in 5 s ({:.1}/s), thread {}, calls from other threads {}; our tick thread {}",
                        c - last_calls,
                        (c - last_calls) as f64 / 5.0,
                        super::frame::THREAD.load(Ordering::Relaxed),
                        super::frame::OTHER_THREAD_CALLS.load(Ordering::Relaxed),
                        unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }
                    ));
                    last_calls = c;
                    if frame_mode {
                        let ft = super::tick::FRAME_TICKS.load(Ordering::Relaxed);
                        out_log.line(&format!(
                            "frame ticks: {} in 5 s, {} skipped (main held the lock)",
                            ft - last_frame_ticks,
                            super::tick::FRAME_BUSY.load(Ordering::Relaxed)
                        ));
                        last_frame_ticks = ft;
                    }
                    if cfg.puppets {
                        use crate::game::puppet as pp;
                        out_log.line(&format!(
                            "frame writes: {} applied, {} skipped busy, max {} us, copies {}",
                            pp::FRAME_APPLIED.load(Ordering::Relaxed),
                            pp::FRAME_BUSY.load(Ordering::Relaxed),
                            pp::FRAME_MAX_US.load(Ordering::Relaxed),
                            if pp::COPIES_OFF.load(Ordering::Relaxed) { "OFF (an apply took > 2 ms)" } else { "on" }
                        ));
                    }
                }
                if dedicated_ready {
                    out_log.line(&crate::game::dedicated::report());
                    if let Some(line) = crate::game::dedicated::take_menu_log() { out_log.line(&format!("menu: {line}")); }
                }
                if session.puppets_on {
                    session.puppet_lines = game.puppet_report();
                    for l in &session.puppet_lines {
                        out_log.line(l);
                    }
                    if game.puppets_lost > 0 {
                        out_log.line(&format!("puppets lost to the game and re-borrowed: {}", game.puppets_lost));
                    }
                }
                if let Some(r) = budget.take() {
                    out_log.line(&r.line());
                    last_report = Some(r);
                }
            }
            if let Some(path) = &cfg.status_file {
                if now >= next_status {
                    next_status = now + Duration::from_secs(1);
                    status_json = Some((path.clone(), session.status_json(VERSION, last_report.as_ref())));
                }
            }
            ended = matches!(session.phase, Phase::Refused | Phase::Closed);
            held_us = session.next_held_us();
        }
        for l in &out_log.0 {
            log.line(l);
        }
        if let (Some(f), Some(line)) = (record.as_mut(), rec_line) {
            let _ = writeln!(f, "{line}");
        }
        if let Some((path, json)) = status_json {
            write_status(&path, &json);
        }
        if ended {
            // No connection (the net thread goes on trying): keep the status file current but tick slowly. Not slower
            // than the news of being back in: slept through, the first tick of the new session was up to 200 ms late.
            let until = Instant::now() + Duration::from_millis(200);
            while Instant::now() < until && super::net::NEWS_IN.load(Ordering::Acquire) == news_seen {
                std::thread::sleep(revived_net::NAP);
            }
        }
        woken = loop {
            let now = Instant::now();
            if now >= next {
                next = (next + period).max(now);
                break false;
            }
            let frame = crate::game::dedicated::frame_us();
            let news = super::net::NEWS_IN.load(Ordering::Acquire);
            let new = std::mem::replace(&mut frame_seen, frame) != frame;
            let new = std::mem::replace(&mut news_seen, news) != news || new;
            // (One due before this round was let go in it.)
            if new || held_us.is_some_and(|t| t > now_us && epoch.elapsed().as_micros() as u64 >= t) {
                break true;
            }
            std::thread::sleep((next - now).min(revived_net::NAP));
        };
    }
}

/// Log lines gathered while the ticker is locked, written after it is released.
#[derive(Default)]
struct Lines(Vec<String>);

impl Lines {
    fn line(&mut self, msg: &str) {
        self.0.push(msg.to_string());
    }
}

fn version() -> [u16; 3] {
    let v: Vec<u16> = VERSION.split('.').map(|x| x.parse().unwrap_or(0)).collect();
    [v[0], v[1], v[2]]
}

/// # Safety
/// Called by the Windows loader.
#[no_mangle]
pub unsafe extern "system" fn DllMain(module: HMODULE, reason: u32, _: *mut c_void) -> BOOL {
    if reason == DLL_PROCESS_ATTACH {
        OUR_MODULE.store(module as usize, Ordering::Relaxed);
        // SAFETY: our own module handle.
        unsafe { DisableThreadLibraryCalls(module) };
        // SAFETY: a plain thread with our routine; it starts once the loader lock is free.
        let thread = unsafe { CreateThread(std::ptr::null(), 0, Some(main_thread), std::ptr::null(), 0, std::ptr::null_mut()) };
        if thread.is_null() {
            return FALSE;
        }
    } else if reason == DLL_PROCESS_DETACH {
        // B92 clean leave: one ready-made Bye so the others drop our body now, not after the
        // server's 10 s timeout. No waiting, no allocation, no log file here (core/parting.rs).
        super::parting::send();
    }
    TRUE
}
