//! GTA VI Story Mode Co-op Launcher backend:
//! - Multi-savegame discovery (personal LarpCity slots, personal backups, active co-op campaign,
//!   named campaigns, rolling backups, baseline, and custom ZIP/folder imports).
//! - Uncompressed STORE ZIP packer (full profile OR single selected `SARC*` slot + `Player` + settings).
//! - Safe LarpCity save installer (backs up personal saves once, preserves exact
//!   `SettingsProfileSettings~*` folder name, places `.story-coop-active` outside `0009000000000001`).
//! - Live HTTP Save Sync probe & SHA-256 verified downloader for Friend (Client).
//! - BOM-less `story-coop-server.toml` writer, server process helper, and LarpCity launcher.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Local, TimeZone};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::larp::{self, Console};
use crate::saves::{self, Slot, USER};

pub const COOP_VERSION: &str = "0.9.5";
pub const MARKER_NAME: &str = ".story-coop-active";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentHost {
    pub ip: String,
    pub port: u16,
    pub sync_port: u16,
    pub label: String,
    pub favourite: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SelectedSave {
    /// Resume whatever is currently in `shared-save\current.zip`.
    #[default]
    CurrentCampaign,
    /// Package one specific `SARC*` container (+ `Player*` + settings) from a personal save folder.
    PersonalSlot {
        user_dir: PathBuf,
        cfg_dir: String,
        container_dir: String,
        title: String,
        slot_label: String,
    },
    /// Package ALL slots from a `0009000000000001` personal save folder.
    PersonalAll {
        user_dir: PathBuf,
        label: String,
    },
    /// Use a specific `.zip` file (baseline, named campaign, rolling backup, or custom imported ZIP).
    ZipFile {
        path: PathBuf,
        label: String,
    },
}

impl SelectedSave {
    pub fn short_title(&self) -> String {
        match self {
            SelectedSave::CurrentCampaign => "Current Co-op Campaign".into(),
            SelectedSave::PersonalSlot { title, slot_label, .. } => {
                if title.is_empty() {
                    slot_label.clone()
                } else {
                    format!("{title} ({slot_label})")
                }
            }
            SelectedSave::PersonalAll { label, .. } => label.clone(),
            SelectedSave::ZipFile { label, .. } => label.clone(),
        }
    }

    pub fn badge(&self) -> &'static str {
        match self {
            SelectedSave::CurrentCampaign => "Active Co-op",
            SelectedSave::PersonalSlot { .. } => "Personal Slot",
            SelectedSave::PersonalAll { .. } => "All Personal",
            SelectedSave::ZipFile { .. } => "ZIP Archive",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct CoopLauncherConfig {
    pub larp_root: PathBuf,
    pub name: String,
    pub character: String, // "jason" or "lucia"
    pub console: Console,
    pub port: u16,
    pub sync_port: u16,
    pub password: String,
    pub host_ip: String,
    pub theme: String,
    pub keep_server_on_exit: bool,
    pub selected_save: SelectedSave,
    pub recent_hosts: Vec<RecentHost>,
}

impl Default for CoopLauncherConfig {
    fn default() -> Self {
        let default_larp = detect_larp_root().unwrap_or_default();
        Self {
            larp_root: default_larp,
            name: "Jason".into(),
            character: "jason".into(),
            console: Console::SeriesX,
            port: 7777,
            sync_port: 7778,
            password: String::new(),
            host_ip: String::new(),
            theme: "original".into(),
            keep_server_on_exit: true,
            selected_save: SelectedSave::CurrentCampaign,
            recent_hosts: Vec::new(),
        }
    }
}

impl CoopLauncherConfig {
    pub fn config_path(kit_dir: &Path) -> PathBuf {
        kit_dir.join("story-coop-launcher.json")
    }

    pub fn load(kit_dir: &Path, has_server_exe: bool) -> Self {
        let path = Self::config_path(kit_dir);
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(mut cfg) = serde_json::from_str::<Self>(&raw) {
                if cfg.larp_root.as_os_str().is_empty() || !larp::check(&cfg.larp_root).is_larp() {
                    if let Some(found) = detect_larp_root() {
                        cfg.larp_root = found;
                    }
                }
                return cfg;
            }
        }
        let mut cfg = Self::default();
        if !has_server_exe {
            cfg.name = "Lucia".into();
            cfg.console = Console::SeriesS;
        }
        cfg
    }

    pub fn save(&self, kit_dir: &Path) -> io::Result<()> {
        let text = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        fs::write(Self::config_path(kit_dir), text)
    }

    pub fn remember_host(&mut self, ip: &str, port: u16, sync_port: u16, label: &str) {
        let ip = ip.trim().to_string();
        if ip.is_empty() {
            return;
        }
        if let Some(existing) = self.recent_hosts.iter_mut().find(|h| h.ip == ip && h.port == port) {
            existing.sync_port = sync_port;
            if !label.is_empty() {
                existing.label = label.to_string();
            }
            return;
        }
        self.recent_hosts.insert(
            0,
            RecentHost {
                ip,
                port,
                sync_port,
                label: label.to_string(),
                favourite: false,
            },
        );
        self.recent_hosts.truncate(12);
    }
}

/// Auto-detects LarpCity folder (`H:\Downloads\Larp`, `larp::candidates()`, etc.).
pub fn detect_larp_root() -> Option<PathBuf> {
    let mut tries = vec![PathBuf::from(r"H:\Downloads\Larp")];
    tries.extend(larp::candidates());
    for p in tries {
        if larp::check(&p).is_larp() {
            return Some(p);
        }
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveCategory {
    ActiveCoop,
    Personal,
    Campaign,
    Backup,
}

#[derive(Clone, Debug)]
pub struct SaveCatalogItem {
    pub id: String,
    pub category: SaveCategory,
    pub title: String,
    pub subtitle: String,
    pub slot_info: String,
    pub modified: u64,
    pub size_bytes: u64,
    pub source_path: PathBuf,
    pub selection: SelectedSave,
    pub slot_summaries: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RemoteSaveMeta {
    pub revision: u32,
    pub title: String,
    pub sha256: String,
    pub size: usize,
    pub updated_at: u64,
    pub host_character: String,
}

#[derive(Clone, Debug)]
pub struct HostProbeResult {
    pub meta: RemoteSaveMeta,
    pub ping_ms: u32,
}

/// Returns the host's personal `0009000000000001` source directory:
/// if co-op mode is active (`.story-coop-active` present), prefers the preserved `LATEST-PERSONAL.txt`
/// backup so the Host sees their real untouched personal saves; otherwise reads live LarpCity saves.
pub fn personal_user_dir(larp_root: &Path) -> Option<(PathBuf, bool)> {
    let saves_root = saves::larp_saves(larp_root);
    let live_user = saves_root.join(USER);
    let marker = saves_root.join(MARKER_NAME);
    let old_marker = live_user.join(MARKER_NAME);
    let coop_active = marker.is_file() || old_marker.is_file();

    let latest_ptr = larp_root.join("save-backups").join("LATEST-PERSONAL.txt");
    if coop_active {
        if let Ok(raw) = fs::read_to_string(&latest_ptr) {
            let bak_user = PathBuf::from(raw.trim()).join(USER);
            if bak_user.is_dir() {
                return Some((bak_user, true));
            }
        }
    }
    if live_user.is_dir() {
        return Some((live_user, false));
    }
    if let Ok(raw) = fs::read_to_string(&latest_ptr) {
        let bak_user = PathBuf::from(raw.trim()).join(USER);
        if bak_user.is_dir() {
            return Some((bak_user, true));
        }
    }
    None
}

/// Scans all available saves the Host can choose from (active co-op, personal slots, named campaigns,
/// rolling backups, and baseline).
pub fn scan_save_catalog(kit_dir: &Path, larp_root: &Path) -> Vec<SaveCatalogItem> {
    let mut items = Vec::new();
    let shared_dir = kit_dir.join("shared-save");

    // 1. Active Co-op Campaign (`shared-save\current.zip`)
    let cur_zip = shared_dir.join("current.zip");
    if cur_zip.is_file() {
        let meta = read_local_meta(&shared_dir);
        let zip_info = inspect_zip_summary(&cur_zip);
        let title = meta
            .as_ref()
            .filter(|m| !m.title.is_empty())
            .map(|m| m.title.clone())
            .or_else(|| zip_info.newest_title.clone())
            .unwrap_or_else(|| "Shared Story Save".into());
        let rev_str = meta
            .as_ref()
            .map(|m| format!("Rev #{}", m.revision))
            .unwrap_or_else(|| "Rev #1".into());
        items.push(SaveCatalogItem {
            id: "active:current".into(),
            category: SaveCategory::ActiveCoop,
            title,
            subtitle: "Active Co-op Campaign (shared-save\\current.zip)".into(),
            slot_info: rev_str,
            modified: file_mtime(&cur_zip),
            size_bytes: file_size(&cur_zip),
            source_path: cur_zip,
            selection: SelectedSave::CurrentCampaign,
            slot_summaries: zip_info.slot_lines,
        });
    }

    // 2. Personal LarpCity Saves (every individual SARC* slot + an "All Personal Slots" option!)
    if larp::check(larp_root).is_larp() {
        if let Some((p_user, from_backup)) = personal_user_dir(larp_root) {
            let origin_tag = if from_backup {
                "Personal Save Backup"
            } else {
                "Personal LarpCity Save"
            };
            let containers = list_story_containers(&p_user);
            let mut all_summaries = Vec::new();
            let mut newest_mod = 0u64;
            for c in &containers {
                newest_mod = newest_mod.max(c.slot.modified);
                let title = c.slot.label();
                let slot_lbl = c.slot.slot_name();
                all_summaries.push(format!("{slot_lbl}: {title}"));
                items.push(SaveCatalogItem {
                    id: format!("personal-slot:{}:{}", c.cfg_dir, c.container_dir),
                    category: SaveCategory::Personal,
                    title: title.clone(),
                    subtitle: format!("{origin_tag} · {} (v{})", c.container_dir, c.slot.version),
                    slot_info: slot_lbl.clone(),
                    modified: c.slot.modified,
                    size_bytes: dir_size(&p_user.join(&c.cfg_dir).join(&c.container_dir)),
                    source_path: p_user.join(&c.cfg_dir).join(&c.container_dir),
                    selection: SelectedSave::PersonalSlot {
                        user_dir: p_user.clone(),
                        cfg_dir: c.cfg_dir.clone(),
                        container_dir: c.container_dir.clone(),
                        title,
                        slot_label: slot_lbl.clone(),
                    },
                    slot_summaries: vec![format!("{slot_lbl}: {} ({})", c.slot.label(), fmt_time(c.slot.modified))],
                });
            }
            if containers.len() > 1 {
                let label = format!("All Personal Slots ({} saves)", containers.len());
                items.push(SaveCatalogItem {
                    id: "personal-all".into(),
                    category: SaveCategory::Personal,
                    title: label.clone(),
                    subtitle: format!("{origin_tag} · Full 0009000000000001 profile"),
                    slot_info: format!("{} slots", containers.len()),
                    modified: newest_mod,
                    size_bytes: dir_size(&p_user),
                    source_path: p_user.clone(),
                    selection: SelectedSave::PersonalAll { user_dir: p_user, label },
                    slot_summaries: all_summaries,
                });
            }
        }
    }

    // 3. Named Campaigns (`<kit_dir>\campaigns\*.zip`)
    let campaigns_dir = kit_dir.join("campaigns");
    if let Ok(rd) = fs::read_dir(&campaigns_dir) {
        let mut zips: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file() && saves::is_zip_path(p))
            .collect();
        zips.sort_by_key(|p| std::cmp::Reverse(file_mtime(p)));
        for zp in zips {
            let fname = zp.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let info = inspect_zip_summary(&zp);
            let title = info.newest_title.clone().unwrap_or_else(|| fname.clone());
            let label = format!("{title} [{fname}]");
            items.push(SaveCatalogItem {
                id: format!("campaign:{}", zp.display()),
                category: SaveCategory::Campaign,
                title,
                subtitle: format!("Saved Campaign · {fname}.zip"),
                slot_info: format!("{} slot(s)", info.slot_lines.len().max(1)),
                modified: file_mtime(&zp),
                size_bytes: file_size(&zp),
                source_path: zp.clone(),
                selection: SelectedSave::ZipFile { path: zp, label },
                slot_summaries: info.slot_lines,
            });
        }
    }

    // 4. Baseline + Rolling Backups (`shared-save\baseline-save.zip` and `shared-save\backups\*.zip`)
    let baseline = shared_dir.join("baseline-save.zip");
    if baseline.is_file() {
        let info = inspect_zip_summary(&baseline);
        let title = info.newest_title.clone().unwrap_or_else(|| "Baseline Save".into());
        let label = format!("{title} (Baseline)");
        items.push(SaveCatalogItem {
            id: "backup:baseline".into(),
            category: SaveCategory::Backup,
            title,
            subtitle: "Original Baseline · shared-save\\baseline-save.zip".into(),
            slot_info: "Baseline".into(),
            modified: file_mtime(&baseline),
            size_bytes: file_size(&baseline),
            source_path: baseline.clone(),
            selection: SelectedSave::ZipFile { path: baseline, label },
            slot_summaries: info.slot_lines,
        });
    }
    let bak_dir = shared_dir.join("backups");
    if let Ok(rd) = fs::read_dir(&bak_dir) {
        let mut zips: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file() && saves::is_zip_path(p))
            .collect();
        zips.sort_by_key(|p| std::cmp::Reverse(file_mtime(p)));
        for zp in zips {
            let fname = zp.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let info = inspect_zip_summary(&zp);
            let title = info.newest_title.clone().unwrap_or_else(|| fname.clone());
            let label = format!("{title} ({fname})");
            items.push(SaveCatalogItem {
                id: format!("backup:{}", zp.display()),
                category: SaveCategory::Backup,
                title,
                subtitle: format!("Rolling Backup · backups\\{fname}"),
                slot_info: fname.trim_end_matches(".zip").to_string(),
                modified: file_mtime(&zp),
                size_bytes: file_size(&zp),
                source_path: zp.clone(),
                selection: SelectedSave::ZipFile { path: zp, label },
                slot_summaries: info.slot_lines,
            });
        }
    }

    items
}

struct StoryContainerEntry {
    cfg_dir: String,
    container_dir: String,
    slot: Slot,
}

fn list_story_containers(user_dir: &Path) -> Vec<StoryContainerEntry> {
    let mut out = Vec::new();
    let Ok(cfgs) = fs::read_dir(user_dir) else { return out };
    for cfg in cfgs.flatten().filter(|e| e.path().is_dir()) {
        let cfg_name = cfg.file_name().to_string_lossy().into_owned();
        let Ok(containers) = fs::read_dir(cfg.path()) else { continue };
        for c in containers.flatten().filter(|e| e.path().is_dir()) {
            let cname = c.file_name().to_string_lossy().into_owned();
            if !cname.starts_with("SARC") || !cname.contains('~') || cname.ends_with(".gone") {
                continue;
            }
            if let Some(slot) = read_single_slot(&c.path()) {
                out.push(StoryContainerEntry {
                    cfg_dir: cfg_name.clone(),
                    container_dir: cname,
                    slot,
                });
            }
        }
    }
    out.sort_by(|a, b| b.slot.modified.cmp(&a.slot.modified));
    out
}

fn read_single_slot(folder: &Path) -> Option<Slot> {
    let mut versions: Vec<u32> = fs::read_dir(folder)
        .ok()?
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| {
            let s = e.file_name().to_string_lossy().into_owned();
            let n: u32 = s.strip_prefix('v')?.parse().ok()?;
            (n > 0 && format!("v{n}") == s).then_some(n)
        })
        .collect();
    versions.sort_unstable_by(|a, b| b.cmp(a));
    for n in versions {
        let dir = folder.join(format!("v{n}"));
        let names = fs::read(dir.join("manifest")).ok().and_then(|b| saves::manifest(&b))?;
        let blobs = &names[2..];
        let data_idx = blobs.iter().position(|b| b == "Save Game Data").unwrap_or(0);
        let title = fs::read(dir.join(data_idx.to_string())).ok().and_then(|b| saves::title(&b));
        let modified = fs::read_dir(&dir)
            .ok()?
            .flatten()
            .filter_map(|e| e.metadata().ok()?.modified().ok())
            .filter_map(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .max()
            .unwrap_or(0);
        return Some(Slot {
            title,
            name: names[0].clone(),
            display: names[1].clone(),
            version: n,
            modified,
        });
    }
    None
}

#[derive(Default)]
struct ZipSummary {
    newest_title: Option<String>,
    slot_lines: Vec<String>,
}

fn inspect_zip_summary(path: &Path) -> ZipSummary {
    let mut out = ZipSummary::default();
    let Ok(f) = fs::File::open(path) else { return out };
    let Ok(mut z) = zip::ZipArchive::new(f) else { return out };
    let mut seen: BTreeMap<String, (u32, String)> = BTreeMap::new();
    for i in 0..z.len() {
        let Ok(mut entry) = z.by_index(i) else { continue };
        let Ok(name_raw) = entry.name() else { continue };
        let name = name_raw.replace('\\', "/");
        if !name.contains("/SARC") || !name.ends_with("/0") {
            continue;
        }
        let mut head = [0u8; 320];
        let n = entry.read(&mut head).unwrap_or(0);
        if let Some(t) = saves::title(&head[..n]) {
            let parts: Vec<&str> = name.split('/').collect();
            let container = parts.iter().find(|p| p.starts_with("SARC")).copied().unwrap_or("SARC");
            let vnum = parts
                .iter()
                .find_map(|p| p.strip_prefix('v')?.parse::<u32>().ok())
                .unwrap_or(0);
            let slot_num = container
                .get(4..8)
                .and_then(|d| d.parse::<u32>().ok())
                .map(|s| format!("Slot {}", s + 1))
                .unwrap_or_else(|| container.to_string());
            let clean_t = t.trim().to_string();
            let key = container.to_string();
            if seen.get(&key).is_none_or(|(prev_v, _)| vnum >= *prev_v) {
                seen.insert(key, (vnum, format!("{slot_num}: {clean_t}")));
                out.newest_title = Some(clean_t);
            }
        }
    }
    out.slot_lines = seen.into_values().map(|(_, s)| s).collect();
    out
}

pub fn read_local_meta(shared_dir: &Path) -> Option<RemoteSaveMeta> {
    let raw = fs::read_to_string(shared_dir.join("meta.json")).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Packages `user_dir` (`0009000000000001`) into an uncompressed (STORE) ZIP compatible with both
/// `Expand-Archive` and `story-coop.dll`'s live save unpacker.
/// When `only_sarc` is `Some((cfg_dir, container_dir))`, only that story `SARC*` slot is included
/// (alongside `Player*` and `SettingsProfileSettings*` in that config dir).
pub fn pack_user_dir_to_store_zip(
    user_dir: &Path,
    only_sarc: Option<(&str, &str)>,
) -> io::Result<Vec<u8>> {
    let mut files = Vec::new();
    collect_files_filtered(user_dir, user_dir, only_sarc, &mut files)?;
    files.sort_by(|a, b| a.0.cmp(&b.0));
    if files.is_empty() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "No save files found to package"));
    }
    let mut buf = io::Cursor::new(Vec::new());
    {
        let mut zw = zip::ZipWriter::new(&mut buf);
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (rel, path) in files {
            let zip_name = format!("{USER}/{rel}");
            zw.start_file(zip_name, opts).map_err(io::Error::other)?;
            let data = fs::read(&path)?;
            zw.write_all(&data)?;
        }
        zw.finish().map_err(io::Error::other)?;
    }
    Ok(buf.into_inner())
}

fn collect_files_filtered(
    root: &Path,
    dir: &Path,
    only_sarc: Option<(&str, &str)>,
    out: &mut Vec<(String, PathBuf)>,
) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let fname = entry.file_name().to_string_lossy().into_owned();
        if fname.starts_with('.') || fname.ends_with(".coop_tmp") || fname.ends_with(".gone") {
            continue;
        }
        let p = entry.path();
        // Each player's graphics, controls and audio are their own.
        if p.is_dir() && fname.starts_with("SettingsProfileSettings") {
            continue;
        }
        if p.is_dir() {
            collect_files_filtered(root, &p, only_sarc, out)?;
        } else if p.is_file() {
            let rel = p.strip_prefix(root).unwrap_or(&p).to_string_lossy().replace('\\', "/");
            if let Some((want_cfg, want_sarc)) = only_sarc {
                let mut parts = rel.splitn(3, '/');
                let (Some(cfg), Some(container)) = (parts.next(), parts.next()) else {
                    continue;
                };
                if cfg != want_cfg {
                    continue;
                }
                if container.starts_with("SARC") && container != want_sarc {
                    continue;
                }
            }
            out.push((rel, p));
        }
    }
    Ok(())
}

