use std::{
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

use crate::{
    config::{self, Config, GAME_EXE},
    engine::Engine,
    hardware::Hardware,
    settings::{self, DEFAULT, SETTINGS, Values},
};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Play,
    Shaders,
    Profile,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Self::Play => "Play",
            Self::Shaders => "Prepare Shaders",
            Self::Profile => "NVIDIA Shader Profile",
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Status {
    kind: Kind,
    active: bool,
    message: String,
    done: Option<u64>,
    total: Option<u64>,
    failed: bool,
}

#[derive(Serialize, Clone)]
pub struct Line {
    pub source: &'static str,
    pub text: String,
}

#[derive(Default)]
struct Active {
    kind: Option<Kind>,
    child: Option<Child>,
    /// The new engine and the game it starts.
    group: Option<crate::engine::Group>,
    cancelled: bool,
}

#[derive(Clone, Default)]
pub struct Runner {
    active: Arc<Mutex<Active>>,
}

pub fn command(path: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(path);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    command
}

fn ps_single_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

#[cfg(windows)]
pub(crate) fn run_nvprofile_elevated(exe: &Path, root: &Path) -> bool {
    let script = format!(
        "$p = Start-Process -FilePath {} -ArgumentList 'nvprofile' -WorkingDirectory {} -Verb RunAs -Wait -PassThru; exit $p.ExitCode",
        ps_single_quote(&exe.to_string_lossy()),
        ps_single_quote(&root.to_string_lossy()),
    );
    command("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &script])
        .status()
        .is_ok_and(|s| s.success() || s.code() == Some(3))
}

#[cfg(not(windows))]
pub(crate) fn run_nvprofile_elevated(_exe: &Path, _root: &Path) -> bool {
    false
}

/// Sees to it that `root/shader-replace/` holds the replacement shaders this build
/// was tested with, before Play or Prepare Shaders (unless the user configured
/// a custom `shader_replace` path). Falls back to existing local shaders if offline.
fn sync_shaders(config: &Config, root: &Path, output: &mut Output) -> Result<()> {
    if !config.paths.shader_replace.as_os_str().is_empty() {
        return Ok(());
    }
    output.message("Checking the replacement shaders…");
    match crate::runtimes::sync_tested_shaders(root, |message, bytes, total| {
        if let Some(total) = total.filter(|&t| t > 0) {
            let pct = (bytes.saturating_mul(100) / total).min(100);
            output.message(format!("{message} ({pct}%)"));
        } else {
            output.message(message);
        }
    }) {
        Ok(crate::runtimes::ShaderSyncOutcome::UpToDate { tag, count }) => {
            output.note(format!(
                "The replacement shaders are the tested ones ({tag}, {count} files)."
            ));
            Ok(())
        }
        Ok(crate::runtimes::ShaderSyncOutcome::Updated {
            previous_tag,
            tag,
            count,
            removed,
        }) => {
            let detail = match previous_tag {
                Some(prev) if prev != tag => format!("{prev} -> {tag}"),
                _ => tag,
            };
            let pruned = if removed > 0 {
                format!(", {removed} retired removed")
            } else {
                String::new()
            };
            output.note(format!(
                "Put the tested replacement shaders in place ({detail}, {count} files{pruned})."
            ));
            Ok(())
        }
        Err(error) => {
            let dir = root.join("shader-replace");
            if crate::runtimes::has_local_shaders(&dir) {
                output.note(format!(
                    "Warning: could not put the tested replacement shaders in place ({error:#}); going on with those in shader-replace/."
                ));
                Ok(())
            } else {
                anyhow::bail!(
                    "Missing 'shader-replace' folder next to vodka.exe ({}) and could not download the replacement shaders: {error:#}",
                    dir.display()
                );
            }
        }
    }
}

/// Warns in the launcher console before Play / Prepare Shaders when foreign
/// files (such as Victory/ReVictory or LarpCity shader packs) are mixed into
/// VODKA's `shader-replace/` folder.
fn warn_foreign_shaders(config: &Config, root: &Path, output: &mut Output) {
    let Some(dir) = crate::pcsetup::resolve_shader_replace_dir(config, root) else {
        return;
    };
    let audit = crate::pcsetup::audit_shader_replace(&dir);
    if audit.foreign_files.is_empty() {
        return;
    }
    let marker = if audit.has_victory_marker {
        " (Victory / ReVictory shader pack detected)"
    } else {
        ""
    };
    output.note(&format!(
        "Warning: found {} foreign file(s) in shader-replace{marker} — foreign shader packs can cause missing pipelines or a black 3D world. Open PC Setup -> Remove foreign shaders to clean it.",
        audit.foreign_files.len(),
    ));
}

/// Silently ensures the NVIDIA driver shader-heap profile is registered for
/// `vodka.exe` before launching Play; prompts UAC once only when exit code 2
/// indicates the profile needs administrator privileges to be created/updated.
fn ensure_nvprofile(exe: &Path, root: &Path, output: &mut Output) {
    let is_nvidia = crate::hardware::detect()
        .gpu
        .is_some_and(|gpu| gpu.to_ascii_lowercase().contains("nvidia"));
    if !is_nvidia || !exe.is_file() {
        return;
    }
    let Ok(status) = command(exe).current_dir(root).arg("nvprofile").status() else {
        return;
    };
    if status.code() == Some(2) {
        output.message("Applying NVIDIA driver shader profile (UAC prompt)…");
        output.note("NVIDIA driver shader heap profile needs one-time administrator approval.");
        if run_nvprofile_elevated(exe, root) {
            output.note("NVIDIA driver shader heap profile applied.");
        } else {
            output.note("Skipped NVIDIA driver shader heap profile (elevation canceled or failed); continuing launch.");
        }
    }
}

pub fn runtime_dir(exe: &Path) -> Result<PathBuf> {
    config::validate_path("larpExe", exe)?;
    Ok(exe
        .parent()
        .context("The LARP executable needs a parent directory")?
        .to_owned())
}

fn resolve_runtime_dir(root: &Path, game_dir: &Path, subdir: &str, marker: &str) -> Option<PathBuf> {
    [root.join(subdir), game_dir.join("bin").join(subdir)]
        .into_iter()
        .find(|dir| dir.join(marker).is_file())
}

fn resolve_mfg_unlocker(
    root: &Path,
    game_dir: &Path,
    launch: &config::LaunchOptions,
    streamline_present: bool,
) -> Result<Option<PathBuf>> {
    if !launch.use_mfg_unlocker || !streamline_present {
        return Ok(None);
    }
    if !launch.mfg_unlocker.as_os_str().is_empty() {
        config::validate_path("mfgUnlocker", &launch.mfg_unlocker)?;
        return Ok(Some(launch.mfg_unlocker.clone()));
    }
    Ok([
        root.join("mfg").join("MFGUnlocker.dll"),
        game_dir.join("bin").join("mfg").join("MFGUnlocker.dll"),
    ]
    .into_iter()
    .find(|file| file.is_file()))
}

/// The MFG Unlocker's overlay settings, beside the working directory.
const MFG_UI_INI: &str = "RTX40MFG-UI.ini";

/// `text` (an `RTX40MFG-UI.ini`) with `[Overlay] FirstLaunchMenuShown=1`, so
/// the unlocker does not open its menu over the game on the first start, or
/// `None` when it already says so. Users still open it with its hotkey.
fn mfg_menu_marked_seen(text: &str) -> Option<String> {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let mut section = String::new();
    let mut overlay_end = None;
    for (i, line) in lines.iter_mut().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            section = trimmed.to_ascii_lowercase();
            continue;
        }
        if section == "[overlay]" {
            overlay_end = Some(i + 1);
            if let Some((key, value)) = trimmed.split_once('=') {
                if key.trim().eq_ignore_ascii_case("FirstLaunchMenuShown") {
                    if value.trim() == "1" {
                        return None;
                    }
                    *line = "FirstLaunchMenuShown=1".to_owned();
                    return Some(lines.join("\r\n") + "\r\n");
                }
            }
        }
    }
    match overlay_end.or_else(|| lines.iter().position(|l| l.trim().eq_ignore_ascii_case("[overlay]")).map(|i| i + 1)) {
        Some(at) => lines.insert(at, "FirstLaunchMenuShown=1".to_owned()),
        None => {
            if lines.last().is_some_and(|l| !l.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push("[Overlay]".to_owned());
            lines.push("FirstLaunchMenuShown=1".to_owned());
        }
    }
    Some(lines.join("\r\n") + "\r\n")
}

fn overlay_theme_env(theme: &config::Theme) -> String {
    let mut parts = Vec::with_capacity(1 + theme.colors.len());
    parts.push(theme.preset.clone());
    for (key, value) in &theme.colors {
        parts.push(format!("{key}={value}"));
    }
    parts.join(";")
}

/// The `LARP_*` variables `prepare_command` sets (or leaves unset on purpose) from the
/// launcher's settings. The settings page's own launch keys (`SETTINGS` entries with an `env`,
/// such as `LARP_RESOLUTION`) are managed too, through [`is_managed_larp_env`].
const MANAGED_LARP_ENV_KEYS: &[&str] = &[
    "LARP_LOG",
    "LARP_DIAGNOSTIC",
    "LARP_CRASH_LOG",
    "LARP_CRASH_DUMP_DIR",
    "LARP_D3D12_DRED",
    "LARP_D3D12_DEBUG",
    "LARP_STALL_S",
    "LARP_GAME_DIR",
    "LARP_CACHE_DIR",
    "LARP_SHADER_REPLACE",
    "LARP_DATA_DIR",
    "LARP_DLSS_PATH",
    "LARP_FSR_PATH",
    "LARP_XESS_PATH",
    "LARP_STREAMLINE_DIR",
    "LARP_MNK_BINDINGS",
    "LARP_OVERLAY_THEME",
    "LARP_OVERLAY_LANG",
    "LARP_XESS_FG",
    "LARP_MFG_UNLOCKER",
    "LARP_DLSS_PRESET",
    "LARP_DLSS_INT8",
    "LARP_DLSS_INT8_DIR",
    "LARP_OWNED",
    "LARP_RT",
    "LARP_SUBRENDER_WORKERS",
    "LARP_PIPELINE_WORKERS",
    "LARP_LAZY_PIPELINES",
    "LARP_PERF_OVERLAY",
    "LARP_PRELOAD_NO_DEPTH",
    "LARP_HIDE_PIPELINE_BANNER",
    "LARP_GAME_LANGUAGE",
    "LARP_ULTRAWIDE",
    "LARP_NATIVE_RENDER",
    "LARP_ALIAS_TILED",
    "LARP_ANISOTROPY",
    "LARP_CARD_HEAP_MB",
    "LARP_TEX_BLOCK_MB",
    "LARP_RESIDENCY_ORDER",
    "LARP_FSR_RECOVERY",
    "LARP_FSR_FG_PROXY",
    "LARP_NO_TEARING",
    "LARP_VSYNC",
    "LARP_ASYNC_COMPUTE",
    "LARP_WEATHER_FIX",
    "LARP_DS_TRIGGERS",
    "LARP_DS_HAPTICS",
    "LARP_DS_TRIGGER_STRENGTH",
    "LARP_DS_LIGHTBAR",
    "LARP_MIP_BIAS",
    "LARP_KEPT_MIPS_MB",
    "LARP_DSTORAGE_CACHE_GB",
    "LARP_SKIP_INTRO",
    "LARP_NO_MODS",
    "LARP_SCRIPT_HOOKS",
];

/// A `LARP_*` variable (its name in upper case) the launcher owns: cleared before each launch
/// so a value from an earlier run or the launcher's own environment cannot leak into this one.
/// Any other `LARP_*` variable is a user's diagnostic or tuning override and passes through.
fn is_managed_larp_env(upper_name: &str) -> bool {
    MANAGED_LARP_ENV_KEYS.contains(&upper_name)
        || SETTINGS
            .iter()
            .filter_map(|def| def.env)
            .any(|key| key.eq_ignore_ascii_case(upper_name))
}

// Off alone leaves the title's own two-thirds render scale intact. Only
// activate the 1:1 path for an explicit, supported combination of settings.
// Frame generation takes its depth and motion from the upscaler's dispatch, so
// with it the 1:1 picture goes through FSR at a native scale instead of off.
fn native_1080(launch: &config::LaunchOptions, settings: &Values) -> Option<&'static str> {
    let is = |key: &str, value: &str| settings.get(key).is_some_and(|s| s == value);
    if launch.resolution != "1920x1080" || launch.ultrawide {
        None
    } else if is("upscaler", "off") && is("scaling_mode", "1/1") {
        Some("off")
    } else if launch.console == "series-s" && is("upscaler", "fsr") && is("upscaler_mode", "native") {
        Some("fsr")
    } else {
        None
    }
}

