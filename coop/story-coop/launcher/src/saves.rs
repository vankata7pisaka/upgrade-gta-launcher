//! Saves: which save the game starts from, and what is in one.
//!
//! The game keeps its saves under `<data>\7952987A\saves\<user>\<config>\<container>\v<N>\` (larp's data folder is
//! `Larp\data`). A "save" here is the whole `<user>` folder, `0009000000000001`, as `Join-Larp.ps1` copies it.
//! Each container's newest `v<N>` has a `manifest` (u32 LE length-prefixed UTF-8 strings: name, display name, blob
//! names) and blobs `0`, `1`, ...; the "Save Game Data" blob starts `ASAV` with the slot's title as UTF-16 at byte
//! 40.

use std::io;
use std::path::{Path, PathBuf};

pub const TITLE_ID: &str = "7952987A";
pub const USER: &str = "0009000000000001";

/// Saves folder for any supported runtime (`<data_dir>\7952987A\saves`).
pub fn larp_saves(larp_root: &Path) -> PathBuf {
    crate::larp::data_dir(larp_root).join(TITLE_ID).join("saves")
}

/// One save slot in a save.
#[derive(Clone, Debug, PartialEq)]
pub struct Slot {
    /// The title the game's load menu shows, when it reads.
    pub title: Option<String>,
    pub name: String,
    pub display: String,
    pub version: u32,
    /// Newest file time, seconds since 1970.
    pub modified: u64,
}

/// What a container in a save is. The game's load menu shows the story ones: `SARC00NN` containers, the
/// autosave among them (its title starts "(Autosave)"). `Player` and `SettingsProfileSettings` ride along with
/// every save (profile data and the game's settings).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Autosave,
    /// A manual save slot, numbered from 1 (`SARC0000` is slot 1).
    Story(u32),
    Player,
    Settings,
    Other,
}

impl Slot {
    pub fn kind(&self) -> Kind {
        if self.title.as_deref().is_some_and(|t| t.trim_start().starts_with("(Autosave)")) {
            return Kind::Autosave;
        }
        if let Some(n) = self.name.strip_prefix("SARC").filter(|d| d.len() == 4).and_then(|d| d.parse::<u32>().ok()) {
            return Kind::Story(n + 1);
        }
        match self.name.as_str() {
            "Player" => Kind::Player,
            "SettingsProfileSettings" => Kind::Settings,
            _ => Kind::Other,
        }
    }

    /// A story save (one the game's load menu lists).
    pub fn is_story(&self) -> bool {
        matches!(self.kind(), Kind::Autosave | Kind::Story(_))
    }

    /// Which slot it is: "Autosave", "Save slot 2", "Player profile", "Game settings".
    pub fn slot_name(&self) -> String {
        match self.kind() {
            Kind::Autosave => "Autosave".into(),
            Kind::Story(n) => format!("Save slot {n}"),
            Kind::Player => "Player profile".into(),
            Kind::Settings => "Game settings".into(),
            Kind::Other => self.display.clone(),
        }
    }

    /// The name the game gave the save (the mission it was made in), without "(Autosave)".
    pub fn mission(&self) -> Option<String> {
        let t = self.title.as_deref()?.trim();
        let t = t.strip_prefix("(Autosave)").unwrap_or(t).trim();
        (!t.is_empty()).then(|| t.to_string())
    }

    /// One label: the mission for story saves, else what the container is.
    pub fn label(&self) -> String {
        if self.is_story() {
            if let Some(m) = self.mission() {
                return m;
            }
        }
        self.slot_name()
    }
}

/// The story saves among a save's containers, in the load menu's order (autosave, then slot 1, 2, ...).
pub fn story(slots: &[Slot]) -> Vec<&Slot> {
    let mut v: Vec<&Slot> = slots.iter().filter(|s| s.is_story()).collect();
    v.sort_by_key(|s| s.kind());
    v
}

/// The newest story save, for a one-line title.
pub fn newest_story(slots: &[Slot]) -> Option<&Slot> {
    slots.iter().filter(|s| s.is_story()).max_by_key(|s| s.modified)
}