/// Converts any ZIP (including DEFLATE zips from the internet) into a clean STORE ZIP rooted at
/// `0009000000000001/...` so the in-game live save syncer can always unpack it cleanly!
pub fn normalize_zip_to_store(src_zip: &Path) -> io::Result<Vec<u8>> {
    let tmp = std::env::temp_dir().join(format!("story-coop-norm-{}-{}", std::process::id(), unix_now()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp)?;
    let res: io::Result<Vec<u8>> = (|| {
        let f = fs::File::open(src_zip)?;
        let mut z = zip::ZipArchive::new(f).map_err(io::Error::other)?;
        z.extract(&tmp).map_err(io::Error::other)?;
        let user = saves::find_user(&tmp).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, format!("ZIP does not contain a {USER} save folder"))
        })?;
        pack_user_dir_to_store_zip(&user, None)
    })();
    let _ = fs::remove_dir_all(&tmp);
    res
}

/// Materializes the Host's `SelectedSave` into `shared-save\current.zip`.
/// Returns `(changed, current_zip_path, title)`.
pub fn materialize_host_save(kit_dir: &Path, selected: &SelectedSave) -> io::Result<(bool, PathBuf, String)> {
    let shared_dir = kit_dir.join("shared-save");
    fs::create_dir_all(&shared_dir)?;
    let current_zip = shared_dir.join("current.zip");
    let baseline_zip = shared_dir.join("baseline-save.zip");

    let new_bytes: Option<Vec<u8>> = match selected {
        SelectedSave::CurrentCampaign => {
            if !current_zip.is_file() {
                if baseline_zip.is_file() {
                    fs::copy(&baseline_zip, &current_zip)?;
                } else {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        "No active co-op save yet. Pick one of your personal saves in the Saves tab!",
                    ));
                }
            }
            None
        }
        SelectedSave::PersonalSlot { user_dir, cfg_dir, container_dir, .. } => {
            Some(pack_user_dir_to_store_zip(user_dir, Some((cfg_dir, container_dir)))?)
        }
        SelectedSave::PersonalAll { user_dir, .. } => Some(pack_user_dir_to_store_zip(user_dir, None)?),
        SelectedSave::ZipFile { path, .. } => {
            if path == &current_zip {
                None
            } else {
                Some(normalize_zip_to_store(path)?)
            }
        }
    };

    let mut changed = false;
    if let Some(bytes) = new_bytes {
        changed = replace_current_zip(&shared_dir, &bytes)?;
    }

    let summary = inspect_zip_summary(&current_zip);
    let title = summary
        .newest_title
        .unwrap_or_else(|| selected.short_title());
    Ok((changed, current_zip, title))
}