/// The 1080p profiles the memory options below were measured with: the native
/// one and FSR's on a Series S.
fn tested_1080(launch: &config::LaunchOptions, settings: &Values) -> bool {
    native_1080(launch, settings).is_some()
        || launch.resolution == "1920x1080" && !launch.ultrawide && launch.console == "series-s"
            && settings.get("upscaler").is_some_and(|s| s == "fsr")
}

// Only the tested Quality + 2x profile uses the tighter streaming target.
fn guard_fsr_quality(launch: &config::LaunchOptions, settings: &Values) -> bool {
    let is = |k: &str, v: &str| settings.get(k).is_some_and(|s| s == v);
    tested_1080(launch, settings)
        && is("upscaler", "fsr")
        && is("upscaler_mode", "quality")
        && is("frame_generation", "2x")
        && is("frame_generator", "fsr")
}

fn prepare_command(config: &Config, root: &Path, kind: Kind) -> Result<Command> {
    let paths = &config.paths;
    ensure!(
        !config::is_launcher_exe(&paths.larp_exe),
        "VODKA Executable is set to vodka-launcher.exe (the launcher itself). Select vodka.exe in Settings -> Game & Paths."
    );
    let mut child = command(&paths.larp_exe);
    child.current_dir(root);
    child
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    // Clear only the launcher's own `LARP_*` keys: user overrides such as
    // `LARP_PIPELINE_WORKERS` or `LARP_RT_FAST_TRACE` reach the game (#57, #66).
    for (key, _) in std::env::vars_os() {
        let name = key.to_string_lossy().to_ascii_uppercase();
        if is_managed_larp_env(&name) {
            child.env_remove(key);
        }
    }
    // Upgrade GT(a): the same command serves Vodka Continued. What was measured with the Classic engine only is left
    // out for it: it decides those things itself.
    let continued = crate::continued::is(&paths.larp_exe);
    let diag = config.launch.diagnostic_mode;
    child
        .env("LARP_LOG", if diag { "info,larp=debug" } else { "info" })
        .env("NO_COLOR", "1")
        .env("RUST_BACKTRACE", if diag { "full" } else { "1" });
    if diag {
        child
            .env("LARP_DIAGNOSTIC", "1")
            .env("LARP_D3D12_DRED", "1")
            .env("LARP_D3D12_DEBUG", "1")
            .env("LARP_STALL_S", "10");
    }
    if let Ok(data) = config::data_dir(&paths.data_dir) {
        child.env("LARP_CRASH_LOG", data.join("7952987A").join("crashes.log"));
    }
    if kind == Kind::Profile {
        return Ok(child);
    }

    config::validate_path("gameDir", &paths.game_dir)?;
    config::validate_path("cacheDir", &paths.cache_dir)?;
    config::validate_path("shaderReplace", &paths.shader_replace)?;

    fs::create_dir_all(&paths.cache_dir).context("Creating the shader cache directory")?;
    child
        .env("LARP_GAME_DIR", &paths.game_dir)
        .env("LARP_CACHE_DIR", &paths.cache_dir);
    let shader_replace = if !paths.shader_replace.as_os_str().is_empty() {
        if !paths.shader_replace.is_dir() {
            anyhow::bail!(
                "The configured shader-replace folder does not exist: {}. Install the replacement shaders on the Runtimes page or fix Shader Replacements in Settings -> Advanced.",
                paths.shader_replace.display()
            );
        }
        paths.shader_replace.clone()
    } else {
        // Automatic bundled `shader-replace/` is checked on launch.
        root.join("shader-replace")
    };
    child.env("LARP_SHADER_REPLACE", shader_replace);
    if let Some(workers) = config.launch.pipeline_workers {
        child.env("LARP_PIPELINE_WORKERS", workers.to_string());
    }
    if kind == Kind::Shaders {
        return Ok(child);
    }

    // A bindings.ini path kept in the config whose file is gone (a fresh install over the same
    // folder, or the file deleted) gets the default bindings written back, or else the
    // automatic location below, rather than refusing to start (#66). A path that names an
    // existing file of another kind is still refused.
    let configured_bindings = if paths.bindings.as_os_str().is_empty() {
        None
    } else {
        let is_ini = paths
            .bindings
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("ini"));
        if is_ini && !paths.bindings.exists() {
            match crate::bindings::save(&paths.bindings, crate::bindings::Bindings::default()) {
                Ok(_) => eprintln!(
                    "bindings.ini was missing at {}: wrote the default bindings there",
                    paths.bindings.display()
                ),
                Err(error) => eprintln!(
                    "bindings.ini was missing at {} and could not be written ({error:#}): using the automatic location",
                    paths.bindings.display()
                ),
            }
        }
        if paths.bindings.exists() {
            config::validate_path("bindings", &paths.bindings)?;
            Some(paths.bindings.clone())
        } else {
            None
        }
    };
    let data = config::data_dir(&paths.data_dir)?;
    child.env("LARP_DATA_DIR", data);
    let dlss_dir = resolve_runtime_dir(root, &paths.game_dir, "dlss", "nvngx_dlss.dll")
        .unwrap_or_else(|| root.join("dlss"));
    let fsr_dir = resolve_runtime_dir(
        root,
        &paths.game_dir,
        "fsr",
        "amd_fidelityfx_loader_dx12.dll",
    )
    .unwrap_or_else(|| root.join("fsr"));
    let xess_dir = resolve_runtime_dir(root, &paths.game_dir, "xess", "libxess.dll")
        .or_else(|| resolve_runtime_dir(root, &paths.game_dir, "xess", "libxess_fg.dll"))
        .unwrap_or_else(|| root.join("xess"));
    let streamline_dir =
        resolve_runtime_dir(root, &paths.game_dir, "streamline", "sl.interposer.dll");
    child
        .env("LARP_DLSS_PATH", dlss_dir)
        .env("LARP_FSR_PATH", fsr_dir)
        .env("LARP_XESS_PATH", &xess_dir);
    if let Some(ref dir) = streamline_dir {
        child.env("LARP_STREAMLINE_DIR", dir);
    }
    let bindings_file = if let Some(configured) = configured_bindings {
        Some(configured)
    } else {
        let candidate = paths.game_dir.join("bindings.ini");
        if candidate.is_file() {
            Some(candidate)
        } else if crate::bindings::save(&candidate, crate::bindings::Bindings::default()).is_ok() {
            Some(candidate)
        } else {
            let fallback = paths.data_dir.join("bindings.ini");
            if fallback.is_file()
                || crate::bindings::save(&fallback, crate::bindings::Bindings::default()).is_ok()
            {
                Some(fallback)
            } else {
                None
            }
        }
    };
    if let Some(bindings) = bindings_file {
        child.env("LARP_MNK_BINDINGS", bindings);
    }
    child.env("LARP_OVERLAY_THEME", overlay_theme_env(&config.theme));
    if !config.launch.overlay_language.is_empty() && config.launch.overlay_language != "auto" {
        child.env("LARP_OVERLAY_LANG", &config.launch.overlay_language);
    } else if config.language.len() >= 2 && config.language[..2].eq_ignore_ascii_case("zh") {
        child.env("LARP_OVERLAY_LANG", &config.language);
    }

    let launch = &config.launch;
    let saved_settings = crate::settings::load(&paths.data_dir).unwrap_or_default();
    let native = native_1080(launch, &saved_settings).filter(|_| !continued);
    if let Some(upscaler) = native {
        child.env("LARP_UPSCALER", upscaler).env("LARP_NATIVE_RENDER", "1");
        if upscaler == "off" {
            child.env("LARP_FRAME_GENERATION", "off");
        }
    }
    let native = native.is_some();
    let xess_fg_mult = if !native && saved_settings
        .get("frame_generator")
        .map(String::as_str)
        == Some("xess")
    {
        match saved_settings.get("frame_generation").map(String::as_str) {
            Some("2x") => Some("2"),
            Some("3x") => Some("3"),
            Some("4x") => Some("4"),
            _ => None,
        }
    } else {
        None
    };
    if let Some(mult) = xess_fg_mult {
        child.env("LARP_XESS_FG", mult);
    } else if !native && let Some(mfg) =
        resolve_mfg_unlocker(root, &paths.game_dir, launch, streamline_dir.is_some())?
    {
        child.env("LARP_MFG_UNLOCKER", mfg);
        // VODKA already configures the unlocker: keep its first-launch menu closed.
        let ini = root.join(MFG_UI_INI);
        let text = fs::read_to_string(&ini).unwrap_or_default();
        if let Some(seen) = mfg_menu_marked_seen(&text) {
            if let Err(error) = fs::write(&ini, seen) {
                eprintln!("could not write {}: {error}", ini.display());
            }
        }
    }
    if launch.resolution != DEFAULT {
        let resolution = SETTINGS.iter().find(|def| def.key == "resolution").unwrap();
        child.env(resolution.env.unwrap(), &launch.resolution);
    }
    if launch.dlss_preset != DEFAULT {
        child.env("LARP_DLSS_PRESET", &launch.dlss_preset);
    }
    if launch.dlss_int8 != "off" {
        let dir = resolve_runtime_dir(root, &paths.game_dir, "dlss-int8", "dlssg_sm86.dll")
            .unwrap_or_else(|| root.join("dlss-int8"));
        child
            .env("LARP_DLSS_INT8", &launch.dlss_int8)
            .env("LARP_DLSS_INT8_DIR", dir);
    }
    let owned = [
        (launch.ultimate_edition, "9PN4LLBR8RCH"),
        (launch.vice_city_pack, "9PLVSSH8849X"),
    ]
    .into_iter()
    .filter_map(|(owned, id)| owned.then_some(id))
    .collect::<Vec<_>>();
    if !owned.is_empty() {
        child.env("LARP_OWNED", owned.join(","));
    }

    // Upgrade GT(a): the chosen ray tracing mode (`config::RT_MODES`). `lite` turns the
    // title's own ray tracing work down through its settings (`settings::RT_FIELDS`),
    // written before every start; the host always traces (`LARP_RT=hardware`).
    let rt_mode = if crate::config::RT_MODES.contains(&launch.rt.as_str()) {
        launch.rt.as_str()
    } else {
        crate::config::DEFAULT_RT
    };
    // (Tried and measured, not kept: `LARP_FSR_FG_PROXY=0` with frame generation off, so the
    // layer's own swap chain presents instead of AMD's: the same fps within noise and more
    // frames held at present, 42 against 24.)
    if let Ok(dir) = config::data_dir(&paths.data_dir)
        && let Err(error) = crate::settings::save(&dir, &crate::settings::rt_values(rt_mode))
    {
        eprintln!("could not write the ray tracing settings: {error:#}");
    }
    child
        .env("LARP_RT", "hardware")
        .env(
            "LARP_PERF_OVERLAY",
            match (launch.perf_overlay, launch.perf_overlay_style.as_str()) {
                (false, _) => "0",
                (true, "full") => "1",
                (true, "compact") => "mini",
                (true, _) if continued => "mini",
                (true, _) => "top",
            },
        )
        .env("LARP_ULTRAWIDE", if launch.ultrawide { "1" } else { "0" });
    if !continued {
        child
            .env("LARP_SUBRENDER_WORKERS", launch.subrender_workers.to_string())
            .env("LARP_LAZY_PIPELINES", if launch.lazy_pipelines { "1" } else { "0" });
    }
    // Upgrade GT(a): on a card under 10 GB keep only the pipelines a frame
    // has drawn before (measured on an RX 6650 XT: about 120 MB of the
    // card's memory and 1 GB of RAM back, the same frame rate). A custom
    // LARP_PRELOAD_NO_DEPTH below still wins.
    let hw = crate::hardware::detect();
    // Keep the new memory policy local to the tested profiles and adapter.
    // The core still checks heap tier and tiled resource support.
    let tested_card = !continued
        && hw.vendor_id == Some(0x1002)
        && hw.gpu.as_deref().is_some_and(|name| name.contains("6650 XT"));
    let recover = tested_card && guard_fsr_quality(launch, &saved_settings);
    if tested_card && tested_1080(launch, &saved_settings) {
        child.env("LARP_ALIAS_TILED", "1")
            .env("LARP_ANISOTROPY", "0")
            .env("LARP_CARD_HEAP_MB", if recover { "8" } else { "16" })
            .env("LARP_TEX_BLOCK_MB", if recover { "16" } else { "32" })
            .env("LARP_RESIDENCY_ORDER", "1");
    }
    if !continued && hw.vram_bytes.is_some_and(|b| (b as u64) < (10u64 << 30)) {
        child.env("LARP_PRELOAD_NO_DEPTH", "drawn");
    }
    if recover {
        // Keep FSR interpolation but present on the layer's queue. Do not
        // retain the whole prior playthrough's graphics PSOs at startup.
        child.env("LARP_FSR_RECOVERY", "1")
            .env("LARP_FSR_FG_PROXY", "0")
            .env("LARP_PRELOAD_NO_DEPTH", "off")
            .env("LARP_KEPT_MIPS_MB", "32");
    }
    if launch.hide_pipeline_banner {
        child.env("LARP_HIDE_PIPELINE_BANNER", "1");
    }
    if !launch.game_language.is_empty() && launch.game_language != "auto" {
        child.env("LARP_GAME_LANGUAGE", &launch.game_language);
    }
    if !launch.allow_tearing {
        child.env("LARP_NO_TEARING", "1");
    }
    if launch.vsync {
        child.env("LARP_VSYNC", "1");
    }
    if !launch.async_compute {
        child.env("LARP_ASYNC_COMPUTE", "0");
    }
    if launch.weather_fix {
        child.env("LARP_WEATHER_FIX", "1");
    }
    // DualSense: left unset when on, so they turn on only while a PlayStation
    // pad is connected (`1` would force the PS5 rumble curve on Xbox pads too).
    if !launch.ds_triggers {
        child.env("LARP_DS_TRIGGERS", "0");
    }
    if !launch.ds_haptics {
        child.env("LARP_DS_HAPTICS", "0");
    }
    if matches!(launch.ds_trigger_strength.as_str(), "strong" | "medium" | "weak" | "off") {
        child.env("LARP_DS_TRIGGER_STRENGTH", &launch.ds_trigger_strength);
    }
    if launch.ds_lightbar != "dynamic" && !launch.ds_lightbar.is_empty() {
        child.env("LARP_DS_LIGHTBAR", &launch.ds_lightbar);
    }
    if let Some(bias) = launch.mip_bias {
        child.env("LARP_MIP_BIAS", bias.to_string());
    }
    if let Some(mb) = launch.kept_mips_mb {
        child.env("LARP_KEPT_MIPS_MB", mb.to_string());
    }
    if let Some(cap) = launch.dstorage_cache_gb {
        child.env("LARP_DSTORAGE_CACHE_GB", cap.to_string());
    }
    if !config.mods.enabled {
        child.env("LARP_NO_MODS", "1");
    } else {
        let active_hooks: Vec<&Path> = config
            .mods
            .script_hooks
            .iter()
            .filter(|h| h.enabled && h.path.is_file())
            .map(|h| h.path.as_path())
            .collect();
        if !active_hooks.is_empty()
            && let Ok(joined) = std::env::join_paths(&active_hooks)
        {
            child.env("LARP_SCRIPT_HOOKS", joined);
        }
    }
    if continued {
        crate::continued::environment(&mut child, config, root);
    }

    child
        .arg("run")
        .arg(paths.game_dir.join(GAME_EXE))
        .arg("--execute")
        .args(["--console", &launch.console]);
    for (flag, value) in [
        // Only category targets change. Retain the native admission pool so
        // that required map, phone and mission loads can still complete.
        ("--stream-budget", launch.stream_budget.or(recover.then_some(1536))),
        ("--card-budget", launch.card_budget),
    ] {
        if let Some(value) = value {
            child.arg(flag).arg(value.to_string());
        }
    }
    child.arg("--");
    if launch.skip_intro {
        // -skipToIIS passes the startup logos; LARP_SKIP_INTRO also skips the
        // intro movie (MiniXS's Bink skipper, GPL-3.0).
        child.env("LARP_SKIP_INTRO", "1");
        child.arg("-skipToIIS");
    }
    for (key, value) in &launch.custom_env {
        child.env(key, value);
    }
    Ok(child)
}

