//! Story Co-op live shared save watcher & HTTP sync client.
//!
//! Runs on a lightweight background thread (zero game-memory writes, zero external crates).
//! - **Story Host**: watches `<larp-root>\data\7952987A\saves\0009000000000001` for autosaves or
//!   manual saves. Once files settle (2 s without modification), packages the save tree into a
//!   standard uncompressed (STORE) ZIP and uploads it via `POST /save/upload` to the server's
//!   Save Sync HTTP endpoint.
//! - **Pass the Torch handoff**: when `COOP_PASSHOST_UPLOAD_FIRST` is set by `coop.rs`, waits for
//!   the just-triggered autosave to finish writing, uploads it & waits for HTTP 200 OK, and ONLY
//!   THEN queues `/passhost` — eliminating any race where the new Host overwrites progress.
//! - **Friend (Guest)**: whenever the server announces a newer `Event::SaveSynced { revision }`,
//!   downloads `GET /save/download`, verifies its SHA-256, saves a copy in `save-coop-staging/`,
//!   and cleanly replaces non-settings containers in `0009000000000001` (preserving the friend's
//!   own `SettingsProfileSettings` container) so progress stays 100% shared!

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, UNIX_EPOCH};

use revived_net::proto::{coop_flags, hex32, safe_entry_name, sha256};

const USER_DIR: &str = "0009000000000001";
const TITLE_ID: &str = "7952987A";

/// Derives `<data>\7952987A\saves\0009000000000001` across all supported runtimes:
/// 1. `REVIVED_SAVE_DIR` (explicit override from launcher/scripts),
/// 2. `LARP_DATA_DIR` (used by VODKA, Nerr, Bandaid, larp-more-better, and LarpCity custom data dirs),
/// 3. `<exe-dir>\..\data\7952987A\saves\0009000000000001` (`bin\larp.exe`, `bin\larp-znver5.exe`,
///    `runtime\bin\larp.exe`, `bin\bandaid.exe`),
/// 4. `<exe-dir>\data\7952987A\saves\0009000000000001` (`vodka.exe`, root `bandaid.exe`),
/// 5. `%LOCALAPPDATA%\larp\data\7952987A\saves\0009000000000001` (Bandaid default).
pub fn detect_save_dir(runtime_exe: &str) -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("REVIVED_SAVE_DIR") {
        let p = PathBuf::from(explicit.trim());
        if !p.as_os_str().is_empty() {
            return Some(p);
        }
    }
    let save_sub = |data_root: PathBuf| data_root.join(TITLE_ID).join("saves").join(USER_DIR);
    if let Ok(data_dir) = std::env::var("LARP_DATA_DIR") {
        let trimmed = data_dir.trim();
        if !trimmed.is_empty() {
            return Some(save_sub(PathBuf::from(trimmed)));
        }
    }
    let exe_dir = Path::new(runtime_exe).parent()?;
    let mut candidates = Vec::new();
    if let Some(parent) = exe_dir.parent() {
        candidates.push(save_sub(parent.join("data")));
    }
    candidates.push(save_sub(exe_dir.join("data")));
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(save_sub(PathBuf::from(local).join("larp").join("data")));
    }
    if let Some(found) = candidates.iter().find(|c| c.is_dir()) {
        return Some(found.clone());
    }
    candidates.into_iter().next()
}

fn is_story_host() -> bool {
    let me = crate::game::LOCAL_ID.load(Ordering::Relaxed);
    if me == 0 {
        return false;
    }
    crate::game::COOP_ROLES
        .lock()
        .ok()
        .and_then(|m| m.get(&me).copied())
        .is_some_and(|(_, flags)| flags & coop_flags::STORY_HOST != 0)
}

fn set_status(s: impl Into<String>) {
    if let Ok(mut st) = crate::game::SAVE_SYNC_STATUS.lock() {
        *st = s.into();
    }
}

fn push_alert(msg: impl Into<String>) {
    if let Ok(mut q) = crate::game::COOP_ALERTS.lock() {
        if q.len() < 8 {
            q.push(msg.into());
        }
    }
}

/// The revision this PC has, on hearing that the server is at `server_rev` after a time without a connection (also the
/// first one). `have` 0: not known, so the launcher has just installed the server's. A server that is behind was set up
/// anew, and counts from there. Anything newer is still to be fetched: taken for ours instead, a save made while the
/// friend was away never got to them.
fn revision_on_connect(have: u32, server_rev: u32) -> u32 {
    if have == 0 || server_rev < have { server_rev } else { have }
}

/// Packs the save (`pack`) so that nothing has changed (`look`) meanwhile: half of one save and half of the next would
/// load as neither. `None` if the game never leaves it alone, or it can't be read.
fn pack_whole<T>(look: impl Fn() -> Option<u64>, mut pack: impl FnMut() -> io::Result<T>, tries: u32, pause: Duration) -> Option<(T, u64)> {
    (0..tries).find_map(|i| {
        if i > 0 {
            std::thread::sleep(pause);
        }
        let before = look()?;
        let packed = pack().ok()?;
        (look() == Some(before)).then_some((packed, before))
    })
}