/// Makes `bytes` the shared save, with the one before it kept. Returns whether it is another one.
fn replace_current_zip(shared_dir: &Path, bytes: &[u8]) -> io::Result<bool> {
    let current = shared_dir.join("current.zip");
    if fs::read(&current).is_ok_and(|b| b == bytes) {
        return Ok(false);
    }
    if current.is_file() {
        let baks = shared_dir.join("backups");
        fs::create_dir_all(&baks)?;
        let stamp = Local::now().format("%Y%m%d-%H%M%S");
        fs::copy(&current, baks.join(format!("before-switch-{stamp}.zip")))?;
    }
    let tmp = shared_dir.join("current.zip.tmp");
    fs::write(&tmp, bytes)?;
    fs::rename(&tmp, &current)?;
    Ok(true)
}

/// A save in LarpCity's folder that never got into the shared save.
pub struct UnsyncedSave {
    pub title: String,
    pub modified: u64,
    zip: Vec<u8>,
}

/// The game was closed before its last save had been sent (that takes a few seconds), or the server wasn't running: the
/// next start put the older shared save over it. `None` also when the folder holds no co-op save.
pub fn find_unsynced_save(kit_dir: &Path, larp_root: &Path) -> io::Result<Option<UnsyncedSave>> {
    let saves_root = saves::larp_saves(larp_root);
    let user = saves_root.join(USER);
    let current = kit_dir.join("shared-save").join("current.zip");
    if !saves_root.join(MARKER_NAME).is_file() || !user.is_dir() || !current.is_file() {
        return Ok(None);
    }
    let shared_at = file_mtime(&current);
    let mut shared = zip::ZipArchive::new(fs::File::open(&current)?).map_err(io::Error::other)?;
    let mut known: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for i in 0..shared.len() {
        let mut f = shared.by_index(i).map_err(io::Error::other)?;
        let name = String::from_utf8_lossy(f.name_raw()).replace('\\', "/");
        if name.contains("/SARC") {
            let mut data = Vec::new();
            f.read_to_end(&mut data)?;
            known.insert(name, data);
        }
    }
    let mut files = Vec::new();
    collect_files_filtered(&user, &user, None, &mut files)?;
    // By what is in them as well: unpacking alone makes files newer than the archive.
    let mut modified = 0;
    for (rel, path) in files.iter().filter(|(rel, _)| rel.contains("/SARC")) {
        let at = file_mtime(path);
        if at > shared_at + 3 && known.get(&format!("{USER}/{rel}")) != Some(&fs::read(path)?) {
            modified = modified.max(at);
        }
    }
    if modified == 0 {
        return Ok(None);
    }
    let title = list_story_containers(&user).into_iter().max_by_key(|c| c.slot.modified).map(|c| c.slot.label()).unwrap_or_default();
    Ok(Some(UnsyncedSave { title, modified, zip: pack_user_dir_to_store_zip(&user, None)? }))
}

/// `share`: it becomes the shared save (the server must not be running). Otherwise it is kept among the backups.
pub fn settle_unsynced_save(kit_dir: &Path, save: &UnsyncedSave, share: bool) -> io::Result<()> {
    let shared = kit_dir.join("shared-save");
    if share {
        return replace_current_zip(&shared, &save.zip).map(|_| ());
    }
    let baks = shared.join("backups");
    fs::create_dir_all(&baks)?;
    fs::write(baks.join(format!("unsynced-local-{}.zip", Local::now().format("%Y%m%d-%H%M%S"))), &save.zip)
}

