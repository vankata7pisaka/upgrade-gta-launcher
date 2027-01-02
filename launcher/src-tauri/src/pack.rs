//! Engines the launcher gets by itself for the card of the PC (Upgrade GT(a)). Each is one archive, known by its
//! SHA-256. Only the files the engine runs with are put in its folder; whatever else is there (settings, caches, logs)
//! stays.

use std::{
    collections::BTreeSet,
    fs,
    io::{Read, Seek, SeekFrom, Write},
    path::{Component, Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use reqwest::blocking::Client;
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;
use zip::ZipArchive;

/// In the engine's folder: the SHA-256 of the archive its files are from, then their names.
const LIST: &str = "installed.txt";
/// No engine is larger than this, unpacked.
const MOST: u64 = 2 << 30;

pub struct Pack {
    pub title: &'static str,
    /// Beside the launcher.
    pub folder: &'static str,
    /// The engine's program in that folder.
    pub exe: &'static str,
    /// Where the archive is: the first address that has it is taken.
    pub urls: &'static [&'static str],
    pub sha256: &'static str,
    pub bytes: u64,
    /// Whether a file of the archive belongs in the folder.
    pub takes: fn(&str) -> bool,
}

impl Pack {
    /// Whether the engine still has to be fetched: its program is missing, or its files are from another archive. Files
    /// that were put there by hand have no list and are taken as they are.
    pub fn wanted(&self, root: &Path) -> bool {
        let folder = root.join(self.folder);
        !self.is_there(root) || list(&folder).is_some_and(|(from, _)| from != self.sha256)
    }

    /// Whether its program is there, of whatever version.
    pub fn is_there(&self, root: &Path) -> bool {
        root.join(self.folder).join(self.exe).is_file()
    }

    /// Fetches the engine and puts it in its folder. `told` hears how many bytes of how many are there.
    pub fn install(&self, root: &Path, cancelled: &dyn Fn() -> bool, told: &mut dyn FnMut(u64, u64)) -> Result<()> {
        let folder = root.join(self.folder);
        fs::create_dir_all(&folder).with_context(|| format!("Creating {}", folder.display()))?;
        let result = self.download(&folder, cancelled, told).and_then(|archive| self.unpack(archive, &folder));
        if result.is_err() {
            let _ = fs::remove_dir(&folder); // only an empty folder is removed
        }
        result
    }

    fn download(&self, folder: &Path, cancelled: &dyn Fn() -> bool, told: &mut dyn FnMut(u64, u64)) -> Result<NamedTempFile> {
        let client = crate::web::client()
            .https_only(true)
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(1800))
            .user_agent(concat!("Upgrade-GTa-Launcher/", env!("CARGO_PKG_VERSION")))
            .build()?;
        let mut last = anyhow!("{} has no address", self.title);
        for url in self.urls {
            match self.fetch(&client, url, folder, cancelled, told) {
                Ok(file) => return Ok(file),
                Err(error) => last = error.context(format!("Downloading {} from {url}", self.title)),
            }
            ensure!(!cancelled(), "Operation canceled");
        }
        Err(last)
    }

    fn fetch(
        &self,
        client: &Client,
        url: &str,
        folder: &Path,
        cancelled: &dyn Fn() -> bool,
        told: &mut dyn FnMut(u64, u64),
    ) -> Result<NamedTempFile> {
        let mut answer = client.get(url).send()?.error_for_status()?;
        ensure!(answer.content_length().is_none_or(|n| n == self.bytes), "the archive there has another size");
        let mut file = NamedTempFile::new_in(folder)?;
        let mut hash = Sha256::new();
        let mut buffer = vec![0u8; 256 << 10];
        let (mut done, mut said) = (0, Instant::now());
        told(0, self.bytes);
        loop {
            ensure!(!cancelled(), "Operation canceled");
            let n = answer.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            done += n as u64;
            ensure!(done <= self.bytes, "the archive there has another size");
            hash.update(&buffer[..n]);
            file.write_all(&buffer[..n])?;
            if said.elapsed() >= Duration::from_millis(200) {
                told(done, self.bytes);
                said = Instant::now();
            }
        }
        let got = format!("{:x}", hash.finalize());
        ensure!(got == self.sha256, "the archive there is not the tested one (SHA-256 {got})");
        file.seek(SeekFrom::Start(0))?;
        Ok(file)
    }

    fn unpack(&self, archive: impl Read + Seek, folder: &Path) -> Result<()> {
        let mut zip = ZipArchive::new(archive).with_context(|| format!("Opening the archive of {}", self.title))?;
        let mut staged: Vec<(PathBuf, NamedTempFile)> = Vec::new();
        let mut total = 0;
        for index in 0..zip.len() {
            let mut entry = zip.by_index(index)?;
            let name = entry.name().replace('\\', "/");
            if entry.is_dir() || !(self.takes)(&name) {
                continue;
            }
            let path = PathBuf::from(&name);
            ensure!(
                path.components().all(|part| matches!(part, Component::Normal(_))) && name != LIST,
                "{name} does not belong in an engine's folder"
            );
            let mut file = NamedTempFile::new_in(folder)?;
            total += std::io::copy(&mut entry.by_ref().take(MOST), &mut file)?;
            ensure!(total < MOST, "{} is too large", self.title);
            staged.push((path, file));
        }
        ensure!(staged.iter().any(|(path, _)| path == Path::new(self.exe)), "{} is not in its archive", self.exe);

        // Only now, with everything unpacked, is a file replaced.
        let before = list(folder).map(|(_, files)| files).unwrap_or_default();
        let mut now = BTreeSet::new();
        for (path, file) in staged {
            let to = folder.join(&path);
            if let Some(parent) = to.parent() {
                fs::create_dir_all(parent)?;
            }
            file.persist(&to).with_context(|| format!("Installing {}", to.display()))?;
            now.insert(path.to_string_lossy().replace('\\', "/"));
        }
        for gone in before.difference(&now) {
            let _ = fs::remove_file(folder.join(gone));
        }
        let text = now.iter().fold(format!("{}\n", self.sha256), |text, name| text + name + "\n");
        crate::settings::atomic_write(&folder.join(LIST), text.as_bytes())
    }
}

