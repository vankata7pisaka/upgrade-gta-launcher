//! Runtime detection & helpers for GTA VI 1.0.2.1 Windows compatibility runtimes:
//! - **LarpCity** (`larp`): `bin\larp.exe`, `series-s.cmd`/`series-x.cmd`, `mods\`, `data\`.
//! - **larp-more-better**: `bin\larp.exe` / `bin\larp-znver5.exe`, `ps5-pro.cmd` / `high-end-pc.cmd` / `series-*.cmd`, `mods\`, `data\`.
//! - **VODKA**: `vodka.exe`, `launcher-config.json` (portable or `%APPDATA%\app.skuza.vodka\`), `mods\`, `data\`.
//! - **Nerr**: `runtime\bin\larp.exe`, `runtime\game-dir.txt`, `runtime\mods\`, `runtime\data\`.
//! - **Bandaid**: `bin\bandaid.exe` / `bandaid.exe` / `target\release\bandaid.exe`, `options.ini`, `%LOCALAPPDATA%\larp\data` (or `data_dir`), external DLL via `LARP_MFG_UNLOCKER_DLL`.

use std::path::{Path, PathBuf};

/// Which console preset the runtime emulates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, Default)]
pub enum Console {
    #[default]
    SeriesS,
    SeriesX,
}

impl Console {
    /// The LarpCity/Bandaid launcher script for it.
    pub fn script(self) -> &'static str {
        match self {
            Console::SeriesS => "series-s.cmd",
            Console::SeriesX => "series-x.cmd",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Console::SeriesS => "Xbox Series S",
            Console::SeriesX => "Xbox Series X",
        }
    }
    /// Recommended GPU tier.
    pub fn hint(self) -> &'static str {
        match self {
            Console::SeriesS => "Lighter. Recommended for 8 to 12 GB graphics cards. Story Co-op is tested on it.",
            Console::SeriesX => "Sharper, heavier. Recommended for 16 GB cards and up.",
        }
    }
}

/// Which supported GTA VI 1.0.2.1 runtime lives in a folder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum RuntimeKind {
    #[default]
    LarpCity,
    LarpMoreBetter,
    Vodka,
    Nerr,
    Bandaid,
}

impl RuntimeKind {
    pub fn label(self) -> &'static str {
        match self {
            RuntimeKind::LarpCity => "LarpCity",
            RuntimeKind::LarpMoreBetter => "larp-more-better",
            RuntimeKind::Vodka => "VODKA",
            RuntimeKind::Nerr => "Nerr",
            RuntimeKind::Bandaid => "Bandaid",
        }
    }

    pub fn exe_label(self) -> &'static str {
        match self {
            RuntimeKind::LarpCity => "bin\\larp.exe",
            RuntimeKind::LarpMoreBetter => "bin\\larp.exe",
            RuntimeKind::Vodka => "vodka.exe",
            RuntimeKind::Nerr => "runtime\\bin\\larp.exe",
            RuntimeKind::Bandaid => "bandaid.exe",
        }
    }
}

/// What a folder holds, across all 5 supported runtimes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LarpCheck {
    pub root: PathBuf,
    pub runtime: RuntimeKind,
    /// Resolved runtime executable path.
    pub exe: PathBuf,
    /// Runtime executable exists on disk.
    pub has_exe: bool,
    /// `series-s.cmd` / `series-x.cmd` are there (LarpCity / larp-more-better / Bandaid).
    pub has_series_s: bool,
    pub has_series_x: bool,
    /// The game folder containing `game_scarlett_master.exe`, when configured.
    pub game_dir: Option<PathBuf>,
    /// `game_scarlett_master.exe` is in that game folder.
    pub game_ok: bool,
    /// Where `story-coop.dll` and mod logs belong.
    pub mods_dir: PathBuf,
    /// Resolved `data` directory (holds `7952987A\saves\0009000000000001`).
    pub data_dir: PathBuf,
    /// Resolved `cache` directory.
    pub cache_dir: PathBuf,
    /// Runtime exe size and modified time (seconds since 1970), to tell builds apart.
    pub exe_size: u64,
    pub exe_modified: Option<u64>,
}