/// Saves a named snapshot of `shared-save\current.zip` into `<kit_dir>\campaigns\<name>.zip`.
pub fn snapshot_current_to_campaign(kit_dir: &Path, name: &str) -> io::Result<PathBuf> {
    let cur = kit_dir.join("shared-save").join("current.zip");
    if !cur.is_file() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "No active shared-save\\current.zip to snapshot"));
    }
    let clean: String = name
        .trim()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == ' ' { c } else { '_' })
        .collect();
    let clean = clean.trim();
    let fname = if clean.is_empty() {
        format!("campaign-{}", Local::now().format("%Y%m%d-%H%M%S"))
    } else {
        clean.to_string()
    };
    let dir = kit_dir.join("campaigns");
    fs::create_dir_all(&dir)?;
    let dst = dir.join(format!("{fname}.zip"));
    fs::copy(&cur, &dst)?;
    Ok(dst)
}

/// Safely installs a save ZIP into LarpCity:
/// 1. Backs up personal saves on first co-op run (`Larp\save-backups\personal-<timestamp>` + `LATEST-PERSONAL.txt`).
/// 2. Preserves the user's exact `SettingsProfileSettings~*` folder name & contents.
/// 3. Replaces `0009000000000001` cleanly with the archive's contents.
/// 4. Writes `.story-coop-active` OUTSIDE `0009000000000001`.
pub fn install_save_zip_to_larp(larp_root: &Path, zip_path: &Path) -> io::Result<Option<PathBuf>> {
    let saves_root = saves::larp_saves(larp_root);
    let user_save = saves_root.join(USER);
    let marker = saves_root.join(MARKER_NAME);
    let old_marker = user_save.join(MARKER_NAME);
    let backups = larp_root.join("save-backups");

    let mut backed_up_to = None;
    if user_save.is_dir() && !marker.is_file() && !old_marker.is_file() {
        let stamp = Local::now().format("%Y%m%d-%H%M%S");
        let bak_dir = backups.join(format!("personal-{stamp}"));
        fs::create_dir_all(&bak_dir)?;
        saves::copy_dir(&user_save, &bak_dir.join(USER))?;
        fs::write(backups.join("LATEST-PERSONAL.txt"), format!("{}\r\n", bak_dir.display()))?;
        backed_up_to = Some(bak_dir);
    }

    let tmp_extract = std::env::temp_dir().join(format!("story-coop-unpack-{}-{}", std::process::id(), unix_now()));
    let _ = fs::remove_dir_all(&tmp_extract);
    fs::create_dir_all(&tmp_extract)?;

    let res: io::Result<()> = (|| {
        let f = fs::File::open(zip_path)?;
        let mut z = zip::ZipArchive::new(f).map_err(io::Error::other)?;
        z.extract(&tmp_extract).map_err(io::Error::other)?;
        let unpacked_user = saves::find_user(&tmp_extract).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, format!("Save ZIP did not contain {USER}/"))
        })?;

        // The new folder is built beside the old one and only then takes its place: deleted first, a locked file (the
        // game running) left half a save.
        let incoming = saves_root.join(".story-coop-incoming");
        fs::create_dir_all(&saves_root)?;
        let _ = fs::remove_dir_all(&incoming);
        saves::copy_dir(&unpacked_user, &incoming)?;

        // The archive's settings are whoever made it's; ours keep their exact SettingsProfileSettings~* folder.
        for cfg in subdirs(&incoming) {
            for sp in subdirs(&cfg).into_iter().filter(|p| is_settings(p)) {
                fs::remove_dir_all(sp)?;
            }
        }
        if let Some((sp_name, sp_path)) = find_settings_container(&user_save) {
            if let Some(new_cfg) = first_subdir(&incoming) {
                saves::copy_dir(&sp_path, &new_cfg.join(sp_name))?;
            }
        }
        // The marker goes first: cut short between the two, the next run took the co-op save for the personal one and
        // backed it up as that.
        let marked = marker.is_file();
        fs::write(&marker, "managed-by-story-coop\r\n")?;
        replace_dir(&incoming, &user_save, &backups).inspect_err(|_| {
            if !marked {
                let _ = fs::remove_file(&marker);
            }
        })
    })();

    let _ = fs::remove_dir_all(&tmp_extract);
    res?;
    Ok(backed_up_to)
}

/// Folders replaced by the last few joins and restores, kept in `save-backups`.
const KEPT_PREVIOUS: usize = 5;

/// Puts `incoming` where `target` is. What was there goes to `backups\previous-<time>`; if it can't be moved (a file of
/// it is open), nothing has changed.
fn replace_dir(incoming: &Path, target: &Path, backups: &Path) -> io::Result<()> {
    let aside = target.with_file_name(".story-coop-previous");
    let had = target.is_dir();
    if had {
        // Left by a run that was cut short: still somebody's save.
        if aside.exists() {
            keep_previous(&aside, backups)?;
        }
        fs::rename(target, &aside).map_err(|e| {
            io::Error::new(e.kind(), format!("close LarpCity first: the save folder is in use ({e})"))
        })?;
    }
    if let Err(e) = fs::rename(incoming, target) {
        if had {
            fs::rename(&aside, target)?;
        }
        return Err(e);
    }
    if had {
        // (Should this fail, it stays beside the save and is picked up next time.)
        let _ = keep_previous(&aside, backups);
    }
    Ok(())
}

fn keep_previous(from: &Path, backups: &Path) -> io::Result<()> {
    fs::create_dir_all(backups)?;
    let stamp = Local::now().format("%Y%m%d-%H%M%S");
    let dst = (0..)
        .map(|n| backups.join(format!("previous-{stamp}-{n:02}")))
        .find(|p| !p.exists())
        .unwrap_or_else(|| backups.join("previous"));
    // (The saves can be a link to another drive, where a folder can't just be moved to.)
    if fs::rename(from, &dst).is_err() {
        saves::copy_dir(from, &dst)?;
        fs::remove_dir_all(from)?;
    }
    let mut old: Vec<PathBuf> = subdirs(backups)
        .into_iter()
        .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("previous-")))
        .collect();
    old.sort();
    for p in &old[..old.len().saturating_sub(KEPT_PREVIOUS)] {
        let _ = fs::remove_dir_all(p);
    }
    Ok(())
}

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir).map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect()).unwrap_or_default()
}

fn is_settings(p: &Path) -> bool {
    p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("SettingsProfileSettings"))
}

fn first_subdir(dir: &Path) -> Option<PathBuf> {
    fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.is_dir())
}

fn find_settings_container(user_dir: &Path) -> Option<(String, PathBuf)> {
    let cfg = first_subdir(user_dir)?;
    for e in fs::read_dir(&cfg).ok()?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with("SettingsProfileSettings") && e.path().is_dir() {
            return Some((name, e.path()));
        }
    }
    None
}

/// Restores personal solo saves from `Larp\save-backups\LATEST-PERSONAL.txt` and disables `story-coop.dll`.
pub fn restore_personal_saves(larp_root: &Path) -> io::Result<PathBuf> {
    let latest_ptr = larp_root.join("save-backups").join("LATEST-PERSONAL.txt");
    let bak_dir = PathBuf::from(
        fs::read_to_string(&latest_ptr)
            .map_err(|_| io::Error::new(io::ErrorKind::NotFound, "No personal save backup found yet."))?
            .trim(),
    );
    let bak_user = bak_dir.join(USER);
    if !bak_user.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("Backup folder missing: {}", bak_user.display()),
        ));
    }
    let saves_root = saves::larp_saves(larp_root);
    let user_save = saves_root.join(USER);
    let incoming = saves_root.join(".story-coop-incoming");
    fs::create_dir_all(&saves_root)?;
    let _ = fs::remove_dir_all(&incoming);
    saves::copy_dir(&bak_user, &incoming)?;
    replace_dir(&incoming, &user_save, &larp_root.join("save-backups"))?;
    let _ = fs::remove_file(saves_root.join(MARKER_NAME));
    let _ = fs::remove_file(user_save.join(MARKER_NAME));

    let mods_off = larp_root.join("mods-off");
    let primary_mods = larp::mods_dir(larp_root);
    for dir in [
        primary_mods,
        larp_root.join("mods"),
        larp_root.join("bin").join("mods"),
        larp_root.join("runtime").join("bin").join("mods"),
    ] {
        let dll = dir.join("story-coop.dll");
        if dll.is_file() {
            let _ = fs::create_dir_all(&mods_off);
            let _ = fs::rename(&dll, mods_off.join("story-coop.dll")).or_else(|_| {
                fs::copy(&dll, mods_off.join("story-coop.dll"))?;
                fs::remove_file(&dll)
            });
        }
    }
    Ok(bak_dir)
}