/// Spawns the live shared save watcher / downloader thread.
pub fn spawn(
    server_ip: IpAddr,
    password: String,
    save_dir: PathBuf,
    stop: Arc<AtomicBool>,
    log: impl Fn(String) + Send + 'static,
) {
    let _ = std::thread::Builder::new().name("coop-save-sync".into()).spawn(move || {
        log(format!("save-sync: watching {}", save_dir.display()));
        let mut last_fp: Option<u64> = fingerprint_dir(&save_dir);
        let mut pending_fp: Option<(u64, Instant)> = None;
        let initial_rev: u32 = std::env::var("REVIVED_INITIAL_SAVE_REV")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(0);
        let mut downloaded_rev: u32 = initial_rev;
        let mut was_host = false;
        let mut connected = false;
        // SHA-256 of the last archive sent: the server's newest revision can be our own upload whose answer got lost.
        let mut sent_sha = String::new();
        // When the server's newest save last couldn't be fetched.
        let mut missed_at: Option<Instant> = None;
        // Uploads that failed in a row, and when to try again: retried every 2 s for good, the whole save was read and
        // packed each time and the log filled up.
        let (mut failures, mut retry_at) = (0u32, None::<Instant>);

        while !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(500));
            let sync_info = crate::game::SAVE_SYNC_IN.lock().ok().and_then(|g| g.clone());
            let Some((srv_rev, sync_port, srv_title)) = sync_info else {
                // No connection, or none yet. What this PC has stays known, and so does that it is the host: a save the
                // game makes meanwhile goes out afterwards.
                connected = false;
                pending_fp = None;
                if crate::game::COOP_PASSHOST_UPLOAD_FIRST.swap(false, Ordering::AcqRel) {
                    push_alert("Story Host NOT passed: the connection was lost.");
                }
                continue;
            };
            if sync_port == 0 {
                continue;
            }
            if !std::mem::replace(&mut connected, true) {
                downloaded_rev = revision_on_connect(downloaded_rev, srv_rev);
                if downloaded_rev == srv_rev {
                    set_status(format!("Rev #{srv_rev} ({srv_title})"));
                }
            }
            let addr = SocketAddr::new(server_ip, sync_port);
            let now_host = is_story_host();

            // Always pull any server revision newer than what we last uploaded/downloaded FIRST — even if
            // `Event::CoopRole` (STORY_HOST) arrived slightly ahead of `Event::SaveSynced` during Pass the Torch!
            if srv_rev > downloaded_rev {
                pending_fp = None;
                if missed_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(5)) {
                    match download_and_apply(addr, &password, &save_dir, &srv_title, &sent_sha, &log) {
                        Ok((rev, applied)) => {
                            missed_at = None;
                            downloaded_rev = rev;
                            if applied {
                                last_fp = fingerprint_dir(&save_dir);
                            }
                        }
                        Err(e) => {
                            // It was tried again and again without a word, and the friend played on from an old save.
                            if missed_at.replace(Instant::now()).is_none() {
                                log(format!("save-sync: can't fetch rev #{srv_rev} from {addr}: {e} (tried again every 5 s)"));
                                push_alert(format!("The shared save #{srv_rev} could not be fetched yet. Trying again..."));
                            }
                            set_status(format!("Rev #{srv_rev} not fetched: {e}"));
                        }
                    }
                }
            }
            // The server has a save this PC couldn't fetch yet (the other player's, from when they were the host): ours
            // must not go over it, also when asked for by hand.
            let behind = srv_rev > downloaded_rev;
            if now_host && !was_host {
                (failures, retry_at) = (0, None);
                pending_fp = None;
                last_fp = fingerprint_dir(&save_dir);
            }
            was_host = now_host;

            // Sequenced Pass the Torch: wait up to 3 s for just-triggered autosave to settle,
            // upload it synchronously, and ONLY THEN send `/passhost` to the server!
            if crate::game::COOP_PASSHOST_UPLOAD_FIRST.swap(false, Ordering::AcqRel) && now_host {
                let mut safe = false;
                if !behind {
                    let start_fp = last_fp;
                    let wait_start = Instant::now();
                    let mut settled_fp = fingerprint_dir(&save_dir);
                    let mut changed_at: Option<Instant> = None;
                    // (Longer while the game is still writing.)
                    let writing = |at: Option<Instant>| at.is_some_and(|t| t.elapsed() < Duration::from_millis(800));
                    while wait_start.elapsed() < Duration::from_secs(if writing(changed_at) { 10 } else { 3 }) {
                        std::thread::sleep(Duration::from_millis(250));
                        let cur = fingerprint_dir(&save_dir);
                        if cur != settled_fp {
                            settled_fp = cur;
                            changed_at = Some(Instant::now());
                        } else if cur != start_fp && changed_at.is_some_and(|t| t.elapsed() >= Duration::from_millis(800)) {
                            break;
                        }
                    }
                    let whole = pack_whole(|| fingerprint_dir(&save_dir), || pack_save_zip(&save_dir), 6, Duration::from_millis(500));
                    if whole.is_none() {
                        log("save-sync: pre-handoff: the save could not be read whole".into());
                    }
                    if let Some(((zip_bytes, title), packed_fp)) = whole {
                        let title_use = if title.is_empty() { srv_title.clone() } else { title };
                        match http_upload(addr, &password, &title_use, &zip_bytes) {
                            Ok(new_rev) => {
                                safe = true;
                                sent_sha = hex32(&sha256(&zip_bytes));
                                last_fp = Some(packed_fp);
                                downloaded_rev = new_rev;
                                set_status(format!("Rev #{new_rev} ({title_use})"));
                                log(format!("save-sync: pre-handoff upload OK -> rev #{new_rev}"));
                            }
                            Err(e) => log(format!("save-sync: pre-handoff upload failed: {e}")),
                        }
                    }
                }
                if !safe {
                    // Passed on all the same, the new host went on from the save before this one.
                    push_alert("Story Host NOT passed: the save could not be uploaded. Try again.");
                } else if let Ok(mut q) = crate::game::CHAT_OUT.lock() {
                    q.push("/passhost".into());
                }
                continue;
            }

            let mut force_now = crate::game::COOP_SAVE_NOW_REQ.swap(false, Ordering::AcqRel);
            if force_now && behind && now_host {
                force_now = false;
                missed_at = None;
            }

            if now_host {
                let cur_fp = fingerprint_dir(&save_dir);
                if force_now {
                    retry_at = None;
                    pending_fp = cur_fp.map(|fp| (fp, Instant::now() - Duration::from_secs(5)));
                } else if cur_fp != last_fp {
                    match (cur_fp, pending_fp) {
                        (Some(fp), Some((pfp, _))) if fp == pfp => {}
                        (Some(fp), _) => {
                            // A new save gets a prompt try.
                            pending_fp = Some((fp, Instant::now()));
                            retry_at = None;
                        }
                        (None, _) => pending_fp = None,
                    }
                }
                if let Some((fp, since)) = pending_fp {
                    if since.elapsed() >= Duration::from_secs(2) && retry_at.is_none_or(|t| Instant::now() >= t) {
                        pending_fp = None;
                        match pack_save_zip(&save_dir) {
                            // The game wrote while it was read: half of one save and half of the next.
                            Ok(_) if fingerprint_dir(&save_dir) != Some(fp) => {
                                pending_fp = fingerprint_dir(&save_dir).map(|fp| (fp, Instant::now()));
                            }
                            Ok((zip_bytes, title)) => {
                                let title_use = if title.is_empty() { srv_title.clone() } else { title };
                                match http_upload(addr, &password, &title_use, &zip_bytes) {
                                    Ok(new_rev) => {
                                        sent_sha = hex32(&sha256(&zip_bytes));
                                        last_fp = Some(fp);
                                        downloaded_rev = new_rev;
                                        (failures, retry_at) = (0, None);
                                        let msg = format!("Shared save synced -> Rev #{new_rev} ({title_use})");
                                        set_status(format!("Rev #{new_rev} ({title_use})"));
                                        log(format!("save-sync: {msg}"));
                                        push_alert(msg);
                                    }
                                    Err(e) => {
                                        sent_sha = hex32(&sha256(&zip_bytes));
                                        set_status(format!("Upload failed: {e}"));
                                        failures += 1;
                                        retry_at = Some(Instant::now() + retry_wait(failures));
                                        // The same save is still to go.
                                        pending_fp = Some((fp, since));
                                        if failures == 1 || failures % 10 == 0 {
                                            log(format!("save-sync: upload failed ({failures} in a row): {e}"));
                                        }
                                        if failures == 3 {
                                            push_alert("The shared save could not be uploaded yet. Trying again...");
                                        }
                                    }
                                }
                            }
                            Err(e) => {
                                failures += 1;
                                retry_at = Some(Instant::now() + retry_wait(failures));
                                pending_fp = Some((fp, since));
                                if failures == 1 || failures % 10 == 0 {
                                    log(format!("save-sync: pack failed ({failures} in a row): {e}"));
                                }
                            }
                        }
                    }
                }
            } else if force_now {
                match download_and_apply(addr, &password, &save_dir, &srv_title, "", &log) {
                    Ok((rev, _)) => {
                        downloaded_rev = rev;
                        last_fp = fingerprint_dir(&save_dir);
                    }
                    // Asked for by hand: nothing happening looked like it had worked.
                    Err(e) => {
                        log(format!("save-sync: can't load the shared save: {e}"));
                        push_alert("The shared save could not be loaded. Try again.");
                    }
                }
            }
        }
    });
}