/// An engine's command, and the configuration it runs with.
fn start_of(engine: Engine, config: &Config, root: &Path, hw: &Hardware, kind: Kind) -> Result<(Config, Command)> {
    Ok(match engine {
        Engine::Amd => (config.clone(), crate::engine::command(config, root, hw)?),
        Engine::Continued => {
            let own = crate::continued::config(config, root)?;
            let command = prepare_command(&own, root, kind)?;
            (own, command)
        }
        Engine::Classic => (config.clone(), prepare_command(config, root, kind)?),
    })
}

/// Makes a command of [`Kind::Shaders`] prepare them.
fn prepare_shaders(child: &mut Command, config: &Config) {
    if crate::continued::is(&config.paths.larp_exe) {
        crate::continued::prepare(child, config);
    } else {
        child.arg("prepare-shaders").arg(&config.paths.game_dir).arg("--pipelines");
    }
    if let Some(workers) = config.launch.pipeline_workers {
        child.arg("--jobs").arg(workers.to_string());
    }
}

fn progress(text: &str) -> Option<(u64, u64)> {
    let text = text.trim();
    if let Some(rest) = text.strip_prefix("PROGRESS ") {
        let (done, total) = rest.split_whitespace().next()?.split_once('/')?;
        let (done, total): (u64, u64) = (done.parse().ok()?, total.parse().ok()?);
        return (total > 0).then_some((done.min(total), total));
    }
    if let Some(rest) = text.strip_prefix("programs ") {
        let (done, total) = rest.trim().split_once(" translated of ")?;
        let (done, total): (u64, u64) = (
            done.parse().ok()?,
            total.split_whitespace().next()?.parse().ok()?,
        );
        return (total > 0).then_some((done.min(total), total));
    }
    None
}

fn read_lines(stream: impl Read, source: &'static str, output: mpsc::Sender<Line>) {
    let mut reader = BufReader::new(stream);
    let mut bytes = Vec::new();
    loop {
        bytes.clear();
        match reader.read_until(b'\n', &mut bytes) {
            Ok(0) => break,
            Ok(_) => {
                let text = String::from_utf8_lossy(&bytes)
                    .trim_end_matches(['\n', '\r'])
                    .to_owned();
                if output.send(Line { source, text }).is_err() {
                    break;
                }
            }
            Err(error) => {
                let _ = output.send(Line {
                    source,
                    text: format!("Reading process output: {error}"),
                });
                break;
            }
        }
    }
}

struct RunReport {
    exit: ExitStatus,
    unknown_prepare: bool,
    compatibility_mode: bool,
    /// The first Rust panic VODKA printed (`panicked at <file>:<line>`), if any.
    panic: Option<String>,
    /// VODKA's own crash report lines (`larp: unhandled exception …` and the
    /// `title said:` lines after it), when the run ended on a fault.
    fault: Vec<String>,
    /// The new engine said that the card stopped answering.
    card_lost: bool,
}

struct Output {
    app: AppHandle,
    log: File,
    started_at: Instant,
    status: Status,
}

impl Output {
    fn message(&mut self, message: impl Into<String>) {
        self.status.message = message.into();
        let _ = self.app.emit("process-status", &self.status);
    }

    fn lines(&mut self, lines: &[Line]) {
        let elapsed = self.started_at.elapsed().as_secs_f64();
        for line in lines {
            let _ = writeln!(self.log, "[+{elapsed:08.3}s] [{}] {}", line.source, line.text);
        }
        let _ = self.log.flush();
        let _ = self.app.emit("process-log", lines);
    }

    fn log_only(&mut self, text: &str) {
        let elapsed = self.started_at.elapsed().as_secs_f64();
        for line in text.lines() {
            let _ = writeln!(self.log, "[+{elapsed:08.3}s] [launcher] {line}");
        }
        let _ = self.log.flush();
    }

    fn note(&mut self, text: impl Into<String>) {
        self.lines(&[Line {
            source: "launcher",
            text: text.into(),
        }]);
    }
}

impl Runner {
    pub fn busy(&self) -> bool {
        self.active.lock().unwrap().kind.is_some()
    }

    pub fn stop(&self) -> Result<()> {
        let mut active = self.active.lock().unwrap();
        if active.kind.is_some() {
            active.cancelled = true;
            if let Some(group) = &active.group {
                group.end()?;
            }
            if let Some(child) = active.child.as_mut()
                && child.try_wait()?.is_none()
            {
                child.kill().context("Stopping vodka.exe")?;
            }
        }
        Ok(())
    }