/// Installs `mods\story-coop.dll` into the detected runtime's mods folder (`mods\` for LarpCity /
/// larp-more-better / VODKA / Bandaid, `runtime\mods\` for Nerr) and moves conflicting
/// `revived*.dll`/`revived.toml` into `mods-off\`.
pub fn install_story_coop_dll(kit_dir: &Path, larp_root: &Path) -> io::Result<()> {
    let src_dll = kit_dir.join("mods").join("story-coop.dll");
    if !src_dll.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("Missing story-coop.dll at {}", src_dll.display()),
        ));
    }
    let mods_dir = larp::mods_dir(larp_root);
    let bin_mods = larp_root.join("bin").join("mods");
    let rt_bin_mods = larp_root.join("runtime").join("bin").join("mods");
    let mods_off = larp_root.join("mods-off");
    fs::create_dir_all(&mods_dir)?;

    for dir in [&mods_dir, &bin_mods, &rt_bin_mods] {
        if let Ok(rd) = fs::read_dir(dir) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                let lower = name.to_ascii_lowercase();
                if (lower.starts_with("revived") && lower.ends_with(".dll")) || lower == "revived.toml" {
                    let _ = fs::create_dir_all(&mods_off);
                    let dst = mods_off.join(&name);
                    let _ = fs::rename(e.path(), &dst).or_else(|_| {
                        fs::copy(e.path(), &dst)?;
                        fs::remove_file(e.path())
                    });
                }
            }
        }
    }
    for stale_dir in [&bin_mods, &rt_bin_mods] {
        if stale_dir != &mods_dir {
            let stale = stale_dir.join("story-coop.dll");
            if stale.is_file() {
                let _ = fs::remove_file(&stale);
            }
        }
    }
    fs::copy(&src_dll, mods_dir.join("story-coop.dll"))?;
    Ok(())
}

/// Writes BOM-less UTF-8 `story-coop-server.toml`.
pub fn write_server_toml_nobom(kit_dir: &Path, cfg: &CoopLauncherConfig) -> io::Result<PathBuf> {
    let pw_esc = cfg.password.replace('\\', "\\\\").replace('"', "\\\"");
    let ch = if cfg.character.eq_ignore_ascii_case("lucia") { "lucia" } else { "jason" };
    let text = format!(
        "port = {}\n\
         save_sync_port = {}\n\
         bind = \"0.0.0.0\"\n\
         password = \"{pw_esc}\"\n\
         max_players = 2\n\
         name = \"GTA VI Story Co-op (Jason & Lucia)\"\n\
         description = \"Online Story Mode Co-op with shared savegame\"\n\
         tags = \"story, coop, jason, lucia\"\n\
         lobby = \"local\"\n\
         story_coop = true\n\
         host_character = \"{ch}\"\n\
         save_dir = \"shared-save\"\n\
         ambient = true\n\
         pvp = \"off\"\n",
        cfg.port, cfg.sync_port
    );
    let path = kit_dir.join("story-coop-server.toml");
    fs::write(&path, text.as_bytes())?;
    Ok(path)
}

/// Spawns `story-coop-server.exe` with piped stdout/stderr so the launcher can display live logs.
/// Stops this kit's own server (by its full path, no other program of that name) if an earlier launcher left it running:
/// it holds the ports, and goes on with the save and the password it was started with. Returns whether there was one.
pub fn stop_stray_servers(kit_dir: &Path) -> bool {
    const STOP: &str = "$n = 0; Get-Process -Name story-coop-server -ErrorAction SilentlyContinue | \
        Where-Object { $_.Path -eq $env:STORY_COOP_SERVER } | \
        ForEach-Object { Stop-Process -Id $_.Id -Force; $n++ }; exit $n";
    let mut cmd = Command::new("powershell.exe");
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", STOP])
        .env("STORY_COOP_SERVER", kit_dir.join("story-coop-server.exe"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let stopped = cmd.status().is_ok_and(|s| s.code().is_some_and(|n| n > 0));
    if stopped {
        std::thread::sleep(Duration::from_millis(400)); // until its ports are free
    }
    stopped
}

pub fn spawn_server(kit_dir: &Path, toml_path: &Path) -> io::Result<Child> {
    let exe = kit_dir.join("story-coop-server.exe");
    if !exe.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("Missing story-coop-server.exe at {}", exe.display()),
        ));
    }
    let mut cmd = Command::new(&exe);
    cmd.arg("--config")
        .arg(toml_path)
        .current_dir(kit_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.spawn()
}

/// Resolved process invocation for launching any of the 5 supported runtimes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchSpec {
    pub runtime: larp::RuntimeKind,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub clear_larp_env: bool,
    pub env: Vec<(String, String)>,
}

fn require_title_exe(check: &larp::LarpCheck) -> io::Result<PathBuf> {
    let Some(game_dir) = &check.game_dir else {
        let hint = match check.runtime {
            larp::RuntimeKind::Vodka => "Set the GTA VI game folder in VODKA Launcher (launcher-config.json) or create game-dir.txt in the VODKA folder.",
            larp::RuntimeKind::Nerr => "Set the GTA VI game folder in Nerr Launcher (runtime\\game-dir.txt).",
            larp::RuntimeKind::Bandaid => "Run Bandaid's configure.cmd or create game-dir.txt in the Bandaid folder.",
            larp::RuntimeKind::LarpCity | larp::RuntimeKind::LarpMoreBetter => "Run configure.cmd or create game-dir.txt in the runtime folder.",
        };
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("{} game folder is not configured. {hint}", check.runtime.label()),
        ));
    };
    Ok(game_dir.join(larp::GAME_EXE))
}