/// How long after the `failures`th failed upload in a row the next one goes: 4 s, doubled up to a minute.
fn retry_wait(failures: u32) -> Duration {
    Duration::from_secs(2u64.saturating_pow(failures.saturating_add(1)).min(60))
}

/// Returns the revision, and whether it was installed: not when it is what we sent ourselves (`sent_sha`), as the game
/// may have written a newer one since.
fn download_and_apply(
    addr: SocketAddr,
    password: &str,
    save_dir: &Path,
    fallback_title: &str,
    sent_sha: &str,
    log: &impl Fn(String),
) -> io::Result<(u32, bool)> {
    let (rev, expected_sha, title, bytes) = http_download(addr, password)?;
    let actual_sha = hex32(&sha256(&bytes));
    if !expected_sha.is_empty() && expected_sha != actual_sha {
        let msg = format!("SHA-256 mismatch (got {actual_sha}, want {expected_sha})");
        log(format!("save-sync: {msg}"));
        return Err(io::Error::new(io::ErrorKind::InvalidData, msg));
    }
    if actual_sha == sent_sha {
        log(format!("save-sync: rev #{rev} is our own upload"));
        return Ok((rev, false));
    }
    if let Some(root) = save_dir.parent().and_then(|p| p.parent()).and_then(|p| p.parent()) {
        let staging = root.join("save-coop-staging");
        let _ = fs::create_dir_all(&staging);
        let _ = fs::write(staging.join(format!("rev-{rev:04}.zip")), &bytes);
    }
    match unpack_store_zip_preserving_settings(&bytes, save_dir) {
        Ok(n) => {
            let t = if title.is_empty() { fallback_title.to_string() } else { title };
            let msg = format!("Shared save updated -> Rev #{rev} ({t})");
            set_status(format!("Rev #{rev} ({t})"));
            log(format!("save-sync: {msg} ({n} files written)"));
            push_alert(msg);
        }
        // What is in the archive no later try changes.
        Err(e) if matches!(e.kind(), io::ErrorKind::InvalidData | io::ErrorKind::Unsupported) => {
            log(format!("save-sync: staged rev #{rev} (unpack note: {e})"));
            set_status(format!("Rev #{rev} staged (relaunch to apply)"));
        }
        // The game holds a file: nothing was changed, and it is tried again.
        Err(e) => return Err(e),
    }
    Ok((rev, true))
}

