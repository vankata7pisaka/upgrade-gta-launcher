//! Upgrade GT(a): where the caches live and how big they get.
//!
//! The layer's own cache (`LARP_CACHE_DIR`: compiled shaders, pipelines, the decoded
//! DirectStorage store, converted images) can be put on any drive, and what is already
//! there is moved along. The graphics driver keeps a second, large cache of its own in
//! `%LOCALAPPDATA%` (AMD `DxcCache`/`DxCache`, NVIDIA `DXCache`, the D3D12 `D3DSCache`):
//! those can be moved to another drive too, with a directory junction left in their place
//! so the driver keeps finding them.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;

#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Part {
    pub id: String,
    pub label: String,
    pub path: PathBuf,
    pub bytes: u64,
    /// The folder is a junction (moved elsewhere by us or by hand).
    pub moved_to: Option<PathBuf>,
    pub exists: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub cache_dir: PathBuf,
    pub cache_drive_free_gb: f64,
    pub system_drive_free_gb: f64,
    pub layer: Vec<Part>,
    pub driver: Vec<Part>,
}

/// Bytes under `dir`, following no links.
pub fn dir_size(dir: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                if !is_link(&entry.path()) {
                    stack.push(entry.path());
                }
            } else {
                total += meta.len();
            }
        }
    }
    total
}

fn is_link(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink() || is_reparse(&m))
}

#[cfg(windows)]
fn is_reparse(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & 0x400 != 0
}
#[cfg(not(windows))]
fn is_reparse(_: &fs::Metadata) -> bool {
    false
}

#[cfg(windows)]
pub fn free_gb(path: &Path) -> f64 {
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows::core::HSTRING;
    let mut probe = path.to_path_buf();
    while !probe.exists() {
        match probe.parent() {
            Some(parent) => probe = parent.to_path_buf(),
            None => return 0.0,
        }
    }
    let mut free = 0u64;
    let wide = HSTRING::from(probe.as_os_str());
    // SAFETY: a valid path and an out pointer to a local.
    let ok = unsafe { GetDiskFreeSpaceExW(&wide, Some(&mut free as *mut u64), None, None) };
    if ok.is_ok() { free as f64 / (1u64 << 30) as f64 } else { 0.0 }
}
#[cfg(not(windows))]
pub fn free_gb(_: &Path) -> f64 {
    0.0
}

const LAYER_PARTS: &[(&str, &str)] = &[
    ("shaders", "Translated shaders"),
    ("pipelines", "Compiled pipelines"),
    ("dstorage", "DirectStorage decoded store"),
    ("images", "Converted images"),
];

/// The driver caches that can be moved: id, label, folder under `%LOCALAPPDATA%`.
const DRIVER_PARTS: &[(&str, &str, &str)] = &[
    ("amd-dxc", "AMD shader cache (DxcCache)", "AMD\\DxcCache"),
    ("amd-dx", "AMD shader cache (DxCache)", "AMD\\DxCache"),
    ("nvidia-dx", "NVIDIA shader cache (DXCache)", "NVIDIA\\DXCache"),
    ("d3d", "Direct3D shader cache (D3DSCache)", "D3DSCache"),
];

fn local_appdata() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
}

fn link_target(path: &Path) -> Option<PathBuf> {
    if !is_link(path) {
        return None;
    }
    fs::read_link(path).ok().or_else(|| fs::canonicalize(path).ok())
}