/// The slots in a `0009000000000001` folder, newest first.
pub fn slots(user: &Path) -> Vec<Slot> {
    let mut out = Vec::new();
    let Ok(configs) = std::fs::read_dir(user) else { return out };
    for config in configs.flatten().filter(|e| e.path().is_dir()) {
        let Ok(containers) = std::fs::read_dir(config.path()) else { continue };
        for c in containers.flatten() {
            let name = c.file_name().to_string_lossy().into_owned();
            if !c.path().is_dir() || !name.contains('~') || name.ends_with(".gone") {
                continue;
            }
            if let Some(s) = read_container(&c.path()) {
                out.push(s);
            }
        }
    }
    out.sort_by(|a, b| b.modified.cmp(&a.modified));
    out
}

fn version_number(name: &str) -> Option<u32> {
    let n: u32 = name.strip_prefix('v')?.parse().ok()?;
    (n > 0 && format!("v{n}") == name).then_some(n)
}

fn read_container(folder: &Path) -> Option<Slot> {
    let mut versions: Vec<u32> = std::fs::read_dir(folder)
        .ok()?
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| version_number(&e.file_name().to_string_lossy()))
        .collect();
    versions.sort_unstable_by(|a, b| b.cmp(a));
    for n in versions {
        let dir = folder.join(format!("v{n}"));
        let Some(names) = std::fs::read(dir.join("manifest")).ok().and_then(|b| manifest(&b)) else { continue };
        let blobs = &names[2..];
        let data = blobs.iter().position(|b| b == "Save Game Data").unwrap_or(0);
        let title = std::fs::read(dir.join(data.to_string())).ok().and_then(|b| title(&b));
        let modified = std::fs::read_dir(&dir)
            .map(|rd| {
                rd.flatten()
                    .filter_map(|e| e.metadata().ok()?.modified().ok())
                    .filter_map(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .max()
                    .unwrap_or(0)
            })
            .unwrap_or(0);
        return Some(Slot { title, name: names[0].clone(), display: names[1].clone(), version: n, modified });
    }
    None
}

/// The manifest's strings (at least name and display name), or None when it doesn't read.
pub fn manifest(b: &[u8]) -> Option<Vec<String>> {
    let mut list = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let n = u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?) as usize;
        i += 4;
        list.push(String::from_utf8_lossy(b.get(i..i + n)?).into_owned());
        i += n;
    }
    (list.len() >= 2).then_some(list)
}

/// The slot title in a "Save Game Data" blob: UTF-16 LE from byte 40 of an `ASAV` header, up to a NUL.
pub fn title(head: &[u8]) -> Option<String> {
    if head.len() < 42 || &head[..4] != b"ASAV" {
        return None;
    }
    let units: Vec<u16> = head[40..head.len().min(300)]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&u| u != 0)
        .take(120)
        .collect();
    let s = String::from_utf16_lossy(&units);
    (!s.trim().is_empty()).then_some(s)
}

/// The `0009000000000001` folder in a picked folder: the folder itself, the one in it, or one up to two levels
/// further down (`Join-Larp.ps1`'s rule).
pub fn find_user(picked: &Path) -> Option<PathBuf> {
    if picked.file_name().is_some_and(|n| n == USER) && picked.is_dir() {
        return Some(picked.to_path_buf());
    }
    let direct = picked.join(USER);
    if direct.is_dir() {
        return Some(direct);
    }
    for a in std::fs::read_dir(picked).ok()?.flatten().filter(|e| e.path().is_dir()) {
        if a.path().join(USER).is_dir() {
            return Some(a.path().join(USER));
        }
        for b in std::fs::read_dir(a.path()).into_iter().flatten().flatten().filter(|e| e.path().is_dir()) {
            if b.path().join(USER).is_dir() {
                return Some(b.path().join(USER));
            }
        }
    }
    None
}

/// A save to start from: a folder, or a `.zip` with the folder in it.
#[derive(Clone, Debug, PartialEq)]
pub struct SaveSource {
    pub path: PathBuf,
    /// The `0009000000000001` folder (for a zip: unpacked into the launcher's cache).
    pub user: PathBuf,
    pub slots: Vec<Slot>,
}