impl LarpCheck {
    /// A folder Story Co-op can install into and launch from (the game folder is checked separately).
    pub fn is_larp(&self) -> bool {
        if !self.has_exe {
            return false;
        }
        match self.runtime {
            RuntimeKind::LarpCity => self.has_series_s || self.has_series_x,
            RuntimeKind::LarpMoreBetter | RuntimeKind::Vodka | RuntimeKind::Nerr | RuntimeKind::Bandaid => true,
        }
    }
}

pub const GAME_EXE: &str = "game_scarlett_master.exe";

#[derive(Default)]
struct VodkaPaths {
    game_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    cache_dir: Option<PathBuf>,
    mods_dir: Option<PathBuf>,
}

fn local_app_data() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
}

fn roaming_app_data() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(PathBuf::from)
}

fn resolve_maybe_relative(base: &Path, raw: &str) -> PathBuf {
    let p = PathBuf::from(raw);
    if p.is_absolute() {
        p
    } else {
        base.join(p)
    }
}

/// Reads a single key from `<root>\options.ini` (ignoring `;` and `#` comments, case-insensitive).
pub fn read_ini_key(root: &Path, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(root.join("options.ini")).ok()?;
    for line in text.lines() {
        let t = line.split([';', '#']).next().unwrap_or("").trim();
        if t.is_empty() {
            continue;
        }
        let Some((k, v)) = t.split_once('=') else {
            continue;
        };
        if k.trim().eq_ignore_ascii_case(key) {
            let v = v.trim().trim_matches('"').trim();
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

/// Reads a path-valued key from `options.ini` (`default` returns `None`).
pub fn read_ini_path(root: &Path, key: &str) -> Option<PathBuf> {
    let v = read_ini_key(root, key)?;
    if v.eq_ignore_ascii_case("default") {
        return None;
    }
    Some(resolve_maybe_relative(root, &v))
}

fn read_vodka_paths(root: &Path) -> VodkaPaths {
    let mut candidates = vec![root.join("launcher-config.json")];
    if let Some(appdata) = roaming_app_data() {
        candidates.push(appdata.join("app.skuza.vodka").join("launcher-config.json"));
    }
    for cfg_path in candidates {
        let Ok(raw) = std::fs::read_to_string(&cfg_path) else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) else {
            continue;
        };
        let paths = v.get("paths").unwrap_or(&v);
        let pick = |keys: &[&str]| -> Option<PathBuf> {
            for k in keys {
                if let Some(s) = paths.get(*k).and_then(|x| x.as_str()) {
                    let s = s.trim().trim_matches('"').trim_end_matches(['\\', '/']);
                    if !s.is_empty() {
                        return Some(resolve_maybe_relative(root, s));
                    }
                }
            }
            None
        };
        return VodkaPaths {
            game_dir: pick(&["game_dir", "gameDir"]).map(|p| game_folder_of(&p)),
            data_dir: pick(&["data_dir", "dataDir"]),
            cache_dir: pick(&["cache_dir", "cacheDir"]),
            mods_dir: pick(&["mods_dir", "modsDir"]),
        };
    }
    VodkaPaths::default()
}

fn read_path_file(file: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(file).ok()?;
    parse_game_dir(&text)
}

fn find_bandaid_exe(root: &Path) -> Option<PathBuf> {
    for p in [
        root.join("bin").join("bandaid.exe"),
        root.join("bandaid.exe"),
        root.join("target").join("release").join("bandaid.exe"),
    ] {
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// Checks a folder and identifies which of the 5 supported runtimes it holds.
pub fn check(root: &Path) -> LarpCheck {
    let has_series_s = root.join(Console::SeriesS.script()).is_file();
    let has_series_x = root.join(Console::SeriesX.script()).is_file();

    let (runtime, exe, mods_dir, data_dir, cache_dir, game_dir) = if root.join("vodka.exe").is_file() {
        let vp = read_vodka_paths(root);
        let gd = vp
            .game_dir
            .or_else(|| read_path_file(&root.join("game-dir.txt")).map(|p| game_folder_of(&p)));
        (
            RuntimeKind::Vodka,
            root.join("vodka.exe"),
            vp.mods_dir.unwrap_or_else(|| root.join("mods")),
            vp.data_dir.unwrap_or_else(|| root.join("data")),
            vp.cache_dir.unwrap_or_else(|| root.join("cache")),
            gd,
        )
    } else if root.join("runtime").join("bin").join("larp.exe").is_file() {
        let rt = root.join("runtime");
        let gd = read_path_file(&rt.join("game-dir.txt"))
            .or_else(|| read_path_file(&root.join("game-dir.txt")))
            .map(|p| game_folder_of(&p));
        let dd = read_path_file(&rt.join("data-dir.txt")).unwrap_or_else(|| rt.join("data"));
        let cd = read_path_file(&rt.join("cache-dir.txt")).unwrap_or_else(|| rt.join("cache"));
        (
            RuntimeKind::Nerr,
            rt.join("bin").join("larp.exe"),
            rt.join("mods"),
            dd,
            cd,
            gd,
        )
    } else if let Some(b_exe) = find_bandaid_exe(root) {
        let dd = read_ini_path(root, "data_dir").unwrap_or_else(|| {
            local_app_data()
                .map(|d| d.join("larp").join("data"))
                .unwrap_or_else(|| root.join("data"))
        });
        let cd = read_ini_path(root, "cache_dir").unwrap_or_else(|| {
            local_app_data()
                .map(|d| d.join("larp").join("cache"))
                .unwrap_or_else(|| root.join("cache"))
        });
        let gd = read_path_file(&root.join("game-dir.txt")).map(|p| game_folder_of(&p));
        (RuntimeKind::Bandaid, b_exe, root.join("mods"), dd, cd, gd)
    } else {
        let std_exe = root.join("bin").join("larp.exe");
        let znver5_exe = root.join("bin").join("larp-znver5.exe");
        let is_lmb = znver5_exe.is_file()
            || root.join("ps5-pro.cmd").is_file()
            || root.join("high-end-pc.cmd").is_file()
            || root.join("larp-launcher.exe").is_file();
        let exe = if std_exe.is_file() {
            std_exe
        } else if znver5_exe.is_file() {
            znver5_exe
        } else {
            std_exe
        };
        let rt = if is_lmb {
            RuntimeKind::LarpMoreBetter
        } else {
            RuntimeKind::LarpCity
        };
        let dd = read_ini_path(root, "data_dir").unwrap_or_else(|| root.join("data"));
        let cd = read_ini_path(root, "cache_dir").unwrap_or_else(|| root.join("cache"));
        let gd = read_path_file(&root.join("game-dir.txt")).map(|p| game_folder_of(&p));
        (rt, exe, root.join("mods"), dd, cd, gd)
    };

    let meta = std::fs::metadata(&exe).ok();
    let game_ok = game_dir.as_ref().is_some_and(|d| d.join(GAME_EXE).is_file());
    LarpCheck {
        root: root.to_path_buf(),
        runtime,
        exe,
        has_exe: meta.as_ref().is_some_and(|m| m.is_file()),
        has_series_s,
        has_series_x,
        game_dir,
        game_ok,
        mods_dir,
        data_dir,
        cache_dir,
        exe_size: meta.as_ref().map_or(0, |m| m.len()),
        exe_modified: meta
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs()),
    }
}

/// Resolved `data` folder (which contains `7952987A\saves\0009000000000001`) for any supported runtime.
pub fn data_dir(root: &Path) -> PathBuf {
    check(root).data_dir
}

/// Resolved `mods` folder where `story-coop.dll` and mod logs live for any supported runtime.
pub fn mods_dir(root: &Path) -> PathBuf {
    check(root).mods_dir
}

/// The game folder configured for this runtime (`game-dir.txt`, `runtime\game-dir.txt`, or VODKA `launcher-config.json`).
pub fn read_game_dir(root: &Path) -> Option<PathBuf> {
    check(root).game_dir
}

pub fn parse_game_dir(text: &str) -> Option<PathBuf> {
    let line = text.trim_start_matches('\u{feff}').lines().next()?.trim().trim_matches('"').trim();
    let line = line.trim_end_matches(['\\', '/']);
    (!line.is_empty()).then(|| PathBuf::from(line))
}

/// Saves the game folder the way larp's `configure.cmd` does: UTF-8 without a BOM, one line, CRLF.
pub fn write_game_dir(root: &Path, game_dir: &Path) -> std::io::Result<()> {
    let s = game_dir.to_string_lossy();
    let s = s.trim_end_matches(['\\', '/']);
    let target = if root.join("runtime").join("bin").join("larp.exe").is_file() {
        root.join("runtime").join("game-dir.txt")
    } else {
        root.join("game-dir.txt")
    };
    std::fs::write(target, format!("{s}\r\n"))
}

/// A picked game folder, or the exe in it, as the folder.
pub fn game_folder_of(picked: &Path) -> PathBuf {
    if picked.file_name().is_some_and(|n| n.eq_ignore_ascii_case(GAME_EXE)) {
        picked.parent().map(Path::to_path_buf).unwrap_or_default()
    } else {
        picked.to_path_buf()
    }
}

/// Common install locations across all 5 supported runtimes.
pub fn candidates() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(home) = crate::home_dir() {
        let dl = home.join("Downloads");
        let dt = home.join("Desktop");
        v.push(dl.join("revived").join("Larp"));
        v.push(dl.join("Larp"));
        v.push(dt.join("Larp"));
        v.push(dl.join("larp-more-better"));
        v.push(dt.join("larp-more-better"));
        v.push(dl.join("VODKA"));
        v.push(dl.join("vodka"));
        v.push(dt.join("VODKA"));
        v.push(dl.join("Nerr"));
        v.push(dl.join("larp-nerr"));
        v.push(dt.join("Nerr"));
        v.push(dl.join("bandaid"));
        v.push(dt.join("bandaid"));
    }
    if let Some(local) = local_app_data() {
        v.push(local.join("CNF-Larp"));
        v.push(local.join("VODKA"));
        v.push(local.join("Nerr"));
    }
    v.push(PathBuf::from(r"C:\Larp"));
    v.push(PathBuf::from(r"C:\VODKA"));
    v.push(PathBuf::from(r"C:\Nerr"));
    v.push(PathBuf::from(r"C:\bandaid"));
    v
}

/// The first candidate that is a supported runtime folder.
pub fn find() -> Option<PathBuf> {
    candidates().into_iter().find(|p| check(p).is_larp())
}

/// Normalizes a picked folder or executable (`bin\larp.exe`, `vodka.exe`, `runtime\bin\larp.exe`,
/// `bandaid.exe`, `target\release\bandaid.exe`, `*.cmd`, `bin\`, `runtime\`) to the runtime root.
pub fn root_of(picked: &Path) -> PathBuf {
    let name = picked.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase());
    match name.as_deref() {
        Some("larp.exe" | "larp-znver5.exe") => {
            let parent = picked.parent();
            let grand = parent.and_then(Path::parent);
            if grand.is_some_and(|g| g.file_name().is_some_and(|n| n.eq_ignore_ascii_case("runtime"))) {
                grand.and_then(Path::parent).map(Path::to_path_buf).unwrap_or_default()
            } else {
                grand.map(Path::to_path_buf).unwrap_or_default()
            }
        }
        Some("bandaid.exe") => {
            let parent = picked.parent();
            if parent.is_some_and(|p| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("bin"))) {
                parent.and_then(Path::parent).map(Path::to_path_buf).unwrap_or_default()
            } else if parent.is_some_and(|p| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("release")))
                && parent
                    .and_then(Path::parent)
                    .is_some_and(|g| g.file_name().is_some_and(|n| n.eq_ignore_ascii_case("target")))
            {
                parent
                    .and_then(Path::parent)
                    .and_then(Path::parent)
                    .map(Path::to_path_buf)
                    .unwrap_or_default()
            } else {
                parent.map(Path::to_path_buf).unwrap_or_default()
            }
        }
        Some("vodka.exe" | "vodka-launcher.exe" | "larp-launcher.exe" | "nerr launcher.exe") => {
            picked.parent().map(Path::to_path_buf).unwrap_or_default()
        }
        Some(n) if n.ends_with(".cmd") => picked.parent().map(Path::to_path_buf).unwrap_or_default(),
        Some("bin")
            if picked.join("larp.exe").is_file()
                || picked.join("larp-znver5.exe").is_file()
                || picked.join("bandaid.exe").is_file() =>
        {
            let parent = picked.parent();
            if parent.is_some_and(|p| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("runtime"))) {
                parent.and_then(Path::parent).map(Path::to_path_buf).unwrap_or_default()
            } else {
                parent.map(Path::to_path_buf).unwrap_or_default()
            }
        }
        Some("runtime") if picked.join("bin").join("larp.exe").is_file() => {
            picked.parent().map(Path::to_path_buf).unwrap_or_default()
        }
        _ => picked.to_path_buf(),
    }
}