/// Computes a fast fingerprint of story/profile save container files under `0009000000000001`.
/// Skips `SettingsProfileSettings` so tweaking audio/graphics/controls never triggers spurious sync uploads.
fn fingerprint_dir(dir: &Path) -> Option<u64> {
    if !dir.is_dir() {
        return None;
    }
    let mut entries = Vec::new();
    collect_files(dir, dir, &mut entries).ok()?;
    entries.retain(|(rel, _)| !rel.contains("SettingsProfileSettings"));
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for (rel, path) in entries {
        if let Ok(meta) = fs::metadata(&path) {
            let mtime = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos() as u64);
            for b in rel.as_bytes() {
                h = (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3);
            }
            for b in meta.len().to_le_bytes().iter().chain(mtime.to_le_bytes().iter()) {
                h = (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3);
            }
        }
    }
    Some(h)
}

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let fname = entry.file_name().to_string_lossy().into_owned();
        if fname.starts_with('.') || fname.ends_with(".coop_tmp") {
            continue;
        }
        let p = entry.path();
        if p.is_dir() {
            collect_files(root, &p, out)?;
        } else if p.is_file() {
            let rel = p.strip_prefix(root).unwrap_or(&p).to_string_lossy().replace('\\', "/");
            out.push((rel, p));
        }
    }
    Ok(())
}

/// Reads the newest story mission title from `SARC*` containers under `0009000000000001`.
fn detect_newest_story_title(user_dir: &Path) -> String {
    let mut best: (u64, String) = (0, String::new());
    let Ok(cfgs) = fs::read_dir(user_dir) else { return String::new() };
    for cfg in cfgs.flatten().filter(|e| e.path().is_dir()) {
        let Ok(containers) = fs::read_dir(cfg.path()) else { continue };
        for c in containers.flatten() {
            let cname = c.file_name().to_string_lossy().into_owned();
            if !cname.starts_with("SARC") || !c.path().is_dir() {
                continue;
            }
            let Ok(vs) = fs::read_dir(c.path()) else { continue };
            let newest_v = vs
                .flatten()
                .filter_map(|e| {
                    let s = e.file_name().to_string_lossy().into_owned();
                    let n: u32 = s.strip_prefix('v')?.parse().ok()?;
                    Some((n, e.path()))
                })
                .max_by_key(|(n, _)| *n);
            let Some((_, vdir)) = newest_v else { continue };
            let blob0 = vdir.join("0");
            let mtime = fs::metadata(&blob0)
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());
            if mtime >= best.0 {
                if let Ok(head) = fs::read(&blob0) {
                    if let Some(t) = asav_title(&head) {
                        best = (mtime, t);
                    }
                }
            }
        }
    }
    best.1
}

fn asav_title(head: &[u8]) -> Option<String> {
    if head.len() < 42 || &head[..4] != b"ASAV" {
        return None;
    }
    let units: Vec<u16> = head[40..head.len().min(300)]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&u| u != 0)
        .take(60)
        .collect();
    let s = String::from_utf16_lossy(&units).trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// Packs `0009000000000001` into a standard uncompressed (STORE, method 0) ZIP archive with