impl SaveSource {
    pub fn is_zip(&self) -> bool {
        is_zip_path(&self.path)
    }
    /// One line for a list: the newest slot's title, else the file or folder name.
    pub fn label(&self) -> String {
        let name = self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        match newest_story(&self.slots) {
            Some(s) => format!("{}  ({name})", s.label()),
            None => name,
        }
    }
}

pub fn is_zip_path(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip"))
}

/// Reads a save source; zips are unpacked under `cache` (one folder per zip path, size and time, so a changed
/// zip is unpacked again).
pub fn open(path: &Path, cache: &Path) -> io::Result<SaveSource> {
    let user = if is_zip_path(path) {
        let meta = std::fs::metadata(path)?;
        let stamp = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        let key = format!("{:016x}-{}-{stamp}", fnv(path.to_string_lossy().as_bytes()), meta.len());
        let out = cache.join(key);
        if !out.is_dir() {
            let tmp = cache.join(format!("unpacking-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&tmp);
            std::fs::create_dir_all(&tmp)?;
            let mut zip = zip::ZipArchive::new(std::fs::File::open(path)?).map_err(io::Error::other)?;
            zip.extract(&tmp).map_err(io::Error::other)?;
            std::fs::rename(&tmp, &out)?;
        }
        find_user(&out)
    } else {
        find_user(path)
    };
    let user = user.ok_or_else(|| {
        io::Error::new(io::ErrorKind::NotFound, format!("no {USER} folder in {}", path.display()))
    })?;
    let slots = slots(&user);
    Ok(SaveSource { path: path.to_path_buf(), user, slots })
}

fn fnv(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325, |h, &x| (h ^ u64::from(x)).wrapping_mul(0x100_0000_01b3))
}

/// Saves the launcher suggests: folders under `Downloads\revived\saves` that hold a save, and the boat save zip
/// the ReVIved runner uses (`Downloads\0009000000000001.zip`).
pub fn suggestions() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(home) = crate::home_dir() {
        let dl = home.join("Downloads");
        if let Ok(rd) = std::fs::read_dir(dl.join("revived").join("saves")) {
            for e in rd.flatten() {
                if e.path().join(USER).is_dir() || is_zip_path(&e.path()) {
                    v.push(e.path());
                }
            }
        }
        let boat = dl.join(format!("{USER}.zip"));
        if boat.is_file() {
            v.push(boat);
        }
        let house = dl.join("house-save");
        if find_user(&house).is_some() {
            v.push(house);
        }
    }
    v
}

/// Copies a folder tree.
pub fn copy_dir(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let target = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_dir(&e.path(), &target)?;
        } else {
            std::fs::copy(e.path(), &target)?;
        }
    }
    Ok(())
}

// ---------- export, backups, slots ----------

/// Zips a `0009000000000001` folder so that importing it (here or with `Join-Larp.ps1`) finds the save:
/// the zip holds `0009000000000001\...`.
pub fn export_zip(user: &Path, out: &Path) -> io::Result<()> {
    if !user.is_dir() {
        return Err(io::Error::new(io::ErrorKind::NotFound, format!("no save at {}", user.display())));
    }
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = out.with_extension("zip.part");
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&tmp)?);
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    fn add(zip: &mut zip::ZipWriter<std::fs::File>, dir: &Path, rel: &str, opts: zip::write::SimpleFileOptions) -> io::Result<()> {
        zip.add_directory(format!("{rel}/"), opts).map_err(io::Error::other)?;
        let mut entries: Vec<_> = std::fs::read_dir(dir)?.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let name = format!("{rel}/{}", e.file_name().to_string_lossy());
            if e.file_type()?.is_dir() {
                add(zip, &e.path(), &name, opts)?;
            } else {
                zip.start_file(name, opts).map_err(io::Error::other)?;
                io::copy(&mut std::fs::File::open(e.path())?, zip)?;
            }
        }
        Ok(())
    }
    add(&mut zip, user, USER, opts)?;
    zip.finish().map_err(io::Error::other)?;
    std::fs::rename(tmp, out)
}