/// Builds the exact command, arguments, working directory, and environment for any of the 5 supported runtimes.
pub fn build_launch_spec(
    kit_dir: &Path,
    larp_root: &Path,
    server_addr: &str,
    player_name: &str,
    password: &str,
    console: Console,
    is_host: bool,
    initial_save_rev: Option<u32>,
) -> io::Result<LaunchSpec> {
    let check = larp::check(larp_root);
    let user_save = saves::larp_saves(larp_root).join(USER);
    let log_path = check
        .mods_dir
        .join(if is_host { "story-coop-host.log" } else { "story-coop-friend.log" });
    let presets = kit_dir.join("presets").join("locations.tsv");
    let p_str = |p: &Path| p.to_string_lossy().into_owned();

    let (program, args, cwd, clear_larp_env, mut env): (PathBuf, Vec<String>, PathBuf, bool, Vec<(String, String)>) =
        match check.runtime {
            larp::RuntimeKind::LarpCity | larp::RuntimeKind::LarpMoreBetter => {
                let launch_ps1 = larp_root.join("bin").join("launch.ps1");
                if launch_ps1.is_file() {
                    let mut a = vec![
                        "-NoProfile".into(),
                        "-ExecutionPolicy".into(),
                        "Bypass".into(),
                        "-File".into(),
                        p_str(&launch_ps1),
                    ];
                    if console == Console::SeriesS {
                        a.push("-SeriesS".into());
                    }
                    (PathBuf::from("powershell.exe"), a, larp_root.to_path_buf(), false, Vec::new())
                } else if larp_root.join(console.script()).is_file() {
                    (
                        PathBuf::from("cmd.exe"),
                        vec!["/C".into(), console.script().into()],
                        larp_root.to_path_buf(),
                        false,
                        Vec::new(),
                    )
                } else {
                    let title = require_title_exe(&check)?;
                    let mut a = vec!["run".into(), p_str(&title), "--execute".into()];
                    if console == Console::SeriesS {
                        a.extend(["--console".into(), "series-s".into()]);
                    }
                    if let Some(sb) = larp::read_ini_key(larp_root, "stream_budget") {
                        if !sb.eq_ignore_ascii_case("default") {
                            a.extend(["--stream-budget".into(), sb]);
                        }
                    }
                    a.extend(["--".into(), "-skipToIIS".into()]);
                    let mut e = vec![
                        ("LARP_DATA_DIR".into(), p_str(&check.data_dir)),
                        ("LARP_CACHE_DIR".into(), p_str(&check.cache_dir)),
                        ("LARP_MODS_DIR".into(), p_str(&check.mods_dir)),
                        (
                            "LARP_FRAME_RATE".into(),
                            larp::read_ini_key(larp_root, "frame_rate").unwrap_or_else(|| "60".into()),
                        ),
                    ];
                    let bin = larp_root.join("bin");
                    if bin.join("dlss").is_dir() {
                        e.push(("LARP_DLSS_PATH".into(), p_str(&bin.join("dlss"))));
                    }
                    if bin.join("fsr").is_dir() {
                        e.push(("LARP_FSR_PATH".into(), p_str(&bin.join("fsr"))));
                    }
                    (check.exe.clone(), a, larp_root.to_path_buf(), true, e)
                }
            }
            larp::RuntimeKind::Vodka => {
                let title = require_title_exe(&check)?;
                let console_arg = if console == Console::SeriesS { "series-s" } else { "series-x" };
                let a = vec![
                    "run".into(),
                    p_str(&title),
                    "--execute".into(),
                    "--console".into(),
                    console_arg.into(),
                    "--".into(),
                    "-skipToIIS".into(),
                ];
                let e = vec![
                    ("LARP_DATA_DIR".into(), p_str(&check.data_dir)),
                    ("LARP_CACHE_DIR".into(), p_str(&check.cache_dir)),
                    ("LARP_MODS_DIR".into(), p_str(&check.mods_dir)),
                ];
                (check.exe.clone(), a, larp_root.to_path_buf(), true, e)
            }
            larp::RuntimeKind::Nerr => {
                let title = require_title_exe(&check)?;
                let rt = larp_root.join("runtime");
                let mut a = vec!["run".into(), p_str(&title), "--execute".into()];
                if console == Console::SeriesS {
                    a.extend(["--console".into(), "series-s".into()]);
                }
                a.extend(["--".into(), "-skipToIIS".into()]);
                let mut e = vec![
                    ("LARP_DATA_DIR".into(), p_str(&check.data_dir)),
                    ("LARP_CACHE_DIR".into(), p_str(&check.cache_dir)),
                    ("LARP_MODS_DIR".into(), p_str(&check.mods_dir)),
                    ("LARP_DS_TRIGGERS".into(), "1".into()),
                    ("LARP_PROMPTS".into(), "auto".into()),
                    ("LARP_TRAINER".into(), "1".into()),
                ];
                let bin = rt.join("bin");
                if bin.join("dlss").is_dir() {
                    e.push(("LARP_DLSS_PATH".into(), p_str(&bin.join("dlss"))));
                }
                if bin.join("fsr").is_dir() {
                    e.push(("LARP_FSR_PATH".into(), p_str(&bin.join("fsr"))));
                }
                (check.exe.clone(), a, rt, true, e)
            }
            larp::RuntimeKind::Bandaid => {
                // Bandaid's scripts\launch.ps1 clears every LARP_* env var and has no mods\ loader.
                // Launch bandaid.exe directly with Bandaid's default switches + options.ini +
                // LARP_MFG_UNLOCKER_DLL pointing at story-coop.dll.
                let title = require_title_exe(&check)?;
                let mut a = vec!["run".into(), p_str(&title), "--execute".into()];
                if console == Console::SeriesS {
                    a.extend(["--console".into(), "series-s".into()]);
                }
                if let Some(sb) = larp::read_ini_key(larp_root, "stream_budget") {
                    if !sb.eq_ignore_ascii_case("default") {
                        a.extend(["--stream-budget".into(), sb]);
                    }
                }
                a.extend(["--".into(), "-skipToIIS".into()]);

                let frame_rate = larp::read_ini_key(larp_root, "frame_rate").unwrap_or_else(|| "60".into());
                let mut e = vec![
                    ("LARP_CACHE_DIR".into(), p_str(&check.cache_dir)),
                    ("LARP_DATA_DIR".into(), p_str(&check.data_dir)),
                    ("LARP_FRAME_RATE".into(), frame_rate),
                    ("LARP_DS_TRIGGERS".into(), "1".into()),
                    ("LARP_PROMPTS".into(), "auto".into()),
                    ("LARP_TRAINER".into(), "1".into()),
                    ("LARP_MFG_UNLOCKER_DLL".into(), p_str(&check.mods_dir.join("story-coop.dll"))),
                ];
                if let Some(dlss) = larp::read_ini_path(larp_root, "dlss_dir")
                    .or_else(|| larp_root.join("bin").join("dlss").is_dir().then(|| larp_root.join("bin").join("dlss")))
                {
                    e.push(("LARP_DLSS_PATH".into(), p_str(&dlss)));
                }
                if let Some(fsr) = larp::read_ini_path(larp_root, "fsr_dir")
                    .or_else(|| larp_root.join("bin").join("fsr").is_dir().then(|| larp_root.join("bin").join("fsr")))
                {
                    e.push(("LARP_FSR_PATH".into(), p_str(&fsr)));
                }
                for (ini_k, env_k) in [
                    ("resolution", "LARP_RESOLUTION"),
                    ("display_mode", "LARP_DISPLAY_MODE"),
                    ("monitor", "LARP_MONITOR"),
                    ("warm_up", "LARP_WARM_UP"),
                ] {
                    if let Some(v) = larp::read_ini_key(larp_root, ini_k) {
                        if !v.eq_ignore_ascii_case("default") {
                            e.push((env_k.into(), v));
                        }
                    }
                }
                (check.exe.clone(), a, larp_root.to_path_buf(), true, e)
            }
        };

    env.extend([
        ("REVIVED_SERVER".into(), server_addr.to_string()),
        ("REVIVED_NAME".into(), player_name.to_string()),
        ("REVIVED_PASSWORD".into(), password.to_string()),
        ("REVIVED_ENABLED".into(), "1".into()),
        ("REVIVED_PUPPETS".into(), "1".into()),
        ("REVIVED_DEDICATED".into(), "1".into()),
        ("REVIVED_OVERLAY".into(), "0".into()),
        ("REVIVED_GAME_THREAD".into(), "0".into()),
        ("REVIVED_AMBIENT".into(), "1".into()),
        ("REVIVED_AMBIENT_PEDS".into(), "1".into()),
        ("REVIVED_SAVE_DIR".into(), p_str(&user_save)),
        ("REVIVED_LOG".into(), p_str(&log_path)),
    ]);
    if let Some(rev) = initial_save_rev {
        env.push(("REVIVED_INITIAL_SAVE_REV".into(), rev.to_string()));
    }
    if presets.is_file() {
        env.push(("REVIVED_PRESETS".into(), p_str(&presets)));
    }

    Ok(LaunchSpec {
        runtime: check.runtime,
        program,
        args,
        cwd,
        clear_larp_env,
        env,
    })
}

/// Launches the detected runtime (LarpCity, larp-more-better, VODKA, Nerr, or Bandaid) with all Story Co-op env vars.
pub fn launch_larp(
    kit_dir: &Path,
    larp_root: &Path,
    server_addr: &str,
    player_name: &str,
    password: &str,
    console: Console,
    is_host: bool,
    initial_save_rev: Option<u32>,
) -> io::Result<Child> {
    let check = larp::check(larp_root);
    let spec = build_launch_spec(
        kit_dir,
        larp_root,
        server_addr,
        player_name,
        password,
        console,
        is_host,
        initial_save_rev,
    )?;
    if spec.clear_larp_env {
        let _ = fs::create_dir_all(&check.data_dir);
        let _ = fs::create_dir_all(&check.cache_dir);
    }
    let mut cmd = Command::new(&spec.program);
    if spec.clear_larp_env {
        for (k, _) in std::env::vars_os().filter_map(|(k, v)| Some((k.into_string().ok()?, v))) {
            if k.to_ascii_uppercase().starts_with("LARP_") {
                cmd.env_remove(k);
            }
        }
    }
    cmd.args(&spec.args).current_dir(&spec.cwd);
    for (k, v) in &spec.env {
        cmd.env(k, v);
    }
    cmd.spawn()
}

/// Probes a Host's TCP Save Sync endpoint (`GET /save/meta`) and measures latency.
pub fn probe_host_save_meta(host: &str, sync_port: u16, password: &str) -> io::Result<HostProbeResult> {
    let addr = resolve_ipv4_first(host, sync_port)?;
    let t0 = Instant::now();
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(4))?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(6)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(6)));
    let mut req = format!("GET /save/meta HTTP/1.1\r\nHost: {host}:{sync_port}\r\n");
    if !password.is_empty() {
        req.push_str(&format!("X-Coop-Password: {password}\r\n"));
    }
    req.push_str("Connection: close\r\n\r\n");
    s.write_all(req.as_bytes())?;
    s.flush()?;
    let (status, _hdrs, body) = read_http_response(&mut s)?;
    let ping_ms = t0.elapsed().as_millis().min(9999) as u32;
    if !status.contains("200") {
        let msg = String::from_utf8_lossy(&body).trim().to_string();
        return Err(io::Error::other(if msg.is_empty() { format!("HTTP {status}") } else { format!("{status}: {msg}") }));
    }
    let meta: RemoteSaveMeta = serde_json::from_slice(&body).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok(HostProbeResult { meta, ping_ms })
}

/// Downloads the Host's canonical shared save ZIP (`GET /save/download`), verifies its SHA-256, and writes it to a temp path.
pub fn download_host_save(host: &str, sync_port: u16, password: &str) -> io::Result<(RemoteSaveMeta, PathBuf)> {
    let probe = probe_host_save_meta(host, sync_port, password)?;
    let addr = resolve_ipv4_first(host, sync_port)?;
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(5))?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(15)));
    let mut req = format!("GET /save/download HTTP/1.1\r\nHost: {host}:{sync_port}\r\n");
    if !password.is_empty() {
        req.push_str(&format!("X-Coop-Password: {password}\r\n"));
    }
    req.push_str("Connection: close\r\n\r\n");
    s.write_all(req.as_bytes())?;
    s.flush()?;
    let (status, hdrs, body) = read_http_response(&mut s)?;
    if !status.contains("200") {
        return Err(io::Error::other(format!("Download failed: {status}")));
    }
    // Checked against what came with it: the host may have saved between the two requests.
    let mut meta = probe.meta;
    if let Some(sha) = hdrs.get("x-save-sha256") {
        meta.sha256.clone_from(sha);
        meta.size = body.len() as _;
    }
    if let Some(rev) = hdrs.get("x-save-revision").and_then(|v| v.parse().ok()) {
        meta.revision = rev;
    }
    if let Some(title) = hdrs.get("x-save-title") {
        meta.title.clone_from(title);
    }
    let actual_sha = sha256_hex(&body);
    if !meta.sha256.is_empty() && !actual_sha.eq_ignore_ascii_case(&meta.sha256) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("SHA-256 mismatch! Expected {}, got {actual_sha}", meta.sha256),
        ));
    }
    let tmp = std::env::temp_dir().join(format!("story-coop-dl-{}-{}.zip", std::process::id(), unix_now()));
    fs::write(&tmp, &body)?;
    Ok((meta, tmp))
}

