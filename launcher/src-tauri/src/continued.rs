//! The engine for NVIDIA cards and every other one our AMD engine does not run on (Upgrade GT(a)): Vodka Continued
//! (GPL-3.0-or-later, by ClemEsBot1 and others) as its authors publish it, in `vodka-continued\` beside the launcher.
//! It is of the same family as the Classic engine, so it reads the same settings, saves, mods and runtimes; only its
//! translated shaders are its own.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::Result;

use crate::{
    config::{self, Config},
    pack::{self, Pack},
};

/// Never another name: drivers keep compiled shaders by the program's name, and GrandTheftMenu knows this one.
const EXE: &str = "vodka-continued.exe";

/// The version this launcher was tested with. Another one: try it in the game first, online too.
pub const PACK: Pack = Pack {
    title: "Vodka Continued 1.1.5",
    folder: "vodka-continued",
    exe: EXE,
    urls: &[
        "https://git.gtahub.st/ClemEsBot1/vodka-continued/releases/download/vodka-continued-1.1.5/vodka-continued-win64.zip",
    ],
    sha256: "4326affaeb2796c209f64518490b2c024860bda5dbb43def6421dcdac7e570be",
    bytes: 39_556_599,
    takes,
};

/// Its own launcher and the Linux scripts stay out, and so does its second renderer, Native: that one needs more of the
/// card's memory and, by its authors' own notes, can stop the card after 20 to 50 minutes.
fn takes(name: &str) -> bool {
    matches!(name, EXE | "LICENSE" | "CHANGELOG.md") || name.starts_with("licenses/") || name.starts_with("shader-replace/")
}

fn folder(root: &Path) -> PathBuf {
    root.join(PACK.folder)
}

pub fn exe(root: &Path) -> PathBuf {
    folder(root).join(EXE)
}

/// Whether a command is for this engine's program.
pub fn is(exe: &Path) -> bool {
    exe.file_name().is_some_and(|name| name.eq_ignore_ascii_case(EXE))
}

/// The launcher's configuration with this engine's program, shaders and cache in place of the Classic engine's.
/// Also puts Microsoft's DirectX beside the program: Windows loads it from there only.
pub fn config(config: &Config, root: &Path) -> Result<Config> {
    pack::complete(root, &folder(root), &["D3D12/D3D12Core.dll"])?;
    let mut own = config.clone();
    own.paths.larp_exe = exe(root);
    own.paths.shader_replace = folder(root).join("shader-replace");
    if !own.paths.cache_dir.as_os_str().is_empty() {
        own.paths.cache_dir.push(PACK.folder);
    }
    Ok(own)
}

/// What this engine is told besides what both are.
pub fn environment(child: &mut Command, config: &Config, root: &Path) {
    child.env("LARP_RAIN_FIX", "1");
    if config.mods.enabled {
        child.env("LARP_MODS_DIR", crate::mods::mods_dir(root));
    }
    if root.join("SDL3.dll").is_file() {
        child.env("LARP_SDL_PATH", root);
    }
}

/// Its shaders are prepared for one console and by one build of its program.
fn mark(own: &Config) -> Option<(PathBuf, String)> {
    let meta = fs::metadata(&own.paths.larp_exe).ok()?;
    let name = format!("prepared-{}.txt", own.launch.console);
    Some((own.paths.cache_dir.join(name), format!("{} {}\n", PACK.sha256, meta.len())))
}

/// Whether the shaders were prepared already. `own` is what [`config`] made.
pub fn prepared(own: &Config) -> bool {
    mark(own).is_some_and(|(file, text)| {
        fs::read_to_string(file).is_ok_and(|found| found == text) && own.paths.cache_dir.join("shaders").is_dir()
    })
}

pub fn set_prepared(own: &Config) {
    if let Some((file, text)) = mark(own) {
        let _ = fs::write(file, text);
    }
}

/// Prepares every shader with its pipeline, as its own launcher does unless told otherwise.
pub fn prepare(child: &mut Command, own: &Config) {
    child
        .arg("prepare-shaders")
        .arg(&own.paths.game_dir)
        .args(["--console", &own.launch.console, "--prepare-mode", "full"]);
    // The screen effects chosen for the game decide some shaders.
    if let Ok(data) = config::data_dir(&own.paths.data_dir) {
        child.env("LARP_DATA_DIR", data);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_what_the_game_runs_with() {
        for name in ["vodka-continued.exe", "LICENSE", "licenses/NIS-LICENSE.txt", "shader-replace/00.pixel.dxil"] {
            assert!(takes(name), "{name}");
        }
        for name in ["vodka-continued-launcher.exe", "native/vodka-native.exe", "linux/run.sh", "scripts/get-runtimes.ps1"] {
            assert!(!takes(name), "{name}");
        }
        assert!(PACK.urls.iter().all(|url| url.starts_with("https://")));
        assert_eq!(PACK.sha256.len(), 64);
    }

    #[test]
    fn prepared_for_each_console_and_build() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("D3D12")).unwrap();
        fs::write(root.path().join("D3D12/D3D12Core.dll"), b"MZ").unwrap();
        fs::create_dir_all(folder(root.path())).unwrap();
        fs::write(exe(root.path()), b"MZ one").unwrap();
        let mut mine = Config::default();
        mine.paths.cache_dir = root.path().join("cache");
        mine.launch.console = "series-s".into();
        let mut own = config(&mine, root.path()).unwrap();
        assert!(folder(root.path()).join("D3D12/D3D12Core.dll").is_file());
        assert!(is(&own.paths.larp_exe));
        assert_eq!(own.paths.cache_dir, root.path().join("cache").join("vodka-continued"));
        fs::create_dir_all(own.paths.cache_dir.join("shaders")).unwrap();
        assert!(!prepared(&own));
        set_prepared(&own);
        assert!(prepared(&own));
        own.launch.console = "series-x".into();
        assert!(!prepared(&own), "another console");
        own.launch.console = "series-s".into();
        fs::write(exe(root.path()), b"MZ another").unwrap();
        assert!(!prepared(&own), "another build");
    }
}