/// A save the launcher keeps: a backup (`Larp\save-backups\<time>\`) or a named slot (`%APPDATA%\ReVIved\slots\<name>\`).
#[derive(Clone, Debug, PartialEq)]
pub struct Stored {
    /// The folder holding `0009000000000001`.
    pub dir: PathBuf,
    /// The slot's name, or the backup's folder name (its time).
    pub name: String,
    pub slots: Vec<Slot>,
    /// Newest file time in it, seconds since 1970.
    pub modified: u64,
}

impl Stored {
    pub fn user(&self) -> PathBuf {
        self.dir.join(USER)
    }
    pub fn title(&self) -> String {
        newest_story(&self.slots).map(Slot::label).unwrap_or_else(|| "(no story save)".into())
    }
}

/// Every folder under `root` that holds a save, newest first.
pub fn list_stored(root: &Path) -> Vec<Stored> {
    let mut v: Vec<Stored> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().join(USER).is_dir())
        .map(|e| {
            let slots = slots(&e.path().join(USER));
            let modified = slots.iter().map(|s| s.modified).max().unwrap_or_else(|| {
                e.metadata()
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs())
            });
            Stored { dir: e.path(), name: e.file_name().to_string_lossy().into_owned(), slots, modified }
        })
        .collect();
    v.sort_by(|a, b| b.name.cmp(&a.name).then(b.modified.cmp(&a.modified)));
    v
}

/// `Larp\save-backups`.
pub fn backups_dir(larp_root: &Path) -> PathBuf {
    larp_root.join("save-backups")
}

/// Backups, newest first (their folder names are times, `yyyyMMdd-HHmmss`).
pub fn backups(larp_root: &Path) -> Vec<Stored> {
    list_stored(&backups_dir(larp_root))
}

/// Named slots, by name.
pub fn slots_in(dir: &Path) -> Vec<Stored> {
    let mut v = list_stored(dir);
    v.sort_by_key(|s| s.name.to_lowercase());
    v
}

/// A free folder `<root>\<name>` (adds ` (2)`, ` (3)`, ... when taken).
pub fn free_dir(root: &Path, name: &str) -> PathBuf {
    let mut dir = root.join(name);
    let mut n = 2;
    while dir.exists() {
        dir = root.join(format!("{name} ({n})"));
        n += 1;
    }
    dir
}

/// Copies larp's current save into a new backup folder named by `stamp`. Returns the folder.
pub fn backup_now(larp_root: &Path, stamp: &str) -> io::Result<PathBuf> {
    let current = larp_saves(larp_root).join(USER);
    if !current.is_dir() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "larp has no save to back up yet"));
    }
    let dir = free_dir(&backups_dir(larp_root), stamp);
    copy_dir(&current, &dir.join(USER))?;
    Ok(dir)
}

/// A slot name as a folder name: Windows' forbidden characters and control characters dropped, no trailing dots or
/// spaces, no reserved device names, at most 60 characters. Err when nothing is left.
pub fn slot_folder_name(name: &str) -> Result<String, String> {
    let cleaned: String = name.chars().filter(|c| !c.is_control() && !"<>:\"/\\|?*".contains(*c)).collect();
    let cleaned: String = cleaned.trim().trim_end_matches(['.', ' ']).chars().take(60).collect();
    let cleaned = cleaned.trim().to_string();
    if cleaned.is_empty() {
        return Err("Give the slot a name.".into());
    }
    let upper = cleaned.to_ascii_uppercase();
    let stem = upper.split('.').next().unwrap_or("");
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&stem)
        || ((stem.starts_with("COM") || stem.starts_with("LPT")) && stem.len() == 4 && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        return Err(format!("\"{cleaned}\" is a name Windows reserves; pick another."));
    }
    Ok(cleaned)
}

/// Copies larp's current save into a slot `<slots>\<name>`. Err if a slot has that name (unless `replace`).
pub fn store_slot(larp_root: &Path, slots_root: &Path, name: &str, replace: bool) -> io::Result<PathBuf> {
    let folder = slot_folder_name(name).map_err(io::Error::other)?;
    let current = larp_saves(larp_root).join(USER);
    if !current.is_dir() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "larp has no save to store yet"));
    }
    let dir = slots_root.join(&folder);
    if dir.exists() {
        if !replace {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("a slot named \"{folder}\" exists")));
        }
        let old = slots_root.join(format!(".replacing-{folder}"));
        let _ = std::fs::remove_dir_all(&old);
        std::fs::rename(&dir, &old)?;
        copy_dir(&current, &dir.join(USER))?;
        let _ = std::fs::remove_dir_all(&old);
    } else {
        copy_dir(&current, &dir.join(USER))?;
    }
    Ok(dir)
}