    pub fn start(
        &self,
        app: AppHandle,
        base: &Path,
        mut config: Config,
        kind: Kind,
        changes: Values,
    ) -> Result<()> {
        let mut active = self.active.lock().unwrap();
        ensure!(active.kind.is_none(), "An operation is already running");
        config.validate()?;
        if matches!(kind, Kind::Play | Kind::Shaders) {
            let hw = crate::hardware::detect();
            if hw.vendor_id == Some(0x1002) && !hw.amd_driver_ok {
                let detected = hw
                    .amd_driver
                    .as_deref()
                    .map(|v| format!("Adrenalin {v}"))
                    .unwrap_or_else(|| "unknown version".to_owned());
                anyhow::bail!(
                    "AMD Adrenalin {} or newer is required to launch (detected: {detected}). Please update your AMD graphics driver first.",
                    hw.min_amd_driver
                );
            }
            if kind == Kind::Play && !config.launch.graphics_override {
                let max_tier = crate::presets::Tier::from_id(hw.max_preset)
                    .unwrap_or(crate::presets::Tier::Low);
                let tier = crate::presets::resolve_tier(
                    &config.launch.graphics_preset,
                    max_tier,
                    false,
                );
                crate::presets::apply_to_launch(tier, &mut config.launch);
                let enforced = crate::presets::enforced_settings(tier);
                settings::save(&config.paths.data_dir, &enforced)?;
            } else if kind == Kind::Play {
                settings::save(&config.paths.data_dir, &changes)?;
            }
        }
        let root = runtime_dir(&config.paths.larp_exe)?;
        // Upgrade GT(a): the engine for this card (`engine`). The AMD one prepares its shaders inside Play, so the
        // other operations are the Classic engine's there.
        let hw = crate::hardware::detect();
        let mut engine = crate::engine::chosen(&config, &hw);
        if engine == Engine::Amd && kind != Kind::Play {
            engine = Engine::Classic;
        }
        ensure!(!crate::engine::in_use(&root), "The game is still running. Close it first.");
        // The engine is fetched first where it is missing or another version is there. Until then, and if that fails,
        // the one that is there starts, or else the Classic engine.
        let fetch = crate::engine::pack(engine).filter(|pack| pack.wanted(&root)).map(|pack| (pack, engine));
        if fetch.is_some_and(|(pack, _)| !pack.is_there(&root)) {
            engine = Engine::Classic;
        }
        let asked = config;
        let (mut config, mut first) = start_of(engine, &asked, &root, &hw, kind)?;
        // Upgrade GT(a): online Story Co-op (Host starts the server here, Join fetches the host's save).
        let mut coop = if kind == Kind::Play { crate::coop::prepare(base, &root, &asked)? } else { None };
        let safe_marker = base.join(SAFE_START_MARKER);
        let recompile_marker = base.join(UPDATE_RECOMPILE_MARKER);
        let safe_start = kind == Kind::Play && engine != Engine::Amd && safe_marker.is_file();
        let logs = base.join("logs");
        fs::create_dir_all(&logs)?;
        let (coop_env, dumps) = (coop.as_ref().map(|c| c.env.clone()).unwrap_or_default(), logs.clone());
        let dress = move |command: &mut Command| {
            for (key, value) in &coop_env {
                command.env(key, value);
            }
            if safe_start {
                apply_safe_start(command);
            }
            command.env("LARP_CRASH_DUMP_DIR", &dumps);
        };
        dress(&mut first);
        let log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(logs.join("launcher.log"))?;
        let mut output = Output {
            app,
            log,
            started_at: Instant::now(),
            status: Status {
                kind,
                active: true,
                message: String::new(),
                done: None,
                total: None,
                failed: false,
            },
        };
        *active = Active {
            kind: Some(kind),
            child: None,
            group: None,
            cancelled: false,
        };
        drop(active);
        let runner = self.clone();
        output.message(format!("Starting {}", kind.label()));
        thread::spawn(move || {
            let unix_now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            let hw = crate::hardware::detect();
            let vram = hw
                .vram_bytes
                .map(|b| format!("{:.1} GB", b as f64 / (1024.0 * 1024.0 * 1024.0)))
                .unwrap_or_else(|| "?".into());
            output.log_only(&format!(
                "==================== SESSION START (unix={unix_now}) ====================\n\
                 launcher: {} (build {})\n\
                 hardware: gpu={} (VRAM {}) | cores={} | os={}\n\
                 options: engine={} console={} res={} rt={} diag={} async_compute={} lazy_pipelines={} workers={} weather_fix={} mfg={}",
                env!("CARGO_PKG_VERSION"),
                env!("VODKA_BUILD_ID"),
                hw.gpu.as_deref().unwrap_or("unknown"),
                vram,
                hw.logical_cores,
                hw.os,
                format!("{engine:?}").to_ascii_lowercase(),
                config.launch.console,
                config.launch.resolution,
                config.launch.rt,
                config.launch.diagnostic_mode,
                config.launch.async_compute,
                config.launch.lazy_pipelines,
                config.launch.subrender_workers,
                config.launch.weather_fix,
                config.launch.use_mfg_unlocker,
            ));
            if let Some((pack, wanted)) = fetch {
                let fetched = runner
                    .fetch(pack, &root, &mut output)
                    .and_then(|()| start_of(wanted, &asked, &root, &hw, kind));
                match fetched {
                    Ok((own, mut command)) => {
                        dress(&mut command);
                        (config, first, engine) = (own, command, wanted);
                    }
                    Err(error) if !runner.active.lock().unwrap().cancelled => {
                        output.note(format!("{error:#}"));
                        output.note("Going on with the engine that is here. The next Play tries again.");
                    }
                    Err(_) => {}
                }
            }
            let new_engine = engine == Engine::Amd;
            let started = if new_engine { crate::engine::exe(&root) } else { config.paths.larp_exe.clone() };
            output.note(format!("{} • {}", kind.label(), started.display()));
            if config.launch.diagnostic_mode {
                output.note("Diagnostic Mode ON: LARP_LOG=info,larp=debug, LARP_D3D12_DRED=1, LARP_D3D12_DEBUG=1, LARP_STALL_S=10, RUST_BACKTRACE=full, minidumps enabled (expect lower FPS).");
            }
            if !config.launch.custom_env.is_empty() {
                let pairs = config
                    .launch
                    .custom_env
                    .iter()
                    .map(|(k, v)| {
                        let upper = k.to_ascii_uppercase();
                        if upper.starts_with("LARP_") {
                            if MANAGED_LARP_ENV_KEYS.contains(&upper.as_str()) {
                                format!("{k}={v} (overrides launcher setting)")
                            } else {
                                format!("{k}={v}")
                            }
                        } else {
                            format!("{k}=<redacted>")
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                output.note(format!("Custom env: {pairs}"));
            }
            if let Some(c) = &coop {
                output.note(c.note.clone());
            }
            if safe_start {
                output.note("Safe start: the last Play ended with a GPU device reset, so this start runs once with frame generation and Anti-Lag off. Your settings are unchanged: the next start after a clean exit uses them again.");
            }
            let result = runner.run(first, &config, &root, &recompile_marker, engine, &mut output);
            if let Some(c) = coop.as_mut() {
                c.stop();
            }
            let mut safe_next = false;
            let cancelled = runner.active.lock().unwrap().cancelled;
            let device_reset = !cancelled
                && !new_engine
                && kind == Kind::Play
                && matches!(&result, Ok(report) if !report.exit.success() && report.panic.is_none() && device_lost(report.exit.code()));
            if !cancelled {
                if let Ok(report) = &result {
                    if kind == Kind::Shaders && report.exit.success() {
                        if engine == Engine::Continued {
                            crate::continued::set_prepared(&config);
                        } else if recompile_marker.is_file() {
                            let _ = fs::remove_file(&recompile_marker);
                        }
                    }
                }
            }
            // Upgrade GT(a): a safe start is one start. Ended any way but by
            // another device reset (also stopped from here, or by a crash of
            // another kind), the next start uses the saved settings again;
            // before, only an exit from the game's own menu cleared it, and
            // frame generation stayed off start after start.
            if safe_start && !device_reset {
                let _ = fs::remove_file(&safe_marker);
                output.note("Safe start: over; the next start uses your settings again");
            }
            if device_reset {
                safe_next = fs::write(&safe_marker, b"gpu device reset\n").is_ok();
            }
            if kind == Kind::Play && config.launch.auto_minimize {
                if let Some(window) = output.app.get_webview_window("main") {
                    let _ = window.unminimize();
                    let _ = window.set_focus();
                }
            }
            let mut active = runner.active.lock().unwrap();
            output.status.active = false;
            let message = if active.cancelled {
                if kind == Kind::Play {
                    "Game stopped".into()
                } else {
                    "Operation canceled".into()
                }
            } else {
                match result {
                    Ok(report) if report.exit.success() && report.compatibility_mode => {
                        "Shader translation finished in compatibility mode".into()
                    }
                    Ok(report) if report.exit.success() => format!("{} finished", kind.label()),
                    Ok(report) if new_engine => {
                        output.status.failed = true;
                        let safer = report.card_lost && crate::engine::card_lost(&root);
                        crate::engine::ended(report.exit.code(), report.panic.as_deref(), report.card_lost, safer)
                    }
                    Ok(report) if kind == Kind::Profile && report.exit.code() == Some(3) => {
                        "NVIDIA shader profile needs no changes".into()
                    }
                    Ok(report) => {
                        output.status.failed = true;
                        let exit_summary = match report.exit.code() {
                            Some(raw) => format!("exit code {raw} ({:#010x})", raw as u32),
                            None => "terminated without exit code".into(),
                        };
                        output.log_only(&format!(
                            "process failed: {exit_summary}, elapsed={:.1}s, panic={:?}, fault_lines={}",
                            output.started_at.elapsed().as_secs_f64(),
                            report.panic,
                            report.fault.len(),
                        ));
                        let crash_tail = read_recent_crash_tail(&root, &config.paths.data_dir);
                        if !crash_tail.is_empty() {
                            output.log_only("--- recent crashes.log tail ---");
                            output.log_only(&crash_tail);
                            output.log_only("--- end crashes.log tail ---");
                        }
                        if kind == Kind::Profile && report.exit.code() == Some(2) {
                            "NVIDIA shader profile requires administrator rights".into()
                        } else {
                            diagnose_exit(kind, &report, &root, &config.paths.data_dir)
                        }
                    }
                    Err(error) => {
                        output.status.failed = true;
                        format!("{error:#}")
                    }
                }
            };
            let message = if safe_next {
                format!("{message} The next Play starts once with frame generation and Anti-Lag off (safe start).")
            } else {
                message
            };
            output.note(&message);
            output.message(message);
            *active = Active::default();
        });
        Ok(())
    }

    fn run(
        &self,
        mut first: Command,
        config: &Config,
        root: &Path,
        recompile_marker: &Path,
        engine: Engine,
        output: &mut Output,
    ) -> Result<RunReport> {
        let kind = output.status.kind;
        match kind {
            // It prepares its own shaders, and tells how far it is.
            Kind::Play if engine == Engine::Amd => {}
            // It comes with its own replacement shaders, and an update of the launcher changes nothing in it.
            Kind::Play if engine == Engine::Continued => {
                ensure_nvprofile(&config.paths.larp_exe, root, output);
                if !crate::continued::prepared(config) {
                    self.prepare_before_play(config, root, None, output)?;
                    crate::continued::set_prepared(config);
                }
            }
            Kind::Shaders if engine == Engine::Continued => prepare_shaders(&mut first, config),
            Kind::Play => {
                sync_shaders(config, root, output)?;
                ensure!(!self.active.lock().unwrap().cancelled, "Operation canceled");
                warn_foreign_shaders(config, root, output);
                ensure_nvprofile(&config.paths.larp_exe, root, output);
                let update_recompile = recompile_marker.is_file();
                if update_recompile || first_start_prepare(root, &config.paths.cache_dir) {
                    self.prepare_before_play(config, root, update_recompile.then_some(recompile_marker), output)?;
                }
            }
            Kind::Shaders => {
                sync_shaders(config, root, output)?;
                ensure!(!self.active.lock().unwrap().cancelled, "Operation canceled");
                warn_foreign_shaders(config, root, output);
                prepare_shaders(&mut first, config);
            }
            Kind::Profile => {
                first.arg("nvprofile");
            }
        };
        let minimize = kind == Kind::Play && config.launch.auto_minimize;
        let report = self.execute(first, output, minimize, engine == Engine::Amd)?;
        if kind == Kind::Profile
            && report.exit.code() == Some(2)
            && !self.active.lock().unwrap().cancelled
        {
            output.message("Applying NVIDIA shader profile (UAC prompt)…");
            if run_nvprofile_elevated(&config.paths.larp_exe, root) {
                let mut recheck = prepare_command(config, root, kind)?;
                recheck.arg("nvprofile");
                return self.execute(recheck, output, false, false);
            }
        }
        if kind == Kind::Shaders
            && engine == Engine::Classic
            && !report.exit.success()
            && report.unknown_prepare
            && !self.active.lock().unwrap().cancelled
        {
            output.status.done = None;
            output.status.total = None;
            output.message("Translating shaders in compatibility mode");
            output.note("This LARP build uses translate --pipelines. Compatibility mode reports shader and pipeline results, and may leave the gameplay cache unchanged.");
            let mut fallback = prepare_command(config, root, kind)?;
            fallback
                .arg("translate")
                .arg(&config.paths.game_dir)
                .arg("--pipelines");
            if let Some(workers) = config.launch.pipeline_workers {
                fallback.arg("--jobs").arg(workers.to_string());
            }
            let mut report = self.execute(fallback, output, false, false)?;
            report.compatibility_mode = true;
            return Ok(report);
        }
        Ok(report)
    }

    /// Fetches an engine, with how far it is in the window.
    fn fetch(&self, pack: &crate::pack::Pack, root: &Path, output: &mut Output) -> Result<()> {
        let what = format!("Downloading {}, the engine for this graphics card", pack.title);
        output.note(what.clone());
        let result = pack.install(root, &|| self.active.lock().unwrap().cancelled, &mut |done, total| {
            (output.status.done, output.status.total) = (Some(done >> 20), Some((total >> 20).max(1)));
            output.message(what.clone());
        });
        (output.status.done, output.status.total) = (None, None);
        if result.is_ok() {
            output.note(format!("{} is installed", pack.title));
        }
        result
    }

    /// Prepares shaders and pipelines before Play: either on a fresh install /
    /// newly shipped pipeline list, or when forced after a launcher update
    /// (`after_update`, the marker that says so). After an update, preparation must succeed before
    /// launching the game so stale shaders/pipelines are never used; on a normal
    /// first start, a failed preparation only leaves the start slower. A cancel
    /// always stops Play.
    fn prepare_before_play(
        &self,
        config: &Config,
        root: &Path,
        after_update: Option<&Path>,
        output: &mut Output,
    ) -> Result<()> {
        let update_recompile = after_update.is_some();
        if update_recompile {
            output.note("Update installed: recompiling shaders and pipelines before play");
            output.status.kind = Kind::Shaders;
            output.message("Update installed: recompiling shaders and pipelines");
        } else {
            output.note("First start: preparing shaders from your game files (once; later starts skip this)");
            output.status.kind = Kind::Shaders;
            output.message("First start: preparing shaders");
        }
        let mut prepare = prepare_command(config, root, Kind::Shaders)?;
        prepare_shaders(&mut prepare, config);
        let report = self.execute(prepare, output, false, false);
        output.status.kind = Kind::Play;
        output.status.done = None;
        output.status.total = None;
        ensure!(!self.active.lock().unwrap().cancelled, "Operation canceled");
        match report {
            Ok(report) if report.exit.success() => {
                if let Some(marker) = after_update {
                    let _ = fs::remove_file(marker);
                    output.note("Update installed: shaders and pipelines recompiled");
                } else {
                    output.note("First start: shaders prepared");
                }
            }
            Ok(report) if update_recompile => {
                let reason = diagnose_exit(Kind::Shaders, &report, root, &config.paths.data_dir);
                anyhow::bail!(
                    "Shader and pipeline recompilation after update failed: {reason}"
                );
            }
            Err(error) if update_recompile => {
                anyhow::bail!(
                    "Shader and pipeline recompilation after update failed ({error:#}). Click Play or Prepare Shaders again to retry."
                );
            }
            Ok(_) => output.note("First start: shader preparation failed; the game compiles the rest itself. Prepare Shaders tries again."),
            Err(error) => output.note(format!(
                "First start: shader preparation failed ({error:#}); the game compiles its pipelines itself"
            )),
        }
        Ok(())
    }

    /// `new_engine`: the game runs, and the launcher leaves the screen, only once its output says so.
    fn execute(
        &self,
        mut command: Command,
        output: &mut Output,
        minimize_window: bool,
        new_engine: bool,
    ) -> Result<RunReport> {
        let mut active = self.active.lock().unwrap();
        ensure!(!active.cancelled, "Operation canceled");
        let mut child = command.spawn().with_context(|| format!("Starting {}", Path::new(command.get_program()).display()))?;
        if new_engine {
            match crate::engine::Group::of(&child) {
                Ok(group) => active.group = Some(group),
                Err(error) => {
                    let _ = child.kill();
                    return Err(error);
                }
            }
        }
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        active.child = Some(child);
        drop(active);

        if new_engine {
            output.message("Starting the game");
        } else if output.status.kind == Kind::Play {
            output.message("Game running");
            if minimize_window {
                if let Some(window) = output.app.get_webview_window("main") {
                    let _ = window.minimize();
                }
            }
        } else if output.status.kind == Kind::Profile {
            output.message("Applying NVIDIA shader profile");
        } else if !output.status.message.starts_with("Translating") {
            output.message("Preparing shaders");
        }
        let (send, receive) = mpsc::channel();
        let error_send = send.clone();
        thread::spawn(move || read_lines(stdout, "stdout", send));
        thread::spawn(move || read_lines(stderr, "stderr", error_send));
        let mut unknown_prepare = false;
        let mut panic: Option<String> = None;
        let mut fault: Vec<String> = Vec::new();
        let mut card_lost = false;
        let mut exit = None;
        let mut disconnected = false;
        let mut exited_at = None;
        while exit.is_none() || !disconnected {
            let mut lines = Vec::new();
            match receive.recv_timeout(Duration::from_millis(60)) {
                Ok(line) => lines.push(line),
                Err(mpsc::RecvTimeoutError::Disconnected) => disconnected = true,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            for _ in 0..255 {
                match receive.try_recv() {
                    Ok(line) => lines.push(line),
                    Err(mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                }
            }
            let mut update = None;
            for line in &lines {
                let lower = line.text.to_ascii_lowercase();
                if panic.is_none()
                    && let Some(at) = lower.find("panicked at ")
                {
                    panic = Some(line.text[at..].trim().to_owned());
                }
                if (fault.is_empty() && lower.contains("larp: unhandled exception"))
                    || (!fault.is_empty() && fault.len() < 4 && lower.trim_start().starts_with("title said:"))
                {
                    fault.push(line.text.trim().trim_start_matches("larp: ").to_owned());
                }
                card_lost |= crate::engine::says_card_lost(&line.text);
                if new_engine {
                    if let Some((done, total)) = crate::engine::progress(&line.text) {
                        (output.status.done, output.status.total) = (Some(done), Some(total));
                        update = Some(format!("Preparing shaders: {done} of {total}"));
                    } else if crate::engine::says_running(&line.text) {
                        (output.status.done, output.status.total) = (None, None);
                        update = Some("Game running".into());
                        if minimize_window && let Some(window) = output.app.get_webview_window("main") {
                            let _ = window.minimize();
                        }
                    }
                }
                unknown_prepare |= lower.contains("prepare-shaders")
                    && (lower.contains("unrecognized subcommand")
                        || lower.contains("unknown command")
                        || lower.contains("unexpected argument")
                        || lower.contains("unknown subcommand"));
                if output.status.kind == Kind::Shaders {
                    if let Some((done, total)) = progress(&line.text) {
                        output.status.done = Some(done);
                        output.status.total = Some(total);
                        update = Some(line.text.clone());
                    } else if lower.starts_with("containers ") || lower.starts_with("programs ") {
                        update = Some(line.text.clone());
                    }
                }
            }
            if !lines.is_empty() {
                output.lines(&lines);
            }
            if let Some(message) = update {
                output.message(message);
            }
            if exit.is_none() {
                exit = self
                    .active
                    .lock()
                    .unwrap()
                    .child
                    .as_mut()
                    .unwrap()
                    .try_wait()?;
                if exit.is_some() {
                    exited_at = Some(Instant::now());
                }
            }
            if exited_at.is_some_and(|time| time.elapsed() > Duration::from_secs(1)) {
                break;
            }
            if disconnected && exit.is_none() {
                thread::sleep(Duration::from_millis(60));
            }
        }
        let mut active = self.active.lock().unwrap();
        active.child = None;
        // Ended from outside, the engine would leave the game running without it.
        if let Some(group) = active.group.take() {
            let _ = group.end();
        }
        drop(active);
        Ok(RunReport {
            exit: exit.unwrap(),
            unknown_prepare,
            compatibility_mode: false,
            panic,
            fault,
            card_lost,
        })
    }
}

/// Whether Play prepares shaders first ([`Runner::prepare_first_start`]):
/// on a fresh install (no translated shaders in the cache yet; prepared, the
/// first start reached the world in under a minute instead of compiling
/// there for 10-15), or when the release ships
/// `pipelines-list/created-pipelines.bin` beside vodka.exe and the cache has
/// not taken it yet. Either holds once.
fn first_start_prepare(root: &Path, cache_dir: &Path) -> bool {
    let fresh = !cache_dir.join("shaders").is_dir();
    let list = root.join("pipelines-list").join("created-pipelines.bin").is_file()
        && !cache_dir.join("pipelines").join("created-pipelines.bin").exists();
    fresh || list
}

/// In the launcher's logs folder after a Play that ended with a GPU device
/// reset, so the next Play is a safe start ([`apply_safe_start`]). Removed by
/// the next clean exit; the saved settings are never changed.
const SAFE_START_MARKER: &str = "logs/safe-next-start";

/// Written after the launcher pulls an update (or detects a version change on
/// startup), so the next Play forces `prepare-shaders --pipelines` to finish
/// before starting the game. Removed once shader preparation succeeds.
pub const UPDATE_RECOMPILE_MARKER: &str = "logs/recompile-after-update";

/// Tracks the last launcher version whose shader/pipeline cache was initialized,
/// so upgrades from older launchers (or manual zip updates) also clear stale
/// caches and force recompilation once.
const LAST_VERSION_MARKER: &str = "logs/last-launcher-version";

/// Deletes only the translated shader and compiled pipeline caches under
/// `cache_dir`, preserving DirectStorage (`dstorage/`) and relocated game
/// image (`images/`) caches.
pub fn clear_shader_and_pipeline_cache(cache_dir: &Path) {
    if cache_dir.as_os_str().is_empty() {
        return;
    }
    for sub in ["shaders", "pipelines"] {
        let dir = cache_dir.join(sub);
        if dir.exists() {
            let _ = fs::remove_dir_all(&dir);
        }
    }
}

/// Records the version a launcher update brought. Upgrade GT(a): the caches are kept. Translated shaders
/// are keyed by the translator that made them and compiled pipelines by everything their description holds
/// (and the driver refuses a blob of another driver), so an update translates and compiles again only what
/// it changed, in play; wiping them cost a friend the whole compile (tens of minutes) after every update.
pub fn mark_recompile_after_update(base: &Path, _cache_dir: &Path, version: &str) {
    let _ = fs::create_dir_all(base.join("logs"));
    let _ = fs::write(base.join(LAST_VERSION_MARKER), format!("{version}\n"));
}

/// Checks whether the launcher version changed since the last run. If so (or if
/// upgrading from an older launcher with an existing shader/pipeline cache),
/// clears stale shader/pipeline caches once and marks the next Play to force
/// recompilation. Returns `true` if a recompile was triggered.
pub fn check_version_change(base: &Path, cache_dir: &Path, current_version: &str) -> bool {
    let version_path = base.join(LAST_VERSION_MARKER);
    let recorded = fs::read_to_string(&version_path)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    match recorded.as_deref() {
        Some(prev) if prev == current_version => false,
        Some(_) => {
            mark_recompile_after_update(base, cache_dir, current_version);
            false
        }
        None => {
            // Upgrade GT(a): a first start takes over vodka-rdna's cache as it is (the
            // layer's shader cache is keyed by what decides each program), instead of
            // throwing away half an hour of compiled shaders.
            let _ = fs::create_dir_all(base.join("logs"));
            let _ = fs::write(&version_path, format!("{current_version}\n"));
            false
        }
    }
}

/// DXGI_ERROR_DEVICE_REMOVED (0x887A0005), DEVICE_HUNG (0x887A0006) and
/// DRIVER_INTERNAL_ERROR (0x887A0020): the exits a safe start answers.
fn device_lost(code: Option<i32>) -> bool {
    matches!(code.map(|raw| raw as u32), Some(0x887A_0005 | 0x887A_0006 | 0x887A_0020))
}

/// One start with frame generation and Anti-Lag off, by their variables
/// (which win over settings.ini), so the saved settings stay as they are.
/// Crash-adaptive start after port-gellhorn's idea (624ae4b).
fn apply_safe_start(child: &mut Command) {
    child
        .env_remove("LARP_XESS_FG")
        .env_remove("LARP_MFG_UNLOCKER")
        .env("LARP_FRAME_GENERATION", "off")
        .env("LARP_ANTI_LAG", "off");
}

fn read_recent_crash_tail(root: &Path, data_dir: &Path) -> String {
    let mut candidates = Vec::new();
    if !data_dir.as_os_str().is_empty() {
        candidates.push(data_dir.join("7952987A").join("crashes.log"));
    }
    if let Ok(default_dir) = config::data_dir(root) {
        candidates.push(default_dir.join("7952987A").join("crashes.log"));
    }
    let Some(path) = candidates.into_iter().find(|p| p.is_file()) else {
        return String::new();
    };
    let Ok(meta) = fs::metadata(&path) else {
        return String::new();
    };
    if let Ok(modified) = meta.modified()
        && modified.elapsed().is_ok_and(|age| age > Duration::from_secs(120))
    {
        return String::new();
    }
    let Ok(text) = fs::read_to_string(&path) else {
        return String::new();
    };
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(24);
    lines[start..].join("\n")
}

fn diagnose_exit(kind: Kind, report: &RunReport, root: &Path, data_dir: &Path) -> String {
    if let Some(panic) = &report.panic {
        return diagnose_panic(kind, report.exit.code(), panic);
    }
    let mut tail = read_recent_crash_tail(root, data_dir);
    for line in &report.fault {
        tail.push('\n');
        tail.push_str(line);
    }
    diagnose_exit_code(kind, report.exit.code(), &tail)
}

/// VODKA stopped on an internal error of its own (a Rust panic). Those also
/// end with 0xC0000409 (a panic on a thread that cannot unwind) or exit code
/// 101, which must not be reported as a VRAM, pagefile or GPU problem.
fn diagnose_panic(kind: Kind, code: Option<i32>, panic: &str) -> String {
    let code = code.map(|raw| format!(" ({:#010x})", raw as u32)).unwrap_or_default();
    let mut at: String = panic.chars().take(160).collect();
    if at.len() < panic.len() {
        at.push('…');
    }
    format!(
        "{} stopped on an internal VODKA error{code}: {at}. Update VODKA to the latest version; if it still happens, report it on GitHub with your logs (Console → Open Logs Folder).",
        kind.label()
    )
}

fn diagnose_exit_code(kind: Kind, code: Option<i32>, crash_tail: &str) -> String {
    let Some(raw) = code else {
        return format!("{} ended unexpectedly", kind.label());
    };
    let hex = raw as u32;
    let lower = crash_tail.to_ascii_lowercase();
    if lower.contains("os error 1455")
        || lower.contains("paging file is too small")
        || lower.contains("llvm error: out of memory")
    {
        return "Windows ran out of virtual memory / pagefile (os error 1455): Your Windows commit limit was exhausted. Set Windows pagefile to System Managed in PC Setup (with 20+ GB free on your Windows drive), close heavy background apps, and restart Windows.".into();
    }
    match hex {
        0xC000_0005 if kind == Kind::Shaders => {
            "Shader preparation crashed (0xC0000005). Click Prepare Shaders again: finished shaders are kept, so it continues where it stopped. If it keeps crashing, update your GPU driver, set your Windows pagefile to System Managed, and close other heavy apps.".into()
        }
        0xC000_0005 => {
            if lower.contains("+0x2215c35") || lower.contains("+0x23cf683") {
                "30-Second Hang Watchdog (0xC0000005): A game frame or shader/pipeline compile stalled for over 30s. Click Play again — compiled shaders are already saved. If it happens mid-game, close heavy background apps and check crashes.log.".into()
            } else if lower.contains("amdxc64.dll") {
                "Crash (0xC0000005 in AMD shader compiler): Update your AMD Radeon driver, delete the cache folder, and try Series S.".into()
            } else if lower.contains("nvwgf2umx.dll") || lower.contains("sl.interposer") || lower.contains("mfgunlocker") {
                "Crash (0xC0000005 in NVIDIA / Frame Gen driver): Try turning off Built-in MFG-Unlocker or Frame Generation, and update your NVIDIA driver.".into()
            } else if lower.contains("larp-image-") {
                "Crash (0xC0000005 inside game code): Check that your Windows pagefile is System Managed (at least 2x RAM) and verify your game .rpf files are not corrupted.".into()
            } else {
                "Crash (0xC0000005 access violation): Try disabling Built-in MFG-Unlocker in Settings -> Upscaling, ensure Windows pagefile is System Managed, and check crashes.log in Open Logs Folder.".into()
            }
        }
        0x887A_0005 | 0x887A_0006 => {
            "GPU Driver Reset / Device Removed (0x887A0005/6): A known AMD issue we are working on: start the game again (compiled shaders are kept). Turn frame generation off, keep the AMD driver up to date, and on 8 GB cards use Series S and close browsers/overlays. Please send crashes.log and the newest boot-*.err in a GitHub issue.".into()
        }
        0xC000_0409 => {
            "Out of VRAM / Pagefile or Integrated GPU selected (0xC0000409): Set vodka.exe to High Performance GPU in Windows Graphics Settings, use Series S, and ensure Windows Virtual Memory (pagefile) is System Managed.".into()
        }
        0x8000_0003 => {
            if lower.contains("+0x3e42541") {
                "Game Assertion (0x80000003): Missing data\\ttdb\\graphics\\ttdb_graphics.ttpf in your game folder. Re-verify your game dump.".into()
            } else if lower.contains("+0x2237178") || lower.contains("+0x2237320") {
                "Game Assertion (0x80000003): Missing or corrupted appdata0.rpf. Ensure game_scarlett_master.exe is in the same folder as your .rpf files.".into()
            } else if lower.contains("+0x2219650") {
                "Game Assertion (0x80000003): Series S does not support Native/DLAA upscaler mode. Set Upscaler Mode to Quality or Performance.".into()
            } else if lower.contains("+0x1ce6e13") || lower.contains("+0x29defb1") {
                "Game Assertion (0x80000003): Corrupted or truncated .rpf archive in your game folder. Re-copy your game files.".into()
            } else if lower.contains("+0x2215c35") || lower.contains("+0x23cf683") {
                "30-Second Hang Watchdog (0x80000003): First-time shader/pipeline compile took over 30s. Simply click Play again — compiled shaders are already saved!".into()
            } else {
                "Game Assertion / Breakpoint (0x80000003): Check data\\7952987A\\crashes.log for the +0x offset, or verify your game files.".into()
            }
        }
        0xE06D_7363 => diagnose_cpp_exception(kind, crash_tail),
        78 => {
            "Unsupported GPU (exit 78): Your GPU does not support DirectX 12 Hardware Ray Tracing (DXR), which GTA VI requires (RTX 20-series / RX 6000-series or newer).".into()
        }
        _ => format!("{} ended with exit code {raw} ({hex:#010x})", kind.label()),
    }
}

/// An unhandled C++ exception (0xE06D7363): thrown by the game or by a graphics
/// component (driver, Streamline, frame generation). VODKA's crash line names
/// what was thrown; it is shown, with a hint for the causes it points to.
fn diagnose_cpp_exception(kind: Kind, crash_tail: &str) -> String {
    let lower = crash_tail.to_ascii_lowercase();
    let thrown = crash_tail
        .lines()
        .find(|l| l.contains("0xe06d7363") || l.contains("0xE06D7363"))
        .and_then(|l| l.split_once("(C++ "))
        .map(|(_, rest)| rest.trim_end_matches(')').trim_end_matches(" thrown").to_owned());
    let said = crash_tail
        .lines()
        .filter_map(|l| l.trim().strip_prefix("title said:"))
        .map(str::trim)
        .find(|l| !l.is_empty());
    let mut message = format!(
        "{} stopped on an error the game or a graphics component did not handle (0xE06D7363)",
        kind.label()
    );
    if let Some(said) = said {
        let said: String = said.chars().take(140).collect();
        message.push_str(&format!(": the game said \"{said}\""));
    } else if let Some(thrown) = thrown {
        message.push_str(&format!(" ({thrown})"));
    }
    message.push_str(". ");
    let hint = if lower.contains("887a0005") || lower.contains("887a0006") || lower.contains("887a0007") {
        "The GPU driver reset: start the game again (compiled shaders are kept), keep frame generation off, update the AMD driver, use Series S on 8 GB cards, and close browsers and overlays."
    } else if lower.contains("d3d12 xdxr error") || lower.contains("887e0003") {
        "Direct3D 12 could not start: the D3D12 folder beside vodka.exe holds another version of the Agility SDK (0x887E0003). Open Runtimes, select Direct3D 12 Agility SDK and reinstall it (or delete the D3D12 folder and press Install All). Also set vodka.exe to the high-performance GPU in Windows Graphics Settings and close overlays (RivaTuner/MSI Afterburner)."
    } else if lower.contains("8007000e") || lower.contains("bad_alloc") || lower.contains("out of memory") {
        "Windows ran out of memory: set your pagefile to System Managed and close other heavy apps."
    } else if lower.contains("sl.") || lower.contains("mfgunlocker") || lower.contains("nvngx") {
        "It came from frame generation: turn Frame Generation off and update your GPU driver."
    } else {
        "Update your AMD driver, try with Frame Generation off, and click Play again. If it keeps happening, report it on GitHub with your logs (Console -> Open Logs Folder)."
    };
    message.push_str(hint);
    message
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpp_exceptions_show_what_was_thrown() {
        let tail = "unhandled exception 0xe06d7363 at KERNELBASE.dll+0xc569a (C++ .J = 0x887e0003 thrown)\ntitle said: D3D12 XDXR Error:";
        let message = diagnose_exit_code(Kind::Play, Some(0xE06D_7363_u32 as i32), tail);
        assert!(message.contains("0xE06D7363"), "{message}");
        assert!(message.contains("reinstall it"), "{message}");
        assert!(message.contains("D3D12 XDXR Error:"), "{message}");
        let message = diagnose_exit_code(Kind::Play, Some(0xE06D_7363_u32 as i32), "");
        assert!(message.contains("Update your AMD driver"), "{message}");
        assert!(!message.contains("exit code"), "{message}");
    }

    #[test]
    fn only_device_resets_ask_for_a_safe_start() {
        for code in [0x887A_0005u32, 0x887A_0006, 0x887A_0020] {
            assert!(device_lost(Some(code as i32)), "{code:#x}");
        }
        for code in [0u32, 1, 0xC000_0005, 0x887A_0007, 0xC000_0409] {
            assert!(!device_lost(Some(code as i32)), "{code:#x}");
        }
        assert!(!device_lost(None));
    }

    #[test]
    fn shader_prepare_crashes_get_their_own_advice() {
        let message = diagnose_exit_code(Kind::Shaders, Some(0xC000_0005_u32 as i32), "");
        assert!(message.contains("Prepare Shaders again"), "{message}");
        assert!(!message.contains("MFG"), "{message}");
    }

    #[test]
    fn panics_are_not_reported_as_vram_problems() {
        let text = diagnose_panic(
            Kind::Shaders,
            Some(101),
            "panicked at crates\\larp-shader\\src\\emit\\bitcode\\opt.rs:4211:27:",
        );
        assert!(text.contains("internal VODKA error (0x00000065)"));
        assert!(text.contains("opt.rs:4211"));
        assert!(!text.contains("VRAM"));
    }

    #[test]
    fn the_first_play_with_a_shipped_list_prepares_once() {
        let root = std::env::temp_dir().join(format!("vodka-first-start-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (exe_dir, cache) = (root.join("vodka"), root.join("cache"));
        fs::create_dir_all(exe_dir.join("pipelines-list")).unwrap();
        assert!(first_start_prepare(&exe_dir, &cache), "a fresh install prepares");
        fs::create_dir_all(cache.join("shaders")).unwrap();
        assert!(!first_start_prepare(&exe_dir, &cache), "no shipped list, shaders there");
        fs::write(exe_dir.join("pipelines-list").join("created-pipelines.bin"), b"VICPSOS1").unwrap();
        assert!(first_start_prepare(&exe_dir, &cache));
        fs::create_dir_all(cache.join("pipelines")).unwrap();
        fs::write(cache.join("pipelines").join("created-pipelines.bin"), b"VICPSOS1").unwrap();
        assert!(!first_start_prepare(&exe_dir, &cache), "the cache took the list");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn shader_progress_accepts_both_cli_formats() {
        assert_eq!(progress("PROGRESS 4/12 compiling"), Some((4, 12)));
        assert_eq!(
            progress("programs     59 translated of 60 (600 IR instructions)"),
            Some((59, 60))
        );
        assert_eq!(progress("PROGRESS 0/0"), None);
        assert_eq!(progress("containers   10 (1 duplicates skipped)"), None);
    }

    #[test]
    fn play_sets_dlss_int8_environment_only_when_enabled() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("launcher");
        let game = temp.path().join("game");
        let runtime = game.join("bin").join("dlss-int8");
        fs::create_dir_all(&runtime).unwrap();
        fs::write(runtime.join("dlssg_sm86.dll"), b"marker").unwrap();
        fs::write(game.join(GAME_EXE), b"exe").unwrap();
        let mut config = Config {
            paths: config::Paths {
                game_dir: game,
                larp_exe: root.join("vodka.exe"),
                data_dir: temp.path().join("data"),
                cache_dir: temp.path().join("cache"),
                ..Default::default()
            },
            ..Default::default()
        };

        fs::create_dir_all(root.join("shader-replace")).unwrap();

        let child = prepare_command(&config, &root, Kind::Play).unwrap();
        assert!(child.get_envs().all(|(key, value)| {
            !key.to_string_lossy().starts_with("LARP_DLSS_INT8") || value.is_none()
        }));

        config.launch.dlss_int8 = "m-int8".into();
        fs::create_dir_all(root.join("shader-replace")).unwrap();
        let child = prepare_command(&config, &root, Kind::Play).unwrap();
        let env: std::collections::HashMap<_, _> = child.get_envs().collect();
        assert_eq!(
            env[std::ffi::OsStr::new("LARP_DLSS_INT8")],
            Some(std::ffi::OsStr::new("m-int8"))
        );
        assert_eq!(
            env[std::ffi::OsStr::new("LARP_DLSS_INT8_DIR")],
            Some(runtime.as_os_str())
        );
    }

    #[test]
    fn mfg_first_launch_menu_is_marked_seen() {
        assert_eq!(mfg_menu_marked_seen("").unwrap(), "[Overlay]\r\nFirstLaunchMenuShown=1\r\n");
        assert_eq!(
            mfg_menu_marked_seen("[Overlay]\nLayoutScale=1.5\n[Diagnostics]\nLogging=0\n").unwrap(),
            "[Overlay]\r\nLayoutScale=1.5\r\nFirstLaunchMenuShown=1\r\n[Diagnostics]\r\nLogging=0\r\n"
        );
        assert_eq!(
            mfg_menu_marked_seen("[Overlay]\r\nFirstLaunchMenuShown=0\r\n").unwrap(),
            "[Overlay]\r\nFirstLaunchMenuShown=1\r\n"
        );
        assert_eq!(mfg_menu_marked_seen("[overlay]\nFirstLaunchMenuShown = 1\n"), None);
        assert_eq!(
            mfg_menu_marked_seen("[Diagnostics]\nLogging=0").unwrap(),
            "[Diagnostics]\r\nLogging=0\r\n\r\n[Overlay]\r\nFirstLaunchMenuShown=1\r\n"
        );
    }

    #[test]
    fn mfg_unlocker_auto_resolves_and_requires_streamline() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("bin");
        let game = temp.path().join("game");
        let mfg = root.join("mfg").join("MFGUnlocker.dll");
        fs::create_dir_all(mfg.parent().unwrap()).unwrap();
        fs::write(&mfg, b"dll").unwrap();

        let mut launch = config::LaunchOptions::default();
        // Off by default on vodka-rdna (AMD); the rest of the test turns it on.
        assert!(!launch.use_mfg_unlocker);
        launch.use_mfg_unlocker = true;
        assert_eq!(
            resolve_mfg_unlocker(&root, &game, &launch, false).unwrap(),
            None
        );
        assert_eq!(
            resolve_mfg_unlocker(&root, &game, &launch, true).unwrap(),
            Some(mfg.clone())
        );

        launch.use_mfg_unlocker = false;
        assert_eq!(
            resolve_mfg_unlocker(&root, &game, &launch, true).unwrap(),
            None
        );
    }

    /// Every `"LARP_*"` key literal in `prepare_command`'s source, so a key added there later
    /// without adding it to [`MANAGED_LARP_ENV_KEYS`] fails this test.
    fn prepare_command_literal_keys() -> Vec<String> {
        let source = include_str!("process.rs");
        let start = source.find("fn prepare_command(").expect("prepare_command in process.rs");
        // (up to its closing brace, the first line that is only `}`, whatever the line endings)
        let mut keys = Vec::new();
        let mut closed = false;
        for line in source[start..].lines() {
            if line.trim_end() == "}" {
                closed = true;
                break;
            }
            let mut rest = line;
            while let Some(at) = rest.find("\"LARP_") {
                let tail = &rest[at + 1..];
                let end = tail.find('"').expect("closing quote");
                keys.push(tail[..end].to_owned());
                rest = &tail[end + 1..];
            }
        }
        assert!(closed, "end of prepare_command");
        keys
    }

    #[test]
    fn every_key_prepare_command_sets_is_managed() {
        let literals = prepare_command_literal_keys();
        // (a sanity check that the scan found the body: these are set on every launch)
        for key in ["LARP_LOG", "LARP_GAME_DIR", "LARP_RT", "LARP_NO_TEARING", "LARP_XESS_FG", "LARP_XESS_PATH"] {
            assert!(literals.iter().any(|k| k == key), "{key} not found in prepare_command");
        }
        for key in &literals {
            assert!(is_managed_larp_env(key), "{key} is set by prepare_command but not managed");
        }
        for def in SETTINGS {
            if let Some(key) = def.env {
                assert!(is_managed_larp_env(&key.to_ascii_uppercase()), "SETTINGS env key {key} not managed");
            }
        }

        // And what a launch with every optional key turned on really sets.
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("launcher");
        let game = temp.path().join("game");
        let runtime = game.join("bin").join("dlss-int8");
        fs::create_dir_all(&runtime).unwrap();
        fs::write(runtime.join("dlssg_sm86.dll"), b"marker").unwrap();
        fs::write(game.join(GAME_EXE), b"exe").unwrap();
        let mut config = Config {
            paths: config::Paths {
                game_dir: game,
                larp_exe: root.join("vodka.exe"),
                data_dir: temp.path().join("data"),
                cache_dir: temp.path().join("cache"),
                ..Default::default()
            },
            ..Default::default()
        };
        let launch = &mut config.launch;
        launch.resolution = "1920x1080".into();
        launch.dlss_preset = "k".into();
        launch.dlss_int8 = "m-int8".into();
        launch.ultimate_edition = true;
        launch.allow_tearing = false;
        launch.ds_triggers = false;
        launch.ds_haptics = false;
        launch.ds_trigger_strength = "weak".into();
        launch.ds_lightbar = "off".into();
        launch.mip_bias = Some(-0.5);
        launch.kept_mips_mb = Some(1024);
        launch.dstorage_cache_gb = Some(4);
        launch.pipeline_workers = Some(12);
        fs::create_dir_all(root.join("shader-replace")).unwrap();
        let child = prepare_command(&config, &root, Kind::Play).unwrap();
        let set: Vec<String> = child
            .get_envs()
            .filter(|(_, value)| value.is_some())
            .map(|(key, _)| key.to_string_lossy().to_ascii_uppercase())
            .filter(|key| key.starts_with("LARP_"))
            .collect();
        for key in [
            "LARP_RESOLUTION",
            "LARP_NO_TEARING",
            "LARP_MIP_BIAS",
            "LARP_KEPT_MIPS_MB",
            "LARP_DSTORAGE_CACHE_GB",
            "LARP_PIPELINE_WORKERS",
        ] {
            assert!(set.iter().any(|k| k == key), "{key} not set by the test launch");
        }
        for key in &set {
            assert!(is_managed_larp_env(key), "{key} is set by prepare_command but not managed");
        }
    }

    #[test]
    fn unmanaged_larp_overrides_pass_through() {
        for key in [
            "LARP_SL_BUFFERS",
            "LARP_RT_FAST_TRACE",
            "LARP_SLFG_NO_CAMERA",
            "LARP_SHADER_OPT",
            "LARP_MODS_DIR",
        ] {
            assert!(!is_managed_larp_env(key), "{key} is a user override and must not be cleared");
        }
        // (a managed key matches whatever case the variable was set in)
        assert!(is_managed_larp_env("LARP_RESOLUTION"));
        assert!(is_managed_larp_env("LARP_CACHE_DIR"));
        assert!(is_managed_larp_env("LARP_PIPELINE_WORKERS"));
        assert!(is_managed_larp_env("LARP_NO_MODS"));
        assert!(is_managed_larp_env("LARP_SCRIPT_HOOKS"));
    }

    #[test]
    fn an_update_keeps_every_cache() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().join("base");
        let cache = temp.path().join("cache");
        for sub in ["shaders", "pipelines", "dstorage", "images"] {
            let dir = cache.join(sub);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("file.bin"), b"data").unwrap();
        }

        mark_recompile_after_update(&base, &cache, "1.3.4");

        for sub in ["shaders", "pipelines", "dstorage", "images"] {
            assert!(cache.join(sub).join("file.bin").is_file(), "{sub} cache must be kept");
        }
        assert!(!base.join(UPDATE_RECOMPILE_MARKER).exists());
        assert_eq!(
            fs::read_to_string(base.join(LAST_VERSION_MARKER)).unwrap().trim(),
            "1.3.4"
        );
    }

    #[test]
    fn a_version_change_keeps_the_cache() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().join("base");
        let cache = temp.path().join("cache");

        // Fresh install without existing cache: records version without forcing update recompile.
        assert!(!check_version_change(&base, &cache, "1.3.4"));
        assert!(!base.join(UPDATE_RECOMPILE_MARKER).exists());

        // Simulate compiled shaders & pipelines on 1.3.4.
        fs::create_dir_all(cache.join("shaders")).unwrap();
        fs::create_dir_all(cache.join("pipelines")).unwrap();
        fs::write(cache.join("shaders").join("a.bin"), b"old").unwrap();

        // Same version restart: does not clear or force recompile.
        assert!(!check_version_change(&base, &cache, "1.3.4"));
        assert!(cache.join("shaders").join("a.bin").is_file());

        // New version 1.3.5: keeps the cache (it is keyed by what made it) and records the version.
        assert!(!check_version_change(&base, &cache, "1.3.5"));
        assert!(cache.join("shaders").join("a.bin").is_file());
        assert!(cache.join("pipelines").is_dir());
        assert!(!base.join(UPDATE_RECOMPILE_MARKER).exists());
        assert_eq!(fs::read_to_string(base.join(LAST_VERSION_MARKER)).unwrap().trim(), "1.3.5");
        fs::create_dir_all(cache.join("shaders")).unwrap();
        fs::write(cache.join("shaders").join("partial.bin"), b"new").unwrap();

        // Upgrade GT(a): a first start over another launcher's cache (no LAST_VERSION_MARKER)
        // keeps that cache and only records the version.
        let _ = fs::remove_file(base.join(LAST_VERSION_MARKER));
        let _ = fs::remove_file(base.join(UPDATE_RECOMPILE_MARKER));
        assert!(!check_version_change(&base, &cache, "1.3.5"));
        assert!(cache.join("shaders").join("partial.bin").is_file());
        assert!(!base.join(UPDATE_RECOMPILE_MARKER).exists());
    }

    #[test]
    fn native_1080_requires_explicit_one_to_one_without_a_host_upscaler() {
        let mut launch = config::LaunchOptions { resolution: "1920x1080".into(), ..Default::default() };
        let mut values = Values::from([("upscaler".into(), "off".into())]);
        assert_eq!(native_1080(&launch, &values), None);
        values.insert("scaling_mode".into(), "1/1".into());
        assert_eq!(native_1080(&launch, &values), Some("off"));
        launch.ultrawide = true;
        assert_eq!(native_1080(&launch, &values), None);
        launch.ultrawide = false;
        launch.resolution = "1280x720".into();
        assert_eq!(native_1080(&launch, &values), None);
        launch.resolution = "1920x1080".into();
        for mode in ["fsr", "dlss", "xess", "default"] {
            values.insert("upscaler".into(), mode.into());
            assert_eq!(native_1080(&launch, &values), None);
        }
    }

    #[test]
    fn native_1080_with_fsr_is_the_one_to_one_path_on_a_series_s_only() {
        let mut launch =
            config::LaunchOptions { resolution: "1920x1080".into(), console: "series-s".into(), ..Default::default() };
        launch.ultrawide = false;
        let mut values = Values::from([("upscaler".into(), "fsr".into())]);
        assert_eq!(native_1080(&launch, &values), None);
        values.insert("upscaler_mode".into(), "native".into());
        assert_eq!(native_1080(&launch, &values), Some("fsr"));
        launch.console = "series-x".into();
        assert_eq!(native_1080(&launch, &values), None);
        launch.console = "series-s".into();
        launch.resolution = "2560x1440".into();
        assert_eq!(native_1080(&launch, &values), None);
    }

    #[test]
    fn the_memory_options_are_for_the_tested_1080p_profiles() {
        let mut launch =
            config::LaunchOptions { resolution: "1920x1080".into(), console: "series-s".into(), ..Default::default() };
        launch.ultrawide = false;
        let mut values = Values::from([("upscaler".into(), "fsr".into()), ("upscaler_mode".into(), "balanced".into())]);
        assert!(tested_1080(&launch, &values));
        values.insert("upscaler".into(), "dlss".into());
        assert!(!tested_1080(&launch, &values));
        values.insert("upscaler".into(), "fsr".into());
        launch.console = "series-x".into();
        assert!(!tested_1080(&launch, &values));
        launch.console = "series-s".into();
        launch.resolution = "2560x1440".into();
        assert!(!tested_1080(&launch, &values));
    }

    #[test]
    fn recovery_is_specific_to_quality_with_fsr_interpolation() {
        let launch = config::LaunchOptions {
            resolution: "1920x1080".into(), console: "series-s".into(), ultrawide: false, ..Default::default()
        };
        let values = Values::from([
            ("upscaler".into(), "fsr".into()), ("upscaler_mode".into(), "quality".into()),
            ("frame_generation".into(), "2x".into()), ("frame_generator".into(), "fsr".into()),
        ]);
        assert!(guard_fsr_quality(&launch, &values));
        for (k, v) in [("upscaler", "off"), ("upscaler_mode", "native"), ("frame_generation", "off"), ("frame_generator", "xess")] {
            let mut other = values.clone();
            other.insert(k.into(), v.into());
            assert!(!guard_fsr_quality(&launch, &other));
        }
    }

    #[test]
    fn native_launch_passes_resolution_and_blocks_host_scalers_and_generated_frames() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("bin");
        fs::create_dir_all(root.join("shader-replace")).unwrap();
        let mut cfg = Config::initial(dir.path());
        cfg.paths.game_dir = dir.path().join("game");
        cfg.paths.data_dir = dir.path().join("data");
        cfg.paths.cache_dir = dir.path().join("cache");
        cfg.paths.larp_exe = root.join("vodka.exe");
        fs::create_dir_all(&cfg.paths.game_dir).unwrap();
        fs::write(&cfg.paths.larp_exe, b"").unwrap();
        fs::write(cfg.paths.game_dir.join(GAME_EXE), b"").unwrap();
        cfg.launch.resolution = "1920x1080".into();
        cfg.launch.ultrawide = false;
        cfg.launch.graphics_override = true;
        let settings = Values::from([
            ("upscaler".into(), "off".into()),
            ("scaling_mode".into(), "1/1".into()),
            ("frame_rate".into(), "30".into()),
            ("frame_generation".into(), "off".into()),
        ]);
        settings::save(&cfg.paths.data_dir, &settings).unwrap();
        let cmd = prepare_command(&cfg, &root, Kind::Play).unwrap();
        let envs: Values = cmd.get_envs()
            .filter_map(|(k, v)| Some((k.to_string_lossy().into_owned(), v?.to_string_lossy().into_owned())))
            .collect();
        assert_eq!(envs["LARP_NATIVE_RENDER"], "1");
        assert_eq!(envs["LARP_RESOLUTION"], "1920x1080");
        assert_eq!(envs["LARP_FRAME_GENERATION"], "off");
        assert_eq!(envs["LARP_UPSCALER"], "off");
        assert_eq!(envs["LARP_ULTRAWIDE"], "0");
        assert_eq!(settings::load(&cfg.paths.data_dir).unwrap()["frame_rate"], "30");
        let hw = crate::hardware::detect();
        if hw.vendor_id == Some(0x1002) && hw.gpu.as_deref().is_some_and(|name| name.contains("6650 XT")) {
            assert_eq!(envs["LARP_ALIAS_TILED"], "1");
        }

        // With frame generation the same 1:1 picture goes through FSR, and the
        // choice of frame generation stays the settings file's.
        cfg.launch.console = "series-s".into();
        let settings = Values::from([
            ("upscaler".into(), "fsr".into()),
            ("upscaler_mode".into(), "native".into()),
            ("frame_generation".into(), "2x".into()),
        ]);
        settings::save(&cfg.paths.data_dir, &settings).unwrap();
        let cmd = prepare_command(&cfg, &root, Kind::Play).unwrap();
        let envs: Values = cmd.get_envs()
            .filter_map(|(k, v)| Some((k.to_string_lossy().into_owned(), v?.to_string_lossy().into_owned())))
            .collect();
        assert_eq!(envs["LARP_NATIVE_RENDER"], "1");
        assert_eq!(envs["LARP_UPSCALER"], "fsr");
        assert!(!envs.contains_key("LARP_FRAME_GENERATION"));
        assert_eq!(settings::load(&cfg.paths.data_dir).unwrap()["frame_generation"], "2x");
        let quality = Values::from([
            ("upscaler_mode".into(), "quality".into()), ("frame_generator".into(), "fsr".into()),
        ]);
        settings::save(&cfg.paths.data_dir, &quality).unwrap();
        let cmd = prepare_command(&cfg, &root, Kind::Play).unwrap();
        let envs: Values = cmd.get_envs()
            .filter_map(|(k, v)| Some((k.to_string_lossy().into_owned(), v?.to_string_lossy().into_owned())))
            .collect();
        assert!(!envs.contains_key("LARP_NATIVE_RENDER"));
        let args = cmd.get_args().map(|a| a.to_string_lossy().to_string()).collect::<Vec<_>>();
        let supported = hw.vendor_id == Some(0x1002) && hw.gpu.as_deref().is_some_and(|n| n.contains("6650 XT"));
        assert_eq!(envs.contains_key("LARP_FSR_RECOVERY"), supported);
        if supported {
            assert_eq!(envs["LARP_FSR_FG_PROXY"], "0");
            assert_eq!(envs["LARP_PRELOAD_NO_DEPTH"], "off");
            assert_eq!(envs["LARP_TEX_BLOCK_MB"], "16");
            assert_eq!(envs["LARP_CARD_HEAP_MB"], "8");
        }
        assert_eq!(args.windows(2).any(|p| p == ["--stream-budget", "1536"]), supported);
        cfg.launch.stream_budget = Some(2048);
        cfg.launch.kept_mips_mb = Some(64);
        let cmd = prepare_command(&cfg, &root, Kind::Play).unwrap();
        assert!(cmd.get_args().any(|a| a == "2048"));
        assert!(cmd.get_envs().any(|(k, v)| k == "LARP_KEPT_MIPS_MB" && v.is_some_and(|s| s == "64")));
    }

    #[test]
    fn custom_env_is_passed_to_command_and_overrides_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("bin");
        let game = dir.path().join("game");
        fs::create_dir_all(root.join("shader-replace")).unwrap();
        fs::write(root.join("shader-replace").join("dummy.dxil"), b"dxil").unwrap();
        fs::create_dir_all(&game).unwrap();
        let exe = root.join("vodka.exe");
        fs::write(&exe, b"").unwrap();
        fs::write(game.join(GAME_EXE), b"").unwrap();

        let mut config = Config::initial(dir.path());
        config.paths.game_dir = game;
        config.paths.larp_exe = exe;
        config
            .launch
            .custom_env
            .insert("LARP_D3D12_DRED".into(), "1".into());
        config
            .launch
            .custom_env
            .insert("LARP_PERF_OVERLAY".into(), "1".into());

        let child = prepare_command(&config, &root, Kind::Play).unwrap();
        let envs: std::collections::HashMap<_, _> = child
            .get_envs()
            .filter_map(|(k, v)| Some((k.to_string_lossy().into_owned(), v?.to_string_lossy().into_owned())))
            .collect();
        assert_eq!(envs.get("LARP_D3D12_DRED").map(String::as_str), Some("1"));
        assert_eq!(envs.get("LARP_PERF_OVERLAY").map(String::as_str), Some("1"));
    }

    #[test]
    fn diagnostic_mode_sets_verbose_env_only_when_enabled() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("bin");
        let game = dir.path().join("game");
        fs::create_dir_all(root.join("shader-replace")).unwrap();
        fs::write(root.join("shader-replace").join("dummy.dxil"), b"dxil").unwrap();
        fs::create_dir_all(&game).unwrap();
        let exe = root.join("vodka.exe");
        fs::write(&exe, b"").unwrap();
        fs::write(game.join(GAME_EXE), b"").unwrap();

        let mut config = Config::initial(dir.path());
        config.paths.game_dir = game;
        config.paths.larp_exe = exe;

        let normal = prepare_command(&config, &root, Kind::Play).unwrap();
        let normal_envs: std::collections::HashMap<_, _> = normal
            .get_envs()
            .filter_map(|(k, v)| Some((k.to_string_lossy().into_owned(), v?.to_string_lossy().into_owned())))
            .collect();
        assert_eq!(normal_envs.get("LARP_LOG").map(String::as_str), Some("info"));
        assert_eq!(normal_envs.get("RUST_BACKTRACE").map(String::as_str), Some("1"));
        assert!(!normal_envs.contains_key("LARP_DIAGNOSTIC"));
        assert!(!normal_envs.contains_key("LARP_D3D12_DRED"));
        assert!(!normal_envs.contains_key("LARP_D3D12_DEBUG"));

        config.launch.diagnostic_mode = true;
        let diag = prepare_command(&config, &root, Kind::Play).unwrap();
        let diag_envs: std::collections::HashMap<_, _> = diag
            .get_envs()
            .filter_map(|(k, v)| Some((k.to_string_lossy().into_owned(), v?.to_string_lossy().into_owned())))
            .collect();
        assert_eq!(diag_envs.get("LARP_DIAGNOSTIC").map(String::as_str), Some("1"));
        assert_eq!(diag_envs.get("LARP_LOG").map(String::as_str), Some("info,larp=debug"));
        assert_eq!(diag_envs.get("LARP_D3D12_DRED").map(String::as_str), Some("1"));
        assert_eq!(diag_envs.get("LARP_D3D12_DEBUG").map(String::as_str), Some("1"));
        assert_eq!(diag_envs.get("LARP_STALL_S").map(String::as_str), Some("10"));
        assert_eq!(diag_envs.get("RUST_BACKTRACE").map(String::as_str), Some("full"));
        assert!(diag_envs.contains_key("LARP_CRASH_LOG"));
    }
}