/// root prefix `0009000000000001/...`. Compatible with every ZIP tool and our own unpacker.
pub fn pack_save_zip(user_dir: &Path) -> io::Result<(Vec<u8>, String)> {
    let mut files = Vec::new();
    collect_files(user_dir, user_dir, &mut files)?;
    // Each player's graphics, controls and audio are their own.
    files.retain(|(rel, _)| !rel.contains("SettingsProfileSettings"));
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut items = Vec::with_capacity(files.len());
    for (rel, path) in files {
        let name = format!("{USER_DIR}/{rel}");
        let data = fs::read(&path)?;
        items.push((name, data));
    }
    let title = detect_newest_story_title(user_dir);
    Ok((build_store_zip(&items), title))
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

pub fn build_store_zip(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        let nb = name.as_bytes();
        let crc = crc32(data);
        let len = data.len() as u32;
        let offset = out.len() as u32;
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // STORE
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(nb);
        out.extend_from_slice(data);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(nb);
    }
    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

/// Unpacks a STORE ZIP whose entries begin with `0009000000000001/` cleanly into `user_dir`:
/// - Preserves `SettingsProfileSettings*` so the friend keeps their own graphics/controls/audio.
/// - Replaces each non-settings container cleanly (removing stale old `v<N>` folders so newer/deleted
///   save slots never conflict).
/// - Reads the ZIP Central Directory first (so archives created with bit-3 data descriptors where
///   the local header size is 0 still unpack cleanly!), falling back to local header scan if needed.
pub fn unpack_store_zip_preserving_settings(zip_bytes: &[u8], user_dir: &Path) -> io::Result<usize> {
    let prefix = format!("{USER_DIR}/");
    // Group extracted files by `(cfg_dir, container_dir)` -> `Vec<(rel_in_container, &[u8])>`
    let mut containers: BTreeMap<(String, String), Vec<(String, &[u8])>> = BTreeMap::new();
    let entries = parse_store_zip_entries(zip_bytes)?;
    for (name, data) in entries {
        // Nobody's save holds such a name: none of this archive is taken.
        if !safe_entry_name(&name) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("unsafe name in the save archive: {name:?}")));
        }
        if name.ends_with('/') {
            continue;
        }
        let Some(rel) = name.strip_prefix(&prefix) else { continue };
        let mut parts = rel.splitn(3, '/');
        let (Some(cfg_dir), Some(container), Some(inner)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        if container.starts_with("SettingsProfileSettings") || container.starts_with('.') {
            continue;
        }
        containers
            .entry((cfg_dir.to_string(), container.to_string()))
            .or_default()
            .push((inner.to_string(), data));
    }
    if containers.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "save archive had no story containers"));
    }

    // Everything is laid out beside the old containers first. They are then changed over one by one, and any the game
    // holds puts all back: written over in place, the game could read half of one save and half of the next.
    let mut count = 0usize;
    let mut changes: Vec<(PathBuf, Option<PathBuf>)> = Vec::new();
    let mut cfg_containers: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for ((cfg_dir, container), files) in &containers {
        cfg_containers.entry(cfg_dir.clone()).or_default().push(container.clone());
        let cfg_path = user_dir.join(cfg_dir);
        fs::create_dir_all(&cfg_path)?;
        let stage = cfg_path.join(format!(".{container}.coop_stage"));
        let _ = fs::remove_dir_all(&stage);
        for (inner, data) in files {
            let dst = stage.join(inner);
            if let Some(p) = dst.parent() {
                fs::create_dir_all(p)?;
            }
            fs::write(&dst, data)?;
            count += 1;
        }
        changes.push((cfg_path.join(container), Some(stage)));
    }
    // Stale SARC* story containers that are NOT in the incoming campaign ZIP go too, so switching campaigns (e.g. from
    // SARC0005 to SARC0001) never leaves an older/newer slot behind to shadow it.
    for (cfg_dir, keep) in &cfg_containers {
        if let Ok(rd) = fs::read_dir(user_dir.join(cfg_dir)) {
            for entry in rd.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with("SARC") && !keep.iter().any(|k| k == &name) && entry.path().is_dir() {
                    changes.push((entry.path(), None));
                }
            }
        }
    }
    swap_containers(&changes)?;
    Ok(count)
}

/// Puts each new folder where its container is (`None`: the container just goes). On an error every container is as
/// before.
fn swap_containers(changes: &[(PathBuf, Option<PathBuf>)]) -> io::Result<()> {
    let old_of = |target: &Path| {
        let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        target.with_file_name(format!(".{name}.coop_old"))
    };
    let rename = |from: &Path, to: &Path| {
        let mut last = fs::rename(from, to);
        // The game holds its files only briefly.
        for _ in 0..9 {
            if last.is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
            last = fs::rename(from, to);
        }
        last
    };
    // (where, its new folder, whether there was one before)
    let mut done: Vec<(&Path, Option<&Path>, bool)> = Vec::new();
    let mut failed = None;
    for (target, stage) in changes {
        let old = old_of(target);
        let _ = fs::remove_dir_all(&old);
        let had = target.exists();
        if had {
            if let Err(e) = rename(target, &old) {
                failed = Some(e);
                break;
            }
        }
        if let Some(stage) = stage {
            if let Err(e) = rename(stage, target) {
                if had {
                    let _ = rename(&old, target);
                }
                failed = Some(e);
                break;
            }
        }
        done.push((target, stage.as_deref(), had));
    }
    if let Some(e) = failed {
        for (target, stage, had) in done.into_iter().rev() {
            if let Some(stage) = stage {
                let _ = rename(target, stage);
            }
            if had {
                let _ = rename(&old_of(target), target);
            }
        }
        for stage in changes.iter().filter_map(|(_, s)| s.as_ref()) {
            let _ = fs::remove_dir_all(stage);
        }
        return Err(e);
    }
    for (target, ..) in done {
        let _ = fs::remove_dir_all(old_of(target));
    }
    Ok(())
}