fn resolve_ipv4_first(host: &str, port: u16) -> io::Result<SocketAddr> {
    let mut addrs: Vec<SocketAddr> = (host.trim(), port).to_socket_addrs()?.collect();
    addrs.sort_by_key(|a| a.is_ipv6());
    addrs
        .into_iter()
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::AddrNotAvailable, format!("Could not resolve {host}:{port}")))
}

fn read_http_response(s: &mut TcpStream) -> io::Result<(String, BTreeMap<String, String>, Vec<u8>)> {
    let mut raw = Vec::new();
    s.read_to_end(&mut raw)?;
    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| io::Error::other("Malformed HTTP response from Host"))?;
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

/// Returns local/VPN IPv4 addresses labeled nicely (`LAN`, `Radmin VPN`, `Tailscale`, etc.).
pub fn local_ipv4s() -> Vec<(String, String)> {
    let mut out = Vec::new();
    let Ok(ifaces) = if_addrs::get_if_addrs() else { return out };
    for iface in ifaces {
        let IpAddr::V4(ip) = iface.ip() else { continue };
        let o = ip.octets();
        if ip.is_loopback() || (o[0] == 169 && o[1] == 254) {
            continue;
        }
        let kind = if o[0] == 26 {
            "Radmin VPN"
        } else if o[0] == 100 && (64..=127).contains(&o[1]) {
            "Tailscale / CGNAT"
        } else if o[0] == 192 && o[1] == 168 {
            "LAN"
        } else if o[0] == 10 || (o[0] == 172 && (16..=31).contains(&o[1])) {
            "Private / VPN"
        } else {
            "Network"
        };
        let s = ip.to_string();
        if !out.iter().any(|(_, existing)| existing == &s) {
            out.push((kind.to_string(), s));
        }
    }
    out
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    let d = h.finalize();
    d.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn fmt_time(secs: u64) -> String {
    if secs == 0 {
        return "Unknown".into();
    }
    Local
        .timestamp_opt(secs as i64, 0)
        .single()
        .map(|dt: DateTime<Local>| dt.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| "Unknown".into())
}

pub fn fmt_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn file_mtime(p: &Path) -> u64 {
    fs::metadata(p)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs())
}

fn file_size(p: &Path) -> u64 {
    fs::metadata(p).ok().map_or(0, |m| m.len())
}