/// `options.ini` as `bin\launch.ps1` reads it: `key = value`, `;` or `#` starts a comment, only these two keys.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub frame_rate: String,
    pub stream_budget: String,
}

pub fn parse_options(text: &str) -> Result<Options, String> {
    let mut o = Options { frame_rate: "60".into(), stream_budget: "default".into() };
    for line in text.lines() {
        let t = line.split([';', '#']).next().unwrap_or("").trim();
        if t.is_empty() {
            continue;
        }
        let Some((k, v)) = t.split_once('=') else { return Err(format!("options.ini: not an option: {line}")) };
        let (k, v) = (k.trim().to_ascii_lowercase(), v.trim().to_ascii_lowercase());
        match k.as_str() {
            "frame_rate" => o.frame_rate = v,
            "stream_budget" => o.stream_budget = v,
            _ => return Err(format!("options.ini: not an option: {line}")),
        }
    }
    if !["30", "40", "60"].contains(&o.frame_rate.as_str()) {
        return Err(format!("options.ini: frame_rate is 30, 40 or 60, not {}", o.frame_rate));
    }
    let budget_ok = o.stream_budget == "default"
        || (o.stream_budget.len() <= 7 && !o.stream_budget.starts_with('0') && o.stream_budget.bytes().all(|b| b.is_ascii_digit()) && !o.stream_budget.is_empty());
    if !budget_ok {
        return Err(format!("options.ini: stream_budget is default or a number of MB, not {}", o.stream_budget));
    }
    Ok(o)
}