/// The archive a folder's files are from and their names.
fn list(folder: &Path) -> Option<(String, BTreeSet<String>)> {
    let text = fs::read_to_string(folder.join(LIST)).ok()?;
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let from = lines.next()?.to_owned();
    let inside = |name: &&str| Path::new(name).components().all(|part| matches!(part, Component::Normal(_)));
    Some((from, lines.filter(inside).map(str::to_owned).collect()))
}

/// Copies what is missing or of another size in `to` from `from`, file by file.
pub fn complete(from: &Path, to: &Path, names: &[&str]) -> Result<()> {
    for name in names {
        let (source, target) = (from.join(name), to.join(name));
        let Ok(size) = source.metadata().map(|meta| meta.len()) else {
            if target.is_file() {
                continue;
            }
            bail!("{name} is missing. Install it on the Runtimes page.");
        };
        if target.metadata().is_ok_and(|meta| meta.len() == size) {
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(&source, &target).with_context(|| format!("Copying {name} to {}", to.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use zip::write::SimpleFileOptions;

    const PACK: Pack = Pack {
        title: "A test",
        folder: "one",
        exe: "run.exe",
        urls: &[],
        sha256: "00ff",
        bytes: 0,
        takes: |name| !name.starts_with("extra/"),
    };

    fn archive(files: &[(&str, &str)]) -> Cursor<Vec<u8>> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, text) in files {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap()
    }

    #[test]
    fn a_pack_replaces_its_own_files_only() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join(PACK.folder);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("config.toml"), "mine").unwrap();
        assert!(PACK.wanted(root.path()));

        PACK.unpack(archive(&[("run.exe", "1"), ("data/old.bin", "old"), ("extra/other.exe", "no")]), &folder).unwrap();
        assert!(!PACK.wanted(root.path()));
        assert!(folder.join("data/old.bin").is_file());
        assert!(!folder.join("extra").exists());

        // The next one has no old.bin any more.
        let next = Pack { sha256: "11ff", ..PACK };
        assert!(next.wanted(root.path()));
        next.unpack(archive(&[("run.exe", "2"), ("data/new.bin", "new")]), &folder).unwrap();
        assert!(!next.wanted(root.path()));
        assert_eq!(fs::read_to_string(folder.join("run.exe")).unwrap(), "2");
        assert!(!folder.join("data/old.bin").exists());
        assert_eq!(fs::read_to_string(folder.join("config.toml")).unwrap(), "mine");
    }

    #[test]
    fn files_put_there_by_hand_are_taken_as_they_are() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join(PACK.folder)).unwrap();
        fs::write(root.path().join(PACK.folder).join(PACK.exe), "by hand").unwrap();
        assert!(!PACK.wanted(root.path()));
    }

    #[test]
    fn a_pack_writes_nothing_outside_its_folder() {
        let root = tempfile::tempdir().unwrap();
        for bad in ["../out.exe", "a/../../out.exe", "C:/out.exe", "/out.exe", "installed.txt"] {
            assert!(PACK.unpack(archive(&[("run.exe", "1"), (bad, "x")]), root.path()).is_err(), "{bad}");
        }
        assert!(PACK.unpack(archive(&[("data/only.bin", "x")]), root.path()).is_err(), "no program in it");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0, "a refused archive leaves nothing");
    }

    #[test]
    fn only_what_is_missing_is_copied() {
        let root = tempfile::tempdir().unwrap();
        let (from, to) = (root.path().join("from"), root.path().join("to"));
        fs::create_dir_all(from.join("D3D12")).unwrap();
        fs::write(from.join("D3D12/Core.dll"), "core").unwrap();
        complete(&from, &to, &["D3D12/Core.dll"]).unwrap();
        assert_eq!(fs::read_to_string(to.join("D3D12/Core.dll")).unwrap(), "core");
        fs::write(to.join("D3D12/Core.dll"), "same").unwrap();
        complete(&from, &to, &["D3D12/Core.dll"]).unwrap();
        assert_eq!(fs::read_to_string(to.join("D3D12/Core.dll")).unwrap(), "same", "the same size: left alone");
        fs::remove_file(from.join("D3D12/Core.dll")).unwrap();
        complete(&from, &to, &["D3D12/Core.dll"]).unwrap();
        assert!(complete(&from, &to, &["SDL3.dll"]).is_err());
    }
}