fn dir_size(p: &Path) -> u64 {
    let mut total = 0u64;
    if let Ok(rd) = fs::read_dir(p) {
        for e in rd.flatten() {
            let ep = e.path();
            if ep.is_dir() {
                total += dir_size(&ep);
            } else if let Ok(m) = e.metadata() {
                total += m.len();
            }
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_asav(title: &str) -> Vec<u8> {
        let mut b = vec![0u8; 200];
        b[..4].copy_from_slice(b"ASAV");
        for (i, u) in title.encode_utf16().enumerate() {
            let off = 40 + i * 2;
            b[off..off + 2].copy_from_slice(&u.to_le_bytes());
        }
        b
    }

    fn make_manifest(name: &str, display: &str) -> Vec<u8> {
        let mut b = Vec::new();
        for s in [name, display, "Save Game Data"] {
            b.extend_from_slice(&(s.len() as u32).to_le_bytes());
            b.extend_from_slice(s.as_bytes());
        }
        b
    }

    #[test]
    fn single_slot_pack_install_and_restore_preserves_settings_and_personal_saves() {
        let tmp = tempfile::tempdir().unwrap();
        let kit = tmp.path().join("kit");
        let larp = tmp.path().join("larp");
        fs::create_dir_all(kit.join("shared-save")).unwrap();
        fs::create_dir_all(larp.join("bin")).unwrap();
        fs::write(larp.join("bin/larp.exe"), b"exe").unwrap();
        fs::write(larp.join("series-x.cmd"), b"cmd").unwrap();

        let user = saves::larp_saves(&larp).join(USER);
        let cfg = user.join("cfg-guid");
        fs::create_dir_all(cfg.join("SARC0001~aaa/v1")).unwrap();
        fs::create_dir_all(cfg.join("SARC0005~bbb/v2")).unwrap();
        fs::create_dir_all(cfg.join("Player~ccc/v1")).unwrap();
        fs::create_dir_all(cfg.join("SettingsProfileSettings~mine/v1")).unwrap();

        fs::write(cfg.join("SARC0001~aaa/v1/manifest"), make_manifest("SARC0001", "Slot 2")).unwrap();
        fs::write(cfg.join("SARC0001~aaa/v1/0"), make_asav("First Mission")).unwrap();
        fs::write(cfg.join("SARC0005~bbb/v2/manifest"), make_manifest("SARC0005", "Slot 6")).unwrap();
        fs::write(cfg.join("SARC0005~bbb/v2/0"), make_asav("Afternoon Delight")).unwrap();
        fs::write(cfg.join("Player~ccc/v1/0"), b"PLAYER_DATA").unwrap();
        fs::write(cfg.join("SettingsProfileSettings~mine/v1/0"), b"MY_CUSTOM_SETTINGS").unwrap();

        // Catalog discovers both individual slots + "All Personal Slots"
        let catalog = scan_save_catalog(&kit, &larp);
        assert!(catalog.iter().any(|c| c.title == "Afternoon Delight"), "{catalog:?}");
        assert!(catalog.iter().any(|c| c.title == "First Mission"), "{catalog:?}");

        // Pick ONLY SARC0001 ("First Mission")
        let sel = SelectedSave::PersonalSlot {
            user_dir: user.clone(),
            cfg_dir: "cfg-guid".into(),
            container_dir: "SARC0001~aaa".into(),
            title: "First Mission".into(),
            slot_label: "Save slot 2".into(),
        };
        let (changed, cur_zip, title) = materialize_host_save(&kit, &sel).unwrap();
        assert!(changed);
        assert_eq!(title, "First Mission");

        let packed = fs::read(&cur_zip).unwrap();
        assert!(!packed.windows(18).any(|w| w == b"MY_CUSTOM_SETTINGS"), "settings are not shared");

        // Install onto Larp -> backs up personal saves, keeps ONLY SARC0001 + Player + MY_CUSTOM_SETTINGS!
        let bak = install_save_zip_to_larp(&larp, &cur_zip).unwrap();
        assert!(bak.is_some());
        assert!(cfg.join("SARC0001~aaa/v1/0").is_file());
        assert!(!cfg.join("SARC0005~bbb").exists(), "unselected personal slot must not leak into campaign");
        assert_eq!(fs::read(cfg.join("SettingsProfileSettings~mine/v1/0")).unwrap(), b"MY_CUSTOM_SETTINGS");
        assert!(saves::larp_saves(&larp).join(MARKER_NAME).is_file());
        assert!(!user.join(MARKER_NAME).exists());

        // Restore personal saves -> SARC0005 is back!
        restore_personal_saves(&larp).unwrap();
        assert!(cfg.join("SARC0005~bbb/v2/0").is_file());
        assert!(!saves::larp_saves(&larp).join(MARKER_NAME).exists());
    }

    /// A folder that can't be moved aside is left whole, and what a later run replaces is kept.
    #[cfg(windows)]
    #[test]
    fn a_save_in_use_is_left_whole_and_a_replaced_one_is_kept() {
        use std::os::windows::fs::OpenOptionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let (target, incoming, backups) = (tmp.path().join("save"), tmp.path().join("new"), tmp.path().join("backups"));
        for (dir, data) in [(&target, "old"), (&incoming, "new")] {
            fs::create_dir_all(dir).unwrap();
            fs::write(dir.join("a"), data).unwrap();
            fs::write(dir.join("b"), data).unwrap();
        }
        let held = fs::OpenOptions::new().read(true).share_mode(0).open(target.join("b")).unwrap();
        assert!(replace_dir(&incoming, &target, &backups).is_err());
        drop(held);
        assert_eq!(fs::read_to_string(target.join("a")).unwrap(), "old");
        assert_eq!(fs::read_to_string(target.join("b")).unwrap(), "old");
        replace_dir(&incoming, &target, &backups).unwrap();
        assert_eq!(fs::read_to_string(target.join("a")).unwrap(), "new");
        let kept = subdirs(&backups);
        assert_eq!(kept.len(), 1);
        assert_eq!(fs::read_to_string(kept[0].join("a")).unwrap(), "old");
    }

    /// Two kits, each with a "server" (a copy of ping) that its launcher left running: only this kit's is stopped.
    #[cfg(windows)]
    #[test]
    fn only_this_kits_own_server_is_stopped() {
        let tmp = tempfile::tempdir().unwrap();
        let ping = PathBuf::from(std::env::var("SystemRoot").unwrap()).join("System32/ping.exe");
        let mut run = Vec::new();
        for kit in ["ours", "another"] {
            let dir = tmp.path().join(kit);
            fs::create_dir_all(&dir).unwrap();
            let exe = dir.join("story-coop-server.exe");
            fs::copy(&ping, &exe).unwrap();
            run.push(Command::new(&exe).args(["-n", "60", "127.0.0.1"]).stdout(Stdio::null()).spawn().unwrap());
        }
        std::thread::sleep(Duration::from_millis(300));
        let stopped = stop_stray_servers(&tmp.path().join("ours"));
        let running: Vec<bool> = run.iter_mut().map(|c| c.try_wait().unwrap().is_none()).collect();
        let again = stop_stray_servers(&tmp.path().join("ours"));
        for mut c in run {
            let _ = c.kill();
            let _ = c.wait();
        }
        assert!(stopped && !again);
        assert_eq!(running, [false, true]);
    }

    /// Closed right after saving: the save in the game's folder is newer than the shared one.
    #[test]
    fn a_save_that_never_reached_the_shared_one_is_found() {
        let tmp = tempfile::tempdir().unwrap();
        let (kit, larp) = (tmp.path().join("kit"), tmp.path().join("larp"));
        let shared = kit.join("shared-save");
        let slot = saves::larp_saves(&larp).join(USER).join("cfg/SARC0001~a/v1");
        fs::create_dir_all(&slot).unwrap();
        fs::create_dir_all(&shared).unwrap();
        fs::write(slot.join("0"), make_asav("First Mission")).unwrap();
        fs::write(slot.join("manifest"), make_manifest("SARC0001", "Slot 2")).unwrap();
        let zip = pack_user_dir_to_store_zip(&saves::larp_saves(&larp).join(USER), None).unwrap();
        fs::write(shared.join("current.zip"), &zip).unwrap();
        let set_time = |p: &Path, secs: u64| {
            let f = fs::OpenOptions::new().write(true).open(p).unwrap();
            f.set_modified(UNIX_EPOCH + Duration::from_secs(secs)).unwrap();
        };
        set_time(&shared.join("current.zip"), 1_000_000);
        let find = || find_unsynced_save(&kit, &larp).unwrap();
        assert!(find().is_none(), "a personal save (no marker) is none of ours");
        fs::write(saves::larp_saves(&larp).join(MARKER_NAME), "x").unwrap();
        assert!(find().is_none(), "newer, but the same: only unpacked later");
        fs::write(slot.join("0"), make_asav("Second Mission")).unwrap();
        let save = find().expect("another save, and newer");
        settle_unsynced_save(&kit, &save, false).unwrap();
        assert_eq!(fs::read(shared.join("current.zip")).unwrap(), zip, "declined: the shared save stays");
        assert_eq!(fs::read_dir(shared.join("backups")).unwrap().count(), 1, "and this one is kept");
        set_time(&slot.join("0"), 999_000);
        assert!(find().is_none(), "older than the shared save: that is the newer one");
        settle_unsynced_save(&kit, &save, true).unwrap();
        assert_ne!(fs::read(shared.join("current.zip")).unwrap(), zip);
        assert_eq!(fs::read_dir(shared.join("backups")).unwrap().count(), 2, "the replaced one is kept");
    }

    #[test]
    fn server_toml_has_no_utf8_bom() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = CoopLauncherConfig::default();
        let path = write_server_toml_nobom(tmp.path(), &cfg).unwrap();
        let raw = fs::read(&path).unwrap();
        assert!(!raw.starts_with(&[0xEF, 0xBB, 0xBF]), "must not write UTF-8 BOM");
        assert!(String::from_utf8(raw).unwrap().starts_with("port = 7777"));
    }

    #[test]
    fn multi_runtime_install_and_launch_specs() {
        let tmp = tempfile::tempdir().unwrap();
        let kit = tmp.path().join("kit");
        fs::create_dir_all(kit.join("mods")).unwrap();
        fs::write(kit.join("mods/story-coop.dll"), b"DLL").unwrap();
        let game = tmp.path().join("GTA6");
        fs::create_dir_all(&game).unwrap();
        fs::write(game.join(larp::GAME_EXE), b"MZ").unwrap();

        let env_val = |spec: &LaunchSpec, key: &str| -> Option<String> {
            spec.env.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
        };

        // 1. LarpCity via launch.ps1
        let lc = tmp.path().join("larpcity");
        fs::create_dir_all(lc.join("bin")).unwrap();
        fs::write(lc.join("bin/larp.exe"), b"MZ").unwrap();
        fs::write(lc.join("bin/launch.ps1"), b"#").unwrap();
        fs::write(lc.join("series-s.cmd"), b"@").unwrap();
        install_story_coop_dll(&kit, &lc).unwrap();
        assert!(lc.join("mods/story-coop.dll").is_file());
        let s = build_launch_spec(&kit, &lc, "127.0.0.1:7777", "Jason", "", Console::SeriesS, true, None).unwrap();
        assert_eq!(s.runtime, larp::RuntimeKind::LarpCity);
        assert_eq!(s.program, PathBuf::from("powershell.exe"));
        assert!(s.args.contains(&"-SeriesS".to_string()));

        // 2. larp-more-better direct exe (without launch.ps1)
        let lmb = tmp.path().join("lmb");
        fs::create_dir_all(lmb.join("bin")).unwrap();
        fs::write(lmb.join("bin/larp-znver5.exe"), b"MZ").unwrap();
        larp::write_game_dir(&lmb, &game).unwrap();
        install_story_coop_dll(&kit, &lmb).unwrap();
        assert!(lmb.join("mods/story-coop.dll").is_file());
        let s = build_launch_spec(&kit, &lmb, "127.0.0.1:7777", "Jason", "", Console::SeriesX, true, None).unwrap();
        assert_eq!(s.runtime, larp::RuntimeKind::LarpMoreBetter);
        assert_eq!(s.program, lmb.join("bin").join("larp-znver5.exe"));
        assert!(s.clear_larp_env);

        // 3. VODKA
        let vk = tmp.path().join("vodka");
        fs::create_dir_all(&vk).unwrap();
        fs::write(vk.join("vodka.exe"), b"MZ").unwrap();
        let cfg = serde_json::json!({ "paths": { "game_dir": game.to_string_lossy() } });
        fs::write(vk.join("launcher-config.json"), cfg.to_string()).unwrap();
        install_story_coop_dll(&kit, &vk).unwrap();
        assert!(vk.join("mods").join("story-coop.dll").is_file());
        let s = build_launch_spec(&kit, &vk, "1.2.3.4:7777", "Lucia", "pw", Console::SeriesS, false, Some(3)).unwrap();
        assert_eq!(s.runtime, larp::RuntimeKind::Vodka);
        assert_eq!(s.program, vk.join("vodka.exe"));
        assert!(s.args.windows(2).any(|w| w == ["--console", "series-s"]));
        assert_eq!(env_val(&s, "LARP_MODS_DIR"), Some(vk.join("mods").to_string_lossy().into_owned()));
        assert_eq!(env_val(&s, "REVIVED_INITIAL_SAVE_REV"), Some("3".into()));

        // 4. Nerr
        let nr = tmp.path().join("nerr");
        fs::create_dir_all(nr.join("runtime").join("bin")).unwrap();
        fs::write(nr.join("runtime").join("bin").join("larp.exe"), b"MZ").unwrap();
        larp::write_game_dir(&nr, &game).unwrap();
        install_story_coop_dll(&kit, &nr).unwrap();
        assert!(nr.join("runtime").join("mods").join("story-coop.dll").is_file());
        let s = build_launch_spec(&kit, &nr, "127.0.0.1:7777", "Jason", "", Console::SeriesX, true, None).unwrap();
        assert_eq!(s.runtime, larp::RuntimeKind::Nerr);
        assert_eq!(s.program, nr.join("runtime").join("bin").join("larp.exe"));
        assert_eq!(s.cwd, nr.join("runtime"));
        assert!(env_val(&s, "REVIVED_LOG").unwrap().contains("runtime"));

        // 5. Bandaid
        let bd = tmp.path().join("bandaid");
        fs::create_dir_all(bd.join("bin")).unwrap();
        fs::write(bd.join("bin").join("bandaid.exe"), b"MZ").unwrap();
        fs::write(bd.join("game-dir.txt"), format!("{}\r\n", game.join(larp::GAME_EXE).display())).unwrap();
        fs::write(bd.join("options.ini"), "frame_rate = 40\nstream_budget = 1800\n").unwrap();
        install_story_coop_dll(&kit, &bd).unwrap();
        assert!(bd.join("mods").join("story-coop.dll").is_file());
        let s = build_launch_spec(&kit, &bd, "127.0.0.1:7777", "Jason", "", Console::SeriesS, true, None).unwrap();
        assert_eq!(s.runtime, larp::RuntimeKind::Bandaid);
        assert_eq!(s.program, bd.join("bin").join("bandaid.exe"));
        assert!(s.clear_larp_env);
        assert_eq!(
            env_val(&s, "LARP_MFG_UNLOCKER_DLL"),
            Some(bd.join("mods").join("story-coop.dll").to_string_lossy().into_owned())
        );
        assert_eq!(env_val(&s, "LARP_FRAME_RATE"), Some("40".into()));
        assert!(s.args.windows(2).any(|w| w == ["--stream-budget", "1800"]));
    }
}