/// A start of `bin\larp.exe` without `launch.ps1`, so the launcher can pick the data folder and add `LARP_*`
/// switches (launch.ps1 clears them). Same switches otherwise.
#[derive(Clone, Debug, Default)]
pub struct Direct {
    pub console: Console,
    /// `LARP_DATA_DIR` (saves and settings): `Larp\data` for the normal game.
    pub data_dir: PathBuf,
    /// The file name in `Larp\logs\` for larp's own output (`play.log` like launch.ps1).
    pub log_name: String,
    /// Added after launch.ps1's switches (they win over them): `LARP_*` and `REVIVED_*`.
    pub env: Vec<(String, String)>,
}

/// What [`start_direct`] runs: program, arguments, environment, log file.
#[derive(Clone, Debug, PartialEq)]
pub struct DirectCommand {
    pub exe: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub log: PathBuf,
}

pub fn direct_command(root: &Path, d: &Direct) -> Result<DirectCommand, String> {
    let game = read_game_dir(root).ok_or("no game-dir.txt: set the game folder on the Larp page")?;
    let title = game.join(GAME_EXE);
    let opt = match std::fs::read_to_string(root.join("options.ini")) {
        Ok(t) => parse_options(&t)?,
        Err(_) => parse_options("")?,
    };
    let bin = root.join("bin");
    let s = |p: PathBuf| p.to_string_lossy().into_owned();
    let mut env: Vec<(String, String)> = vec![
        ("LARP_CACHE_DIR".into(), s(root.join("cache"))),
        ("LARP_DATA_DIR".into(), s(d.data_dir.clone())),
        ("LARP_FRAME_RATE".into(), opt.frame_rate.clone()),
        ("LARP_DLSS_PATH".into(), s(bin.join("dlss"))),
        ("LARP_FSR_PATH".into(), s(bin.join("fsr"))),
        ("LARP_DS_TRIGGERS".into(), "1".into()),
        ("LARP_PROMPTS".into(), "auto".into()),
        ("LARP_TRAINER".into(), "1".into()),
    ];
    for (k, v) in &d.env {
        env.retain(|(e, _)| e != k);
        env.push((k.clone(), v.clone()));
    }
    let mut args = vec!["run".to_string(), s(title), "--execute".into()];
    if d.console == Console::SeriesS {
        args.extend(["--console".into(), "series-s".into()]);
    }
    if opt.stream_budget != "default" {
        args.extend(["--stream-budget".into(), opt.stream_budget.clone()]);
    }
    args.extend(["--".into(), "-skipToIIS".into()]);
    let name = if d.log_name.is_empty() { "play.log" } else { d.log_name.as_str() };
    Ok(DirectCommand { exe: bin.join("larp.exe"), args, env, log: root.join("logs").join(name) })
}