/// Renames a slot folder.
pub fn rename_slot(slot_dir: &Path, new_name: &str) -> io::Result<PathBuf> {
    let folder = slot_folder_name(new_name).map_err(io::Error::other)?;
    let target = slot_dir.parent().ok_or_else(|| io::Error::other("no parent"))?.join(folder);
    if target.exists() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, "a slot has that name"));
    }
    std::fs::rename(slot_dir, &target)?;
    Ok(target)
}

/// Deletes a stored save (a backup or a slot): only folders that hold exactly a save, under `root`.
pub fn delete_stored(root: &Path, dir: &Path) -> io::Result<()> {
    let ok = dir.parent() == Some(root) && dir.join(USER).is_dir();
    if !ok {
        return Err(io::Error::other(format!("{} is not a stored save", dir.display())));
    }
    std::fs::remove_dir_all(dir)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Writes a save like the game does: one container with v1 and v2, the title in v2's data blob.
    pub(crate) fn make_save(root: &Path, title_text: &str) -> PathBuf {
        let user = root.join(USER);
        let v2 = user.join("cfg").join("SARC0000~1").join("v2");
        std::fs::create_dir_all(&v2).unwrap();
        std::fs::create_dir_all(user.join("cfg").join("SARC0000~1").join("v1")).unwrap();
        let mut m = Vec::new();
        for s in ["SARC0000", "Save 1", "Thumbnail", "Save Game Data"] {
            m.extend_from_slice(&(s.len() as u32).to_le_bytes());
            m.extend_from_slice(s.as_bytes());
        }
        std::fs::write(v2.join("manifest"), m).unwrap();
        let mut head = b"ASAV".to_vec();
        head.resize(40, 0);
        for u in title_text.encode_utf16() {
            head.extend_from_slice(&u.to_le_bytes());
        }
        head.extend_from_slice(&[0, 0, 1, 2, 3]);
        std::fs::write(v2.join("1"), head).unwrap();
        std::fs::write(v2.join("0"), b"thumb").unwrap();
        user
    }

    #[test]
    fn reads_slot_titles() {
        let t = tempfile::tempdir().unwrap();
        let user = make_save(t.path(), "Vice City – Ocean Drive");
        let s = slots(&user);
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].title.as_deref(), Some("Vice City – Ocean Drive"));
        assert_eq!((s[0].version, s[0].display.as_str()), (2, "Save 1"));
    }

    #[test]
    fn finds_the_user_folder_like_join_larp() {
        let t = tempfile::tempdir().unwrap();
        let deep = t.path().join("my saves").join("boat");
        let user = make_save(&deep, "Boat");
        assert_eq!(find_user(&user).as_deref(), Some(user.as_path()));
        assert_eq!(find_user(&deep).as_deref(), Some(user.as_path()));
        assert_eq!(find_user(&t.path().join("my saves")).as_deref(), Some(user.as_path()));
        assert_eq!(find_user(t.path()), Some(user.clone()));
    }

    #[test]
    fn opens_a_zip() {
        let t = tempfile::tempdir().unwrap();
        let src = tempfile::tempdir().unwrap();
        make_save(src.path(), "Zipped");
        let zip_path = t.path().join("boat.zip");
        {
            let mut w = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
            fn add(w: &mut zip::ZipWriter<std::fs::File>, base: &Path, dir: &Path) {
                for e in std::fs::read_dir(dir).unwrap().flatten() {
                    let rel = e.path().strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
                    if e.path().is_dir() {
                        w.add_directory(rel, zip::write::SimpleFileOptions::default()).unwrap();
                        add(w, base, &e.path());
                    } else {
                        w.start_file(rel, zip::write::SimpleFileOptions::default()).unwrap();
                        std::io::Write::write_all(w, &std::fs::read(e.path()).unwrap()).unwrap();
                    }
                }
            }
            add(&mut w, src.path(), src.path());
            w.finish().unwrap();
        }
        let cache = t.path().join("cache");
        let s = open(&zip_path, &cache).unwrap();
        assert!(s.is_zip());
        assert_eq!(s.slots[0].title.as_deref(), Some("Zipped"));
        assert!(s.label().starts_with("Zipped"));
        // Opened again: the same unpacked folder.
        assert_eq!(open(&zip_path, &cache).unwrap().user, s.user);
    }

    #[test]
    fn export_then_import_round_trips() {
        let t = tempfile::tempdir().unwrap();
        let user = make_save(&t.path().join("src"), "Exported");
        let out = t.path().join("out").join("my save.zip");
        export_zip(&user, &out).unwrap();
        let s = open(&out, &t.path().join("cache")).unwrap();
        assert_eq!(s.slots[0].title.as_deref(), Some("Exported"));
        assert!(export_zip(&t.path().join("nope"), &out).is_err());
    }

    #[test]
    fn backups_and_slots() {
        let t = tempfile::tempdir().unwrap();
        let larp = t.path().join("Larp");
        assert!(backup_now(&larp, "20261208-100000").is_err()); // nothing to back up yet
        make_save(&larp_saves(&larp), "Ocean Drive");
        let b1 = backup_now(&larp, "20261208-100000").unwrap();
        let b2 = backup_now(&larp, "20261208-100000").unwrap(); // same second: a second folder
        assert_ne!(b1, b2);
        let list = backups(&larp);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].title(), "Ocean Drive");
        let slots_root = t.path().join("slots");
        let s = store_slot(&larp, &slots_root, "Heist: practice?", false).unwrap();
        assert_eq!(s.file_name().unwrap(), "Heist practice");
        assert!(store_slot(&larp, &slots_root, "Heist practice", false).is_err());
        assert!(store_slot(&larp, &slots_root, "Heist practice", true).is_ok());
        let r = rename_slot(&s, "Boat start").unwrap();
        assert_eq!(slots_in(&slots_root).iter().map(|x| x.name.clone()).collect::<Vec<_>>(), vec!["Boat start"]);
        assert!(delete_stored(&slots_root, &t.path().join("Larp")).is_err()); // not under that root
        delete_stored(&slots_root, &r).unwrap();
        assert!(slots_in(&slots_root).is_empty());
        delete_stored(&backups_dir(&larp), &b1).unwrap();
        assert_eq!(backups(&larp).len(), 1);
    }

    #[test]
    fn slot_names() {
        assert_eq!(slot_folder_name("  Boat / free roam.  ").unwrap(), "Boat  free roam");
        assert!(slot_folder_name("???").is_err());
        assert!(slot_folder_name("con").is_err());
        assert!(slot_folder_name("COM3.txt").is_err());
        assert!(slot_folder_name("Compound").is_ok());
        assert_eq!(slot_folder_name(&"x".repeat(80)).unwrap().len(), 60);
    }

    #[test]
    fn kinds_like_the_load_menu() {
        let mk = |name: &str, title: Option<&str>, modified| Slot {
            title: title.map(String::from),
            name: name.into(),
            display: name.into(),
            version: 1,
            modified,
        };
        let slots = vec![
            mk("Player", None, 9),
            mk("SARC0001", Some("Crosstown Traffic"), 5),
            mk("SARC0015", Some("(Autosave) Crosstown Traffic"), 8),
            mk("SARC0000", Some("Gone Fishing"), 3),
            mk("SettingsProfileSettings", None, 7),
        ];
        let st: Vec<String> = story(&slots).iter().map(|s| format!("{}: {}", s.slot_name(), s.label())).collect();
        assert_eq!(st, ["Autosave: Crosstown Traffic", "Save slot 1: Gone Fishing", "Save slot 2: Crosstown Traffic"]);
        assert_eq!(newest_story(&slots).unwrap().kind(), Kind::Autosave);
        assert_eq!(slots[0].label(), "Player profile");
        assert_eq!(slots[4].slot_name(), "Game settings");
    }

    #[test]
    fn title_needs_asav() {
        assert_eq!(title(b"JSAV0000000000000000000000000000000000000000"), None);
        assert_eq!(manifest(&[1, 0, 0]), None);
    }
}