pub fn report(cache_dir: &Path) -> Report {
    let layer = LAYER_PARTS
        .iter()
        .map(|(id, label)| {
            let path = cache_dir.join(id);
            Part {
                id: (*id).into(),
                label: (*label).into(),
                bytes: dir_size(&path),
                exists: path.exists(),
                moved_to: None,
                path,
            }
        })
        .collect();
    let driver = local_appdata()
        .map(|local| {
            DRIVER_PARTS
                .iter()
                .map(|(id, label, rel)| {
                    let path = local.join(rel);
                    let moved_to = link_target(&path);
                    Part {
                        id: (*id).into(),
                        label: (*label).into(),
                        bytes: dir_size(&path),
                        exists: path.exists(),
                        moved_to,
                        path,
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    let system = std::env::var_os("SystemDrive").map(|d| PathBuf::from(format!("{}\\", d.to_string_lossy())));
    Report {
        cache_drive_free_gb: free_gb(cache_dir),
        system_drive_free_gb: system.as_deref().map(free_gb).unwrap_or(0.0),
        cache_dir: cache_dir.to_path_buf(),
        layer,
        driver,
    }
}

/// Moves every entry of `from` into `to` (made if missing): a rename on the same volume,
/// else a copy and a delete, file by file, so a half-done move can be run again.
pub fn move_tree(from: &Path, to: &Path) -> Result<u64> {
    fs::create_dir_all(to).with_context(|| format!("Creating {}", to.display()))?;
    let mut moved = 0u64;
    let Ok(entries) = fs::read_dir(from) else { return Ok(0) };
    for entry in entries.flatten() {
        let src = entry.path();
        let dst = to.join(entry.file_name());
        let meta = fs::symlink_metadata(&src)?;
        if meta.is_dir() && !is_link(&src) {
            if fs::rename(&src, &dst).is_ok() {
                moved += dir_size(&dst);
                continue;
            }
            moved += move_tree(&src, &dst)?;
            let _ = fs::remove_dir(&src);
        } else if meta.is_file() {
            if dst.exists() {
                fs::remove_file(&dst).with_context(|| format!("Replacing {}", dst.display()))?;
            }
            if fs::rename(&src, &dst).is_err() {
                fs::copy(&src, &dst).with_context(|| format!("Copying {}", src.display()))?;
                fs::remove_file(&src).with_context(|| format!("Removing {}", src.display()))?;
            }
            moved += meta.len();
        }
    }
    Ok(moved)
}

fn same_dir(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| p.to_string_lossy().trim_end_matches(['\\', '/']).to_ascii_lowercase();
    norm(a) == norm(b)
}

/// A folder that holds nothing but the layer's cache parts (or nothing at all).
fn holds_only_cache(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else { return true };
    entries.flatten().all(|entry| {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        LAYER_PARTS.iter().any(|(id, _)| *id == name) || name == "driver"
    })
}

/// Moves the layer's cache from `from` to `to` and returns the folder it is in now: `to`
/// itself, or `to\Upgrade GTa cache` when `to` already holds other files (a drive's root,
/// a games folder), so nothing of the cache is mixed with them. Refuses a target inside
/// the source.
pub fn move_layer_cache(from: &Path, to: &Path) -> Result<(PathBuf, String)> {
    ensure!(to.is_absolute(), "Choose a full folder path for the cache.");
    let to = if holds_only_cache(to) { to.to_path_buf() } else { to.join("Upgrade GTa cache") };
    if same_dir(from, &to) {
        return Ok((to, "The cache is already there.".into()));
    }
    let to_text = to.to_string_lossy().to_ascii_lowercase();
    let from_text = from.to_string_lossy().to_ascii_lowercase();
    ensure!(
        !to_text.starts_with(&format!("{}\\", from_text.trim_end_matches('\\'))),
        "The new cache folder cannot be inside the old one."
    );
    let moved = if from.is_dir() {
        // Only the cache's own parts are moved: anything else in the old folder stays.
        fs::create_dir_all(&to).with_context(|| format!("Creating {}", to.display()))?;
        let mut moved = 0;
        for (id, _) in LAYER_PARTS {
            let part = from.join(id);
            if part.is_dir() {
                moved += move_tree(&part, &to.join(id))?;
                let _ = fs::remove_dir(&part);
            }
        }
        moved
    } else {
        fs::create_dir_all(&to).map(|_| 0)?
    };
    let _ = fs::remove_dir(from);
    let message = format!("Moved {:.2} GB of cache to {}.", moved as f64 / (1u64 << 30) as f64, to.display());
    Ok((to, message))
}

/// Deletes one part of the layer's cache (it is rebuilt when needed).
pub fn clean_layer_part(cache_dir: &Path, id: &str) -> Result<String> {
    ensure!(LAYER_PARTS.iter().any(|(p, _)| *p == id), "Unknown cache part {id}");
    let path = cache_dir.join(id);
    let bytes = dir_size(&path);
    if path.exists() {
        fs::remove_dir_all(&path).with_context(|| format!("Removing {}", path.display()))?;
    }
    Ok(format!("Freed {:.2} GB ({}).", bytes as f64 / (1u64 << 30) as f64, path.display()))
}

fn make_junction(link: &Path, target: &Path) -> Result<()> {
    let mut cmd = Command::new("cmd");
    cmd.arg("/C").arg("mklink").arg("/J").arg(link).arg(target);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let out = cmd.output().context("Running mklink")?;
    ensure!(
        out.status.success(),
        "mklink /J failed: {}",
        String::from_utf8_lossy(&out.stdout).trim().to_owned() + String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(())
}

/// Moves a driver cache folder to `<target_root>\<name>` and leaves a junction in its place.
/// The game and the launcher's tools must not be running (the driver holds files open).
pub fn move_driver_cache(id: &str, target_root: &Path) -> Result<String> {
    let (_, label, rel) = DRIVER_PARTS
        .iter()
        .find(|(p, _, _)| *p == id)
        .with_context(|| format!("Unknown driver cache {id}"))?;
    let local = local_appdata().context("LOCALAPPDATA is not set")?;
    let link = local.join(rel);
    ensure!(target_root.is_absolute(), "Choose a full folder path.");
    let target = target_root.join(rel.replace('\\', "-"));
    if let Some(current) = link_target(&link) {
        if same_dir(&current, &target) {
            return Ok(format!("{label} is already on {}.", target.display()));
        }
        // Moved before: move the contents again and point the junction at the new place.
        let moved = move_tree(&current, &target)?;
        fs::remove_dir(&link).with_context(|| format!("Removing the old junction {}", link.display()))?;
        make_junction(&link, &target)?;
        let _ = fs::remove_dir(&current);
        return Ok(format!("Moved {label} ({:.2} GB) to {}.", moved as f64 / (1u64 << 30) as f64, target.display()));
    }
    let moved = if link.is_dir() { move_tree(&link, &target)? } else { 0 };
    fs::create_dir_all(&target)?;
    if link.exists() {
        // Files the driver still held stay behind: refuse rather than lose them.
        let left = fs::read_dir(&link).map(|mut d| d.next().is_some()).unwrap_or(false);
        if left {
            bail!("Some files of {label} are in use. Close the game (and other games) and try again; nothing was lost.");
        }
        fs::remove_dir(&link).with_context(|| format!("Removing {}", link.display()))?;
    } else if let Some(parent) = link.parent() {
        fs::create_dir_all(parent)?;
    }
    make_junction(&link, &target)?;
    Ok(format!("Moved {label} ({:.2} GB) to {}; a junction stays in its old place.", moved as f64 / (1u64 << 30) as f64, target.display()))
}

/// Puts a moved driver cache back in `%LOCALAPPDATA%`.
pub fn restore_driver_cache(id: &str) -> Result<String> {
    let (_, label, rel) = DRIVER_PARTS
        .iter()
        .find(|(p, _, _)| *p == id)
        .with_context(|| format!("Unknown driver cache {id}"))?;
    let local = local_appdata().context("LOCALAPPDATA is not set")?;
    let link = local.join(rel);
    let Some(current) = link_target(&link) else {
        return Ok(format!("{label} is already in its own place."));
    };
    fs::remove_dir(&link).with_context(|| format!("Removing the junction {}", link.display()))?;
    let moved = move_tree(&current, &link)?;
    let _ = fs::remove_dir(&current);
    Ok(format!("Put {label} ({:.2} GB) back in {}.", moved as f64 / (1u64 << 30) as f64, link.display()))
}

/// Empties a driver cache (it is rebuilt as games run).
pub fn clean_driver_cache(id: &str) -> Result<String> {
    let (_, label, rel) = DRIVER_PARTS
        .iter()
        .find(|(p, _, _)| *p == id)
        .with_context(|| format!("Unknown driver cache {id}"))?;
    let local = local_appdata().context("LOCALAPPDATA is not set")?;
    let dir = link_target(&local.join(rel)).unwrap_or_else(|| local.join(rel));
    let bytes = dir_size(&dir);
    let mut kept = 0u64;
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            let r = if p.is_dir() { fs::remove_dir_all(&p) } else { fs::remove_file(&p) };
            if r.is_err() {
                kept += if p.is_dir() { dir_size(&p) } else { entry.metadata().map(|m| m.len()).unwrap_or(0) };
            }
        }
    }
    let freed = bytes.saturating_sub(kept);
    Ok(format!(
        "Freed {:.2} GB of {label}{}.",
        freed as f64 / (1u64 << 30) as f64,
        if kept > 0 { " (files in use were left)" } else { "" }
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moves_a_tree_and_refuses_a_target_inside_the_source() {
        let temp = tempfile::tempdir().unwrap();
        let from = temp.path().join("a");
        fs::create_dir_all(from.join("shaders").join("x")).unwrap();
        fs::write(from.join("shaders").join("x").join("f.bin"), b"12345").unwrap();
        fs::write(from.join("top.bin"), b"123").unwrap();
        let to = temp.path().join("b");
        let (at, msg) = move_layer_cache(&from, &to).unwrap();
        assert_eq!(at, to);
        assert!(msg.starts_with("Moved"));
        assert_eq!(fs::read(to.join("shaders").join("x").join("f.bin")).unwrap(), b"12345");
        // Only the cache's parts move: the stray file stays where it was.
        assert_eq!(fs::read(from.join("top.bin")).unwrap(), b"123");
        assert!(move_layer_cache(&to, &to.join("shaders").join("inner")).is_err());
        assert_eq!(dir_size(&to), 5);
        // A folder with other files gets a subfolder of its own.
        let busy = temp.path().join("games");
        fs::create_dir_all(&busy).unwrap();
        fs::write(busy.join("game.exe"), b"x").unwrap();
        let (at, _) = move_layer_cache(&to, &busy).unwrap();
        assert_eq!(at, busy.join("Upgrade GTa cache"));
        assert_eq!(fs::read(at.join("shaders").join("x").join("f.bin")).unwrap(), b"12345");
    }
}