/// Starts larp straight (no console window); its output goes to `Larp\logs\<log_name>` (+ `.err`).
#[cfg(windows)]
pub fn start_direct(root: &Path, d: &Direct) -> std::io::Result<std::process::Child> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let c = direct_command(root, d).map_err(std::io::Error::other)?;
    std::fs::create_dir_all(root.join("cache"))?;
    std::fs::create_dir_all(&d.data_dir)?;
    std::fs::create_dir_all(root.join("logs"))?;
    let out = std::fs::File::create(&c.log)?;
    let err = std::fs::File::create(c.log.with_extension("log.err"))?;
    let mut cmd = std::process::Command::new(&c.exe);
    // Only our switches: none taken over from the launcher's own environment (as launch.ps1 does).
    for (k, _) in std::env::vars_os().filter_map(|(k, v)| Some((k.into_string().ok()?, v))) {
        if k.to_ascii_uppercase().starts_with("LARP_") || k.to_ascii_uppercase().starts_with("REVIVED_") {
            cmd.env_remove(k);
        }
    }
    cmd.args(&c.args)
        .current_dir(root)
        .envs(c.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdout(out)
        .stderr(err)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
}

#[cfg(not(windows))]
pub fn start_direct(root: &Path, d: &Direct) -> std::io::Result<std::process::Child> {
    direct_command(root, d).map_err(std::io::Error::other)?;
    Err(std::io::Error::other("larp runs on Windows only"))
}