/// Parses STORE (method 0) ZIP entries using the Central Directory when present (so archives with
/// bit-3 data descriptors where local header `comp_sz == 0` unpack reliably), falling back to a
/// sequential local-header walk if no End-of-Central-Directory record is present.
fn parse_store_zip_entries(zip_bytes: &[u8]) -> io::Result<Vec<(String, &[u8])>> {
    // Search backwards (within the max 64 KiB ZIP comment window) for EOCD signature `PK\x05\x06`.
    let min_eocd = zip_bytes.len().saturating_sub(65_557);
    if zip_bytes.len() >= 22 {
        for pos in (min_eocd..=zip_bytes.len() - 22).rev() {
            if &zip_bytes[pos..pos + 4] != b"PK\x05\x06" {
                continue;
            }
            let total_entries = u16::from_le_bytes(zip_bytes[pos + 10..pos + 12].try_into().unwrap()) as usize;
            let cd_size = u32::from_le_bytes(zip_bytes[pos + 12..pos + 16].try_into().unwrap()) as usize;
            let cd_off = u32::from_le_bytes(zip_bytes[pos + 16..pos + 20].try_into().unwrap()) as usize;
            if cd_off.saturating_add(cd_size) > pos {
                continue;
            }
            let mut out = Vec::with_capacity(total_entries);
            let mut p = cd_off;
            let cd_end = cd_off + cd_size;
            while p + 46 <= cd_end {
                if &zip_bytes[p..p + 4] != b"PK\x01\x02" {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "corrupt central directory"));
                }
                let method = u16::from_le_bytes(zip_bytes[p + 10..p + 12].try_into().unwrap());
                let comp_sz = u32::from_le_bytes(zip_bytes[p + 20..p + 24].try_into().unwrap()) as usize;
                let name_len = u16::from_le_bytes(zip_bytes[p + 28..p + 30].try_into().unwrap()) as usize;
                let extra_len = u16::from_le_bytes(zip_bytes[p + 30..p + 32].try_into().unwrap()) as usize;
                let comment_len = u16::from_le_bytes(zip_bytes[p + 32..p + 34].try_into().unwrap()) as usize;
                let local_off = u32::from_le_bytes(zip_bytes[p + 42..p + 46].try_into().unwrap()) as usize;
                let name_end = p + 46 + name_len;
                let next_cd = name_end + extra_len + comment_len;
                if next_cd > cd_end {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "truncated central directory entry"));
                }
                if method != 0 {
                    return Err(io::Error::new(io::ErrorKind::Unsupported, "compressed zip entry; apply on relaunch"));
                }
                let name = String::from_utf8_lossy(&zip_bytes[p + 46..name_end]).replace('\\', "/");
                if local_off + 30 > zip_bytes.len() || &zip_bytes[local_off..local_off + 4] != b"PK\x03\x04" {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "bad local header offset"));
                }
                let lh_name_len = u16::from_le_bytes(zip_bytes[local_off + 26..local_off + 28].try_into().unwrap()) as usize;
                let lh_extra_len = u16::from_le_bytes(zip_bytes[local_off + 28..local_off + 30].try_into().unwrap()) as usize;
                let data_start = local_off + 30 + lh_name_len + lh_extra_len;
                let data_end = data_start.saturating_add(comp_sz);
                if data_end > zip_bytes.len() {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "truncated zip entry data"));
                }
                out.push((name, &zip_bytes[data_start..data_end]));
                p = next_cd;
            }
            return Ok(out);
        }
    }

    // Fallback: local header walk (for headless/streamed STORE zips without EOCD)
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 30 <= zip_bytes.len() {
        let sig = u32::from_le_bytes(zip_bytes[i..i + 4].try_into().unwrap());
        if sig != 0x0403_4b50 {
            break;
        }
        let method = u16::from_le_bytes(zip_bytes[i + 8..i + 10].try_into().unwrap());
        let comp_sz = u32::from_le_bytes(zip_bytes[i + 18..i + 22].try_into().unwrap()) as usize;
        let name_len = u16::from_le_bytes(zip_bytes[i + 26..i + 28].try_into().unwrap()) as usize;
        let extra_len = u16::from_le_bytes(zip_bytes[i + 28..i + 30].try_into().unwrap()) as usize;
        let name_start = i + 30;
        let data_start = name_start + name_len + extra_len;
        let data_end = data_start.saturating_add(comp_sz);
        if data_end > zip_bytes.len() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "truncated zip entry"));
        }
        if method != 0 {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "compressed zip entry; apply on relaunch"));
        }
        let name = String::from_utf8_lossy(&zip_bytes[name_start..name_start + name_len]).replace('\\', "/");
        out.push((name, &zip_bytes[data_start..data_end]));
        i = data_end;
    }
    Ok(out)
}

fn http_upload(addr: SocketAddr, password: &str, title: &str, zip_bytes: &[u8]) -> io::Result<u32> {
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(5))?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(15)));
    let clean_title: String = title.chars().filter(|c| !c.is_control()).take(60).collect();
    let mut req = format!(
        "POST /save/upload HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/zip\r\nContent-Length: {}\r\nX-Save-Title: {clean_title}\r\n",
        zip_bytes.len()
    );
    if !password.is_empty() {
        req.push_str(&format!("X-Coop-Password: {password}\r\n"));
    }
    req.push_str("Connection: close\r\n\r\n");
    s.write_all(req.as_bytes())?;
    super::worldlog::send_paced(&mut s, zip_bytes, addr.ip())?;
    s.flush()?;
    let (status, _hdrs, body) = read_http_resp(&mut s)?;
    if !status.contains("200") {
        return Err(io::Error::other(format!("HTTP {status}")));
    }
    let text = String::from_utf8_lossy(&body);
    let rev = parse_json_u32(&text, "revision").unwrap_or(1);
    Ok(rev)
}

fn http_download(addr: SocketAddr, password: &str) -> io::Result<(u32, String, String, Vec<u8>)> {
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(5))?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(15)));
    let mut req = format!("GET /save/download HTTP/1.1\r\nHost: {addr}\r\n");
    if !password.is_empty() {
        req.push_str(&format!("X-Coop-Password: {password}\r\n"));
    }
    req.push_str("Connection: close\r\n\r\n");
    s.write_all(req.as_bytes())?;
    s.flush()?;
    let (status, hdrs, body) = read_http_resp(&mut s)?;
    if !status.contains("200") {
        return Err(io::Error::other(format!("HTTP {status}")));
    }
    let rev = hdrs.get("x-save-revision").and_then(|v| v.parse().ok()).unwrap_or(1);
    let sha = hdrs.get("x-save-sha256").cloned().unwrap_or_default();
    let title = hdrs.get("x-save-title").cloned().unwrap_or_default();
    Ok((rev, sha, title, body))
}

fn read_http_resp(s: &mut TcpStream) -> io::Result<(String, BTreeMap<String, String>, Vec<u8>)> {
    let mut raw = Vec::new();
    s.read_to_end(&mut raw)?;
    let sep = raw.windows(4).position(|w| w == b"\r\n\r\n").ok_or_else(|| io::Error::other("malformed HTTP"))?;
    let head = String::from_utf8_lossy(&raw[..sep]);
    let mut lines = head.lines();
    let status = lines.next().unwrap_or("").to_string();
    let mut hdrs = BTreeMap::new();
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            hdrs.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    Ok((status, hdrs, raw[sep + 4..].to_vec()))
}