/// larp with no mods at all (`LARP_NO_MODS=1`): the plain game, ReVIved not loaded.
pub fn start_plain(root: &Path, console: Console) -> std::io::Result<std::process::Child> {
    let d = Direct {
        console,
        data_dir: root.join("data"),
        log_name: "play.log".into(),
        env: vec![("LARP_NO_MODS".into(), "1".into())],
    };
    start_direct(root, &d)
}

/// Whether any supported runtime executable (`larp.exe`, `larp-znver5.exe`, `vodka.exe`, `bandaid.exe`) is running now.
pub fn is_running() -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        if let Ok(out) = std::process::Command::new("tasklist")
            .args(["/NH", "/FO", "CSV"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        {
            let lower = String::from_utf8_lossy(&out.stdout).to_ascii_lowercase();
            return ["\"larp.exe\"", "\"larp-znver5.exe\"", "\"vodka.exe\"", "\"bandaid.exe\""]
                .iter()
                .any(|exe| lower.contains(exe));
        }
        false
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_dir_text_forms() {
        assert_eq!(parse_game_dir("G:\\gta6\\GTA6\r\n"), Some(PathBuf::from("G:\\gta6\\GTA6")));
        assert_eq!(parse_game_dir("\u{feff}\"G:\\a b\\\"\r\n"), Some(PathBuf::from("G:\\a b")));
        assert_eq!(parse_game_dir("  \r\n"), None);
    }

    #[test]
    fn checks_a_larp_folder() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        assert!(!check(root).is_larp());
        std::fs::create_dir_all(root.join("bin")).unwrap();
        std::fs::write(root.join("bin/larp.exe"), b"MZ").unwrap();
        std::fs::write(root.join("series-s.cmd"), b"@echo off").unwrap();
        let game = root.join("game");
        std::fs::create_dir_all(&game).unwrap();
        std::fs::write(game.join(GAME_EXE), b"MZ").unwrap();
        write_game_dir(root, &game).unwrap();
        let c = check(root);
        assert!(c.is_larp() && c.has_series_s && !c.has_series_x);
        assert_eq!(c.runtime, RuntimeKind::LarpCity);
        assert_eq!(c.game_dir.as_deref(), Some(game.as_path()));
        assert!(c.game_ok);
        assert_eq!(c.exe_size, 2);
        assert_eq!(root_of(&root.join("bin/larp.exe")), root);
        assert_eq!(root_of(&root.join("series-s.cmd")), root);
        assert_eq!(game_folder_of(&game.join(GAME_EXE)), game);
    }

    #[test]
    fn detects_all_five_runtimes() {
        let t = tempfile::tempdir().unwrap();
        let game = t.path().join("GTA6");
        std::fs::create_dir_all(&game).unwrap();
        std::fs::write(game.join(GAME_EXE), b"MZ").unwrap();

        // 1. LarpCity
        let lc = t.path().join("larpcity");
        std::fs::create_dir_all(lc.join("bin")).unwrap();
        std::fs::write(lc.join("bin/larp.exe"), b"MZ").unwrap();
        std::fs::write(lc.join("series-x.cmd"), b"@echo off").unwrap();
        write_game_dir(&lc, &game).unwrap();
        let c = check(&lc);
        assert!(c.is_larp() && c.runtime == RuntimeKind::LarpCity && c.game_ok);
        assert_eq!(c.mods_dir, lc.join("mods"));
        assert_eq!(c.data_dir, lc.join("data"));

        // 2. larp-more-better (with znver5 + custom data_dir in options.ini)
        let lmb = t.path().join("lmb");
        std::fs::create_dir_all(lmb.join("bin")).unwrap();
        std::fs::write(lmb.join("bin/larp-znver5.exe"), b"MZ").unwrap();
        std::fs::write(lmb.join("ps5-pro.cmd"), b"@echo off").unwrap();
        std::fs::write(lmb.join("options.ini"), "data_dir = custom-data\n").unwrap();
        write_game_dir(&lmb, &game).unwrap();
        let c = check(&lmb);
        assert!(c.is_larp() && c.runtime == RuntimeKind::LarpMoreBetter && c.game_ok);
        assert_eq!(c.exe, lmb.join("bin/larp-znver5.exe"));
        assert_eq!(c.data_dir, lmb.join("custom-data"));
        assert_eq!(root_of(&lmb.join("bin/larp-znver5.exe")), lmb);

        // 3. VODKA (with portable launcher-config.json)
        let vk = t.path().join("vodka");
        std::fs::create_dir_all(&vk).unwrap();
        std::fs::write(vk.join("vodka.exe"), b"MZ").unwrap();
        let v_data = vk.join("vdata");
        let v_mods = vk.join("vmods");
        let cfg = serde_json::json!({
            "paths": {
                "game_dir": game.to_string_lossy(),
                "data_dir": v_data.to_string_lossy(),
                "mods_dir": v_mods.to_string_lossy()
            }
        });
        std::fs::write(vk.join("launcher-config.json"), cfg.to_string()).unwrap();
        let c = check(&vk);
        assert!(c.is_larp() && c.runtime == RuntimeKind::Vodka && c.game_ok);
        assert_eq!(c.data_dir, v_data);
        assert_eq!(c.mods_dir, v_mods);
        assert_eq!(root_of(&vk.join("vodka.exe")), vk);

        // 4. Nerr (`runtime\bin\larp.exe`, `runtime\mods`, `runtime\data`)
        let nr = t.path().join("nerr");
        std::fs::create_dir_all(nr.join("runtime/bin")).unwrap();
        std::fs::write(nr.join("runtime/bin/larp.exe"), b"MZ").unwrap();
        write_game_dir(&nr, &game).unwrap();
        let c = check(&nr);
        assert!(c.is_larp() && c.runtime == RuntimeKind::Nerr && c.game_ok);
        assert_eq!(c.mods_dir, nr.join("runtime/mods"));
        assert_eq!(c.data_dir, nr.join("runtime/data"));
        assert_eq!(root_of(&nr.join("runtime/bin/larp.exe")), nr);
        assert_eq!(root_of(&nr.join("runtime")), nr);

        // 5. Bandaid (`bin\bandaid.exe` + full exe path in game-dir.txt + custom data_dir)
        let bd = t.path().join("bandaid");
        std::fs::create_dir_all(bd.join("bin")).unwrap();
        std::fs::write(bd.join("bin/bandaid.exe"), b"MZ").unwrap();
        std::fs::write(bd.join("game-dir.txt"), format!("{}\r\n", game.join(GAME_EXE).display())).unwrap();
        std::fs::write(bd.join("options.ini"), "data_dir = bd-data\n").unwrap();
        let c = check(&bd);
        assert!(c.is_larp() && c.runtime == RuntimeKind::Bandaid && c.game_ok);
        assert_eq!(c.game_dir.as_deref(), Some(game.as_path()));
        assert_eq!(c.data_dir, bd.join("bd-data"));
        assert_eq!(c.mods_dir, bd.join("mods"));
        assert_eq!(root_of(&bd.join("bin/bandaid.exe")), bd);
    }

    #[test]
    fn options_like_launch_ps1() {
        assert_eq!(parse_options("").unwrap(), Options { frame_rate: "60".into(), stream_budget: "default".into() });
        let o = parse_options("; c\nframe_rate = 30 ; x\nSTREAM_BUDGET=2000\n").unwrap();
        assert_eq!((o.frame_rate.as_str(), o.stream_budget.as_str()), ("30", "2000"));
        assert!(parse_options("frame_rate = 45").is_err());
        assert!(parse_options("stream_budget = 0100").is_err());
        assert!(parse_options("vsync = 1").is_err());
    }

    #[test]
    fn direct_matches_launch_ps1() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        write_game_dir(root, Path::new("G:\\gta6")).unwrap();
        std::fs::write(root.join("options.ini"), "frame_rate = 40\nstream_budget = 1500\n").unwrap();
        let d = Direct {
            console: Console::SeriesS,
            data_dir: root.join("data-p2"),
            log_name: "play-2.log".into(),
            env: vec![("LARP_TRAINER".into(), "0".into()), ("REVIVED_NAME".into(), "p2".into())],
        };
        let c = direct_command(root, &d).unwrap();
        assert_eq!(c.args[0], "run");
        assert!(c.args[1].ends_with(GAME_EXE));
        assert_eq!(&c.args[2..], ["--execute", "--console", "series-s", "--stream-budget", "1500", "--", "-skipToIIS"]);
        let get = |k: &str| c.env.iter().filter(|(e, _)| e == k).map(|(_, v)| v.clone()).collect::<Vec<_>>();
        assert_eq!(get("LARP_FRAME_RATE"), ["40"]);
        assert_eq!(get("LARP_TRAINER"), ["0"]);
        assert_eq!(get("REVIVED_NAME"), ["p2"]);
        assert!(get("LARP_DATA_DIR")[0].ends_with("data-p2"));
        assert!(c.log.ends_with("play-2.log"));
        let x = direct_command(root, &Direct { console: Console::SeriesX, data_dir: root.join("data"), ..Default::default() }).unwrap();
        assert!(!x.args.contains(&"--console".to_string()) && x.log.ends_with("play.log"));
    }
}