fn parse_json_u32(text: &str, key: &str) -> Option<u32> {
    let needle = format!("\"{key}\"");
    let at = text.find(&needle)?;
    let rest = &text[at + needle.len()..];
    let colon = rest.find(':')?;
    let digits: String = rest[colon + 1..].trim_start().chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Passing the host on packed the save while the game was writing it, and the next host went on from that.
    #[test]
    fn a_save_is_packed_again_when_it_changed_meanwhile() {
        let version = std::cell::Cell::new(1u64);
        // The game writes during the first two.
        let mut left = 2;
        let mut pack = || {
            let was = version.get();
            if left > 0 {
                left -= 1;
                version.set(was + 1);
            }
            Ok(was)
        };
        assert_eq!(pack_whole(|| Some(version.get()), &mut pack, 6, Duration::ZERO), Some((3, 3)));
        let mut always = || { version.set(version.get() + 1); Ok(()) };
        assert_eq!(pack_whole(|| Some(version.get()), &mut always, 6, Duration::ZERO), None);
        assert_eq!(pack_whole(|| Some(1), || Err::<(), _>(io::Error::other("locked")), 3, Duration::ZERO), None);
    }

    #[test]
    fn store_zip_round_trip_preserves_settings_and_replaces_stale_versions() {
        let tmp = std::env::temp_dir().join(format!("coop-zip-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let src = tmp.join("src");
        let dst = tmp.join("dst");
        fs::create_dir_all(src.join("cfg/SARC0005~a/v2")).unwrap();
        fs::create_dir_all(src.join("cfg/SettingsProfileSettings~b/v1")).unwrap();
        fs::create_dir_all(dst.join("cfg/SARC0005~a/v1")).unwrap();
        fs::create_dir_all(dst.join("cfg/SARC0009~old/v1")).unwrap();
        fs::create_dir_all(dst.join("cfg/SettingsProfileSettings~b/v1")).unwrap();
        fs::write(src.join("cfg/SARC0005~a/v2/0"), b"HOST_STORY_V2").unwrap();
        fs::write(src.join("cfg/SettingsProfileSettings~b/v1/0"), b"HOST_SETTINGS").unwrap();
        fs::write(src.join(".story-coop-active"), b"marker").unwrap();
        fs::write(dst.join("cfg/SARC0005~a/v1/0"), b"OLD_STALE_V1").unwrap();
        fs::write(dst.join("cfg/SARC0009~old/v1/0"), b"OLD_CAMPAIGN_SLOT").unwrap();
        fs::write(dst.join("cfg/SettingsProfileSettings~b/v1/0"), b"FRIEND_SETTINGS").unwrap();

        let (zip, _) = pack_save_zip(&src).unwrap();
        assert_eq!(&zip[..4], b"PK\x03\x04");
        assert!(!zip.windows(13).any(|w| w == b"HOST_SETTINGS"), "the host's settings stay on their PC");
        let n = unpack_store_zip_preserving_settings(&zip, &dst).unwrap();
        assert_eq!(n, 1);
        assert_eq!(fs::read(dst.join("cfg/SARC0005~a/v2/0")).unwrap(), b"HOST_STORY_V2");
        assert!(!dst.join("cfg/SARC0005~a/v1").exists(), "stale v1 dir must be cleaned on replace");
        assert!(!dst.join("cfg/SARC0009~old").exists(), "stale SARC from previous campaign must be removed");
        assert_eq!(fs::read(dst.join("cfg/SettingsProfileSettings~b/v1/0")).unwrap(), b"FRIEND_SETTINGS");
        assert!(!dst.join(".story-coop-active").exists(), "dotfiles must never be packed into save zip");
        let _ = fs::remove_dir_all(&tmp);
    }

    /// The archive comes from the other player's PC: no name in it may lead out of the save folder.
    #[test]
    fn an_entry_name_cannot_leave_the_save_folder() {
        let tmp = std::env::temp_dir().join(format!("coop-escape-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let user = tmp.join("user");
        fs::create_dir_all(&user).unwrap();
        // A path without its drive is still rooted: `join` puts it at the top of the drive.
        let outside = tmp.join("outside").to_string_lossy().replace('\\', "/");
        let rooted = outside.split_once(':').map_or(outside.clone(), |(_, p)| p.to_string());
        for bad in [format!("cfg/SARC0001~a/{rooted}"), format!("{rooted}/c/0"), format!("cfg/{rooted}/0"), "cfg/./v1/0".into()] {
            let zip = build_store_zip(&[(format!("{USER_DIR}/{bad}"), b"x".to_vec())]);
            assert!(unpack_store_zip_preserving_settings(&zip, &user).is_err(), "{bad}");
            assert!(!tmp.join("outside").exists(), "{bad} was written outside");
        }
        let _ = fs::remove_dir_all(&tmp);
    }

    /// A container the game holds open leaves every container as it was (nothing is written over in place).
    #[cfg(windows)]
    #[test]
    fn a_held_container_leaves_the_whole_save_as_it_was() {
        use std::os::windows::fs::OpenOptionsExt;
        let tmp = std::env::temp_dir().join(format!("coop-held-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let cfg = tmp.join("cfg");
        for (name, data) in [("Player~a", "old-player"), ("SARC0005~b", "old-story")] {
            fs::create_dir_all(cfg.join(name).join("v1")).unwrap();
            fs::write(cfg.join(name).join("v1/0"), data).unwrap();
        }
        let zip = build_store_zip(&[
            (format!("{USER_DIR}/cfg/Player~a/v2/0"), b"new-player".to_vec()),
            (format!("{USER_DIR}/cfg/SARC0005~b/v2/0"), b"new-story".to_vec()),
        ]);
        let held = fs::OpenOptions::new().read(true).share_mode(0).open(cfg.join("SARC0005~b/v1/0")).unwrap();
        assert!(unpack_store_zip_preserving_settings(&zip, &tmp).is_err());
        drop(held);
        assert_eq!(fs::read(cfg.join("Player~a/v1/0")).unwrap(), b"old-player");
        assert_eq!(fs::read(cfg.join("SARC0005~b/v1/0")).unwrap(), b"old-story");
        assert!(!cfg.join("Player~a/v2").exists());
        assert_eq!(unpack_store_zip_preserving_settings(&zip, &tmp).unwrap(), 2);
        assert_eq!(fs::read(cfg.join("SARC0005~b/v2/0")).unwrap(), b"new-story");
        assert_eq!(fs::read_dir(&cfg).unwrap().count(), 2, "nothing left behind");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn a_failing_upload_is_tried_less_and_less_often() {
        assert_eq!([1, 2, 3, 6, 40].map(|n| retry_wait(n).as_secs()), [4, 8, 16, 60, 60]);
    }

    #[test]
    fn a_save_made_while_we_were_away_is_fetched() {
        assert_eq!(revision_on_connect(0, 19), 19, "the launcher installed it");
        assert_eq!(revision_on_connect(18, 19), 18, "19 is still to come");
        assert_eq!(revision_on_connect(19, 19), 19);
        assert_eq!(revision_on_connect(19, 1), 1, "a new campaign");
    }

    /// The real server and a save folder: the answer to our upload got lost, and the game has saved again since.
    #[test]
    fn our_own_upload_never_replaces_a_newer_save() {
        let tmp = std::env::temp_dir().join(format!("coop-own-upload-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let (shared, saves) = (tmp.join("host/shared-save"), tmp.join("friend/a/b").join(USER_DIR));
        let blob = saves.join("cfg/SARC0001~x/v1/0");
        fs::create_dir_all(blob.parent().unwrap()).unwrap();
        fs::write(&blob, b"first").unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let srv = revived_server::save_sync::spawn("127.0.0.1", 0, &shared, String::new(), 1, tx).unwrap();
        srv.set_allowed_uploader(Some(srv.addr.ip()));
        let (zip, _) = pack_save_zip(&saves).unwrap();
        http_upload(srv.addr, "", "t", &zip).unwrap();
        fs::write(&blob, b"second").unwrap();
        let sha = hex32(&sha256(&zip));
        let (rev, applied) = download_and_apply(srv.addr, "", &saves, "t", &sha, &|_| {}).unwrap();
        assert!(rev > 0 && !applied);
        assert_eq!(fs::read(&blob).unwrap(), b"second");
        assert!(download_and_apply(srv.addr, "", &saves, "t", "", &|_| {}).unwrap().1);
        assert_eq!(fs::read(&blob).unwrap(), b"first");
        srv.stop();
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn central_directory_handles_bit3_data_descriptor_zero_local_sizes() {
        let tmp = std::env::temp_dir().join(format!("coop-zip-dd-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let dst = tmp.join("dst");
        let mut zip = build_store_zip(&[(
            "0009000000000001/cfg/SARC0005~a/v3/0".into(),
            b"DATA_DESCRIPTOR_SAVE".to_vec(),
        )]);
        // Simulate a streaming ZIP writer that sets bit 3 and zeroes local header comp/uncomp sizes
        // while keeping the true size in the Central Directory.
        zip[6] |= 0x08;
        zip[18..26].fill(0);

        let n = unpack_store_zip_preserving_settings(&zip, &dst).unwrap();
        assert_eq!(n, 1);
        assert_eq!(fs::read(dst.join("cfg/SARC0005~a/v3/0")).unwrap(), b"DATA_DESCRIPTOR_SAVE");
        let _ = fs::remove_dir_all(&tmp);
    }
}
