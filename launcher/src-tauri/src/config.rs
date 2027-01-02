use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::settings::{self, DEFAULT, SETTINGS};

pub const GAME_EXE: &str = "game_scarlett_master.exe";
pub const THEME_TOKENS: &[&str] = &[
    "bg",
    "bg-elevated",
    "surface",
    "surface-hover",
    "border",
    "border-strong",
    "fg",
    "fg-muted",
    "fg-subtle",
    "accent",
    "accent-fg",
    "ok",
    "warn",
    "danger",
];

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Paths {
    pub game_dir: PathBuf,
    pub larp_exe: PathBuf,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub bindings: PathBuf,
    pub shader_replace: PathBuf,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LaunchOptions {
    /// Upgrade GT(a): which engine Play starts (`engine::MODES`).
    pub engine: String,
    pub console: String,
    pub resolution: String,
    pub skip_intro: bool,
    pub stream_budget: Option<u64>,
    pub card_budget: Option<u64>,
    pub kept_mips_mb: Option<u64>,
    pub ultimate_edition: bool,
    pub vice_city_pack: bool,
    pub dlss_preset: String,
    pub dlss_int8: String,
    pub rt: String,
    pub mip_bias: Option<f32>,
    pub subrender_workers: u8,
    pub pipeline_workers: Option<u8>,
    pub lazy_pipelines: bool,
    pub perf_overlay: bool,
    /// What the overlay shows: `top` (the strip across the top), `compact` or `full`.
    pub perf_overlay_style: String,
    pub hide_pipeline_banner: bool,
    pub auto_minimize: bool,
    pub game_language: String,
    pub overlay_language: String,
    pub ultrawide: bool,
    pub allow_tearing: bool,
    pub vsync: bool,
    pub async_compute: bool,
    pub weather_fix: bool,
    pub ds_triggers: bool,
    pub ds_trigger_strength: String,
    pub ds_lightbar: String,
    pub ds_haptics: bool,
    pub dstorage_cache_gb: Option<u64>,
    pub use_mfg_unlocker: bool,
    pub mfg_unlocker: PathBuf,
    pub diagnostic_mode: bool,
    #[serde(default)]
    pub graphics_preset: String,
    #[serde(default)]
    pub graphics_override: bool,
    #[serde(default)]
    pub custom_env: BTreeMap<String, String>,
}

impl Default for LaunchOptions {
    fn default() -> Self {
        Self {
            engine: crate::engine::DEFAULT_MODE.into(),
            console: "series-s".into(),
            resolution: DEFAULT.into(),
            skip_intro: true,
            stream_budget: None,
            card_budget: None,
            kept_mips_mb: None,
            ultimate_edition: false,
            vice_city_pack: false,
            dlss_preset: DEFAULT.into(),
            dlss_int8: "off".into(),
            rt: DEFAULT_RT.into(),
            mip_bias: None,
            subrender_workers: 8,
            pipeline_workers: None,
            lazy_pipelines: true,
            perf_overlay: false,
            perf_overlay_style: "top".into(),
            hide_pipeline_banner: false,
            auto_minimize: true,
            // Upgrade GT(a): the game in English unless the player picks another language.
            game_language: "en-US".into(),
            overlay_language: "auto".into(),
            ultrawide: false,
            allow_tearing: true,
            vsync: false,
            async_compute: true,
            weather_fix: false,
            ds_triggers: true,
            ds_trigger_strength: "strong".into(),
            ds_lightbar: "dynamic".into(),
            ds_haptics: true,
            // Upgrade GT(a): the decoded DirectStorage store stops at 12 GB (256 GB upstream).
            dstorage_cache_gb: Some(12),
            use_mfg_unlocker: false,
            mfg_unlocker: PathBuf::new(),
            diagnostic_mode: false,
            graphics_preset: String::new(),
            graphics_override: false,
            custom_env: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct Theme {
    pub preset: String,
    pub colors: settings::Values,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            preset: "ember".into(),
            colors: Default::default(),
        }
    }
}

fn default_language() -> String {
    "en".into()
}

/// Ray tracing modes (`LaunchOptions::rt`):
/// - `lite`: hardware ray tracing with the ray-traced sun and local shadows, reflections
///   and mirrors at their lowest, the lighting (GI) as the title's own (`settings::RT_FIELDS`);
/// - `hardware`: the title's own ray tracing, as on the console.
///
/// No `off`: with `LARP_RT=off` every ray finds nothing and the title, lit only by
/// ray tracing, shows white-blown water and boats, green glows and broken foliage.
/// Measured on an RX 6650 XT + Ryzen 5 5500 it was only 12% faster than `lite`
/// (41.1 against 36.6 fps), so a config that has it is moved to `lite`.
pub const RT_MODES: &[&str] = &["lite", "hardware"];
pub const DEFAULT_RT: &str = "lite";

/// The vodka-rdna launcher's own config (`%APPDATA%\app.vglalala.vodka-rdna`, or its
/// `F:\UserData` place), read once on Upgrade GT(a)'s first start.
#[cfg_attr(test, allow(dead_code))]
fn import_vodka_rdna(base: &Path) -> Option<Config> {
    let mut candidates = Vec::new();
    if let Some(appdata) = env::var_os("APPDATA") {
        candidates.push(PathBuf::from(appdata).join("app.vglalala.vodka-rdna"));
    }
    candidates.push(PathBuf::from("F:/UserData/vodka-rdna-launcher"));
    let old = candidates
        .into_iter()
        .filter(|dir| dir != base)
        .map(|dir| dir.join("launcher-config.json"))
        .find(|file| file.is_file())?;
    let mut config: Config = serde_json::from_slice(&fs::read(&old).ok()?).ok()?;
    // Its RT was forced to hardware, never chosen: start from ours.
    config.launch.rt = DEFAULT_RT.into();
    // Our tuned preset for this PC, once (`presets`: frame generation off on 8 GB cards,
    // Anti-Lag 2, textures one level down, 60 fps cap); then the player's own again
    // (override on), as it was in vodka-rdna's launcher.
    let hw = crate::hardware::detect();
    let tier = crate::presets::Tier::from_id(hw.max_preset).unwrap_or(crate::presets::Tier::Low);
    crate::presets::apply_to_launch(tier, &mut config.launch);
    config.launch.graphics_preset = tier.id().to_owned();
    config.launch.graphics_override = true;
    // The game in English (vodka-rdna's default follows Windows, which the title may not have).
    if config.launch.game_language == "auto" {
        config.launch.game_language = "en-US".into();
    }
    if let Ok(dir) = data_dir(&config.paths.data_dir) {
        let _ = settings::save(&dir, &crate::presets::enforced_settings(tier));
    }
    // The core and the shader replacements beside this launcher (our build) win over
    // the old folder's.
    if let Some(dir) = env::current_exe().ok().as_deref().and_then(Path::parent) {
        let ours = dir.join("vodka.exe");
        if ours.is_file() {
            config.paths.larp_exe = ours;
        }
        let replace = dir.join("shader-replace");
        if replace.is_dir() && !config.paths.shader_replace.as_os_str().is_empty() {
            config.paths.shader_replace = replace;
        }
    }
    Some(config)
}

pub const SUPPORTED_LANGUAGES: &[&str] = &[
    "en", "zh-CN", "zh-TW", "es", "pt-BR", "fr", "de", "ru", "it", "pl", "tr", "ko",
];

pub const SUPPORTED_GAME_LANGUAGES: &[&str] = &[
    "auto", "en-US", "fr-FR", "de-DE", "it-IT", "es-ES", "es-MX", "pt-BR", "pt-PT", "ru-RU",
    "pl-PL", "ko-KR", "zh-CN", "zh-TW",
];

pub const SUPPORTED_OVERLAY_LANGUAGES: &[&str] = &["auto", "en", "zh-CN"];

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ScriptHook {
    pub path: PathBuf,
    pub enabled: bool,
}

impl Default for ScriptHook {
    fn default() -> Self {
        Self {
            path: PathBuf::new(),
            enabled: true,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ModsConfig {
    pub enabled: bool,
    pub script_hooks: Vec<ScriptHook>,
}

impl Default for ModsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            script_hooks: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct Config {
    pub paths: Paths,
    pub launch: LaunchOptions,
    pub theme: Theme,
    #[serde(default)]
    pub mods: ModsConfig,
    #[serde(default = "default_language")]
    pub language: String,
    /// Upgrade GT(a): online Story Co-op (MODS page).
    #[serde(default)]
    pub coop: crate::coop::CoopConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            paths: Paths::default(),
            launch: LaunchOptions::default(),
            theme: Theme::default(),
            mods: ModsConfig::default(),
            language: default_language(),
            coop: crate::coop::CoopConfig::default(),
        }
    }
}

impl Config {
    pub fn initial(base: &Path) -> Self {
        let from_env = |key| {
            env::var_os(key)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        let cwd = env::current_dir().ok();
        let launcher = env::current_exe().ok();
        let beside = launcher.as_deref().and_then(Path::parent);
        let game_dir = from_env("LARP_GAME_DIR")
            .or_else(|| {
                [cwd.as_deref(), beside, beside.and_then(Path::parent)]
                    .into_iter()
                    .flatten()
                    .find(|dir| dir.join(GAME_EXE).is_file())
                    .map(Path::to_owned)
            })
            .unwrap_or_default();
        let larp_exe = [beside, cwd.as_deref(), Some(game_dir.as_path())]
            .into_iter()
            .flatten()
            .filter(|dir| !dir.as_os_str().is_empty())
            .flat_map(|dir| {
                [
                    dir.join("vodka.exe"),
                    dir.join("bin").join("vodka.exe"),
                    dir.join("larp.exe"),
                    dir.join("bin").join("larp.exe"),
                ]
            })
            .find(|file| file.is_file())
            .unwrap_or_default();
        let bindings = from_env("LARP_MNK_BINDINGS").unwrap_or_else(|| {
            let file = game_dir.join("bindings.ini");
            if file.is_absolute() && file.is_file() {
                file
            } else {
                PathBuf::new()
            }
        });
        let data_dir = from_env("LARP_DATA_DIR").unwrap_or_else(|| {
            let packaged = game_dir.join("data");
            if packaged.is_absolute() && packaged.is_dir() {
                packaged
            } else {
                base.join("data")
            }
        });
        Self {
            paths: Paths {
                game_dir,
                larp_exe,
                data_dir,
                bindings,
                cache_dir: from_env("LARP_CACHE_DIR").unwrap_or_else(|| base.join("cache")),
                shader_replace: from_env("LARP_SHADER_REPLACE").unwrap_or_default(),
            },
            ..Self::default()
        }
    }

    pub fn load(base: &Path) -> Result<Self> {
        let path = base.join("launcher-config.json");
        match fs::read(&path) {
            Ok(bytes) => {
                let mut config: Self = serde_json::from_slice(&bytes)
                    .with_context(|| format!("Reading {}", path.display()))?;
                let beside = env::current_exe()
                    .ok()
                    .and_then(|exe| exe.parent().map(Path::to_owned));
                let mut dirty = migrate_core_exe(&mut config.paths, beside.as_deref());
                let clamped = config.launch.subrender_workers.clamp(5, 8);
                if clamped != config.launch.subrender_workers {
                    config.launch.subrender_workers = clamped;
                    dirty = true;
                }
                if let Some(workers) = config.launch.pipeline_workers {
                    let clamped_pw = workers.clamp(1, 32);
                    if clamped_pw != workers {
                        config.launch.pipeline_workers = Some(clamped_pw);
                        dirty = true;
                    }
                }
                // Upgrade GT(a): ray tracing is the player's choice (`RT_MODES`), not forced on.
                if !RT_MODES.contains(&config.launch.rt.as_str()) {
                    config.launch.rt = DEFAULT_RT.into();
                    dirty = true;
                }
                if !SUPPORTED_LANGUAGES.contains(&config.language.as_str()) {
                    config.language = default_language();
                    dirty = true;
                }
                if !SUPPORTED_GAME_LANGUAGES.contains(&config.launch.game_language.as_str()) {
                    config.launch.game_language = "auto".into();
                    dirty = true;
                }
                if !SUPPORTED_OVERLAY_LANGUAGES.contains(&config.launch.overlay_language.as_str()) {
                    config.launch.overlay_language = "auto".into();
                    dirty = true;
                }
                if dirty {
                    let _ = config.save(base);
                }
                Ok(config)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                // Upgrade GT(a): a first start after vodka-rdna's launcher takes over its game,
                // data and cache folders (saves and compiled shaders stay where they are).
                // (Not in tests: they would read this PC's own old launcher.)
                #[cfg(not(test))]
                if let Some(config) = import_vodka_rdna(base) {
                    let _ = config.save(base);
                    return Ok(config);
                }
                // A first start: apply the highest graphics preset unlocked by the PC's VRAM and RAM.
                let mut config = Self::initial(base);
                let hw = crate::hardware::detect();
                let tier = crate::presets::Tier::from_id(hw.max_preset)
                    .unwrap_or(crate::presets::Tier::Low);
                crate::presets::apply_to_launch(tier, &mut config.launch);
                Ok(config)
            }
            Err(error) => Err(error).with_context(|| format!("Opening {}", path.display())),
        }
    }

    pub fn save(&self, base: &Path) -> Result<()> {
        self.validate()?;
        let mut bytes = serde_json::to_vec_pretty(self)?;
        bytes.push(b'\n');
        settings::atomic_write(&base.join("launcher-config.json"), &bytes)
    }

    pub fn validate(&self) -> Result<()> {
        let options = &self.launch;
        ensure!(crate::engine::MODES.contains(&options.engine.as_str()), "Choose an engine (auto, continued or classic)");
        ensure!(
            options.graphics_preset.is_empty()
                || matches!(
                    options.graphics_preset.as_str(),
                    "low" | "medium" | "high" | "ultra"
                ),
            "Choose a supported graphics preset"
        );
        ensure!(
            matches!(options.console.as_str(), "series-x" | "series-s"),
            "Choose a console"
        );
        ensure!(RT_MODES.contains(&options.rt.as_str()), "Choose a ray tracing mode (lite or hardware)");
        ensure!(
            options.resolution == DEFAULT
                || SETTINGS.iter().any(|def| {
                    def.key == "resolution"
                        && def
                            .choices
                            .iter()
                            .any(|choice| choice.text == options.resolution)
                }),
            "Choose a supported resolution"
        );
        ensure!(
            matches!(
                options.dlss_preset.as_str(),
                "default" | "M" | "L" | "K" | "J" | "E" | "D" | "C" | "B" | "A"
            ),
            "Choose a supported DLSS preset"
        );
        ensure!(
            matches!(
                options.dlss_int8.as_str(),
                "off"
                    | "auto-precision"
                    | "auto-performance"
                    | "m-int8"
                    | "m-perf"
                    | "l-int8"
                    | "l-perf"
            ),
            "Choose a supported DLSS INT8 mode"
        );
        ensure!(
            SUPPORTED_LANGUAGES.contains(&self.language.as_str()),
            "Choose a supported launcher language"
        );
        ensure!(
            SUPPORTED_GAME_LANGUAGES.contains(&options.game_language.as_str()),
            "Choose a supported game language"
        );
        ensure!(
            matches!(options.perf_overlay_style.as_str(), "top" | "compact" | "full"),
            "Choose an overlay style"
        );
        ensure!(
            SUPPORTED_OVERLAY_LANGUAGES.contains(&options.overlay_language.as_str()),
            "Choose a supported F10 menu language"
        );
        ensure!(
            options.mip_bias.is_none_or(f32::is_finite),
            "Mip bias must be a finite number"
        );
        ensure!(
            (5..=8).contains(&options.subrender_workers),
            "Subrender workers must be between 5 and 8"
        );
        ensure!(
            options
                .pipeline_workers
                .is_none_or(|n| (1..=32).contains(&n)),
            "Shader compilation threads must be between 1 and 32"
        );
        for (label, value) in [
            ("Stream budget", options.stream_budget),
            ("Card budget", options.card_budget),
        ] {
            ensure!(
                value.is_none_or(|amount| (1..=(u64::MAX >> 20)).contains(&amount)),
                "{label} must be a positive number of MB"
            );
        }
        ensure!(
            options
                .dstorage_cache_gb
                .is_none_or(|amount| amount <= (u64::MAX >> 30)),
            "DirectStorage cache cap is too large"
        );
        const RESERVED_ENV_KEYS: &[&str] = &[
            "PATH",
            "PATHEXT",
            "SYSTEMROOT",
            "WINDIR",
            "COMSPEC",
            "APPDATA",
            "LOCALAPPDATA",
            "USERPROFILE",
            "TEMP",
            "TMP",
            "LARP_GAME_DIR",
            "LARP_DATA_DIR",
            "LARP_CACHE_DIR",
            "LARP_SHADER_REPLACE",
            "LARP_MFG_UNLOCKER",
            "LARP_DLSS_PATH",
            "LARP_FSR_PATH",
            "LARP_XESS_PATH",
            "LARP_STREAMLINE_DIR",
            "LARP_MNK_BINDINGS",
        ];
        let mut seen_upper = std::collections::HashSet::with_capacity(options.custom_env.len());
        for (key, value) in &options.custom_env {
            ensure!(
                !key.is_empty()
                    && key.len() <= 128
                    && key
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_'),
                "Invalid environment variable name: {key}"
            );
            let upper = key.to_ascii_uppercase();
            ensure!(
                !RESERVED_ENV_KEYS.contains(&upper.as_str()),
                "Cannot override managed or system environment variable: {key}"
            );
            ensure!(
                seen_upper.insert(upper),
                "Duplicate environment variable name (case-insensitive): {key}"
            );
            ensure!(
                !value.contains(['\0', '\r', '\n']),
                "Invalid environment variable value for {key}"
            );
        }
        ensure!(
            matches!(
                self.theme.preset.as_str(),
                "ember" | "obsidian" | "paper" | "zinc" | "chalk"
            ),
            "Unknown theme"
        );
        for (key, value) in &self.theme.colors {
            let digits = value.strip_prefix('#').unwrap_or("");
            ensure!(
                THEME_TOKENS.contains(&key.as_str())
                    && digits.len() == 6
                    && digits.bytes().all(|digit| digit.is_ascii_hexdigit()),
                "Invalid theme color {key}"
            );
        }
        Ok(())
    }
}

pub fn absolute(path: &Path) -> Result<PathBuf> {
    ensure!(path.is_absolute(), "Choose an absolute path");
    // Keep the user-facing Windows path syntax for arguments and environment variables.
    Ok(path.to_owned())
}

fn is_in_source_tree(path: &Path) -> bool {
    path.ancestors().any(|dir| dir.join(".larp-root").is_file())
}

pub fn writable_dir(path: &Path) -> Result<PathBuf> {
    let path = absolute(path)?;
    let parent = path
        .ancestors()
        .find(|dir| dir.exists())
        .context("This drive does not exist")?;
    let resolved = parent.canonicalize()?;
    ensure!(resolved.is_dir(), "{} is a file", parent.display());
    ensure!(
        !is_in_source_tree(&resolved),
        "Choose a folder outside the LARP source tree"
    );
    Ok(path)
}

pub fn data_dir(path: &Path) -> Result<PathBuf> {
    let dir = writable_dir(path)?;
    writable_dir(&dir.join("7952987A"))?;
    Ok(dir)
}

pub fn is_launcher_exe(path: &Path) -> bool {
    let by_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| {
            n.eq_ignore_ascii_case("vodka-launcher.exe")
                || n.eq_ignore_ascii_case("larp-launcher.exe")
                || n.eq_ignore_ascii_case("upgrade-gta-launcher.exe")
                || n.to_ascii_lowercase().starts_with("upgrade gt")
        });
    if by_name {
        return true;
    }
    if let (Ok(given), Ok(current)) = (path.canonicalize(), std::env::current_exe().and_then(|p| p.canonicalize())) {
        return given == current;
    }
    false
}

pub fn validate_path(key: &str, path: &Path) -> Result<()> {
    match key {
        "gameDir" => {
            ensure!(
                absolute(path)?.join(GAME_EXE).is_file(),
                "Select the folder containing {GAME_EXE}"
            );
        }
        "larpExe" => {
            ensure!(
                absolute(path)?.is_file()
                    && path
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe")),
                "Select the VODKA executable (vodka.exe)"
            );
            ensure!(
                !is_launcher_exe(path),
                "That is the launcher itself (vodka-launcher.exe). Select vodka.exe instead."
            );
        }
        "dataDir" => {
            data_dir(path)?;
        }
        "cacheDir" => {
            writable_dir(path)?;
        }
        "shaderReplace" => {
            ensure!(
                path.as_os_str().is_empty() || absolute(path)?.is_dir(),
                "Select a shader replacement folder"
            );
        }
        "bindings" | "mfgUnlocker" => {
            let ext = if key == "bindings" { "ini" } else { "dll" };
            ensure!(
                path.as_os_str().is_empty()
                    || (absolute(path)?.is_file()
                        && path
                            .extension()
                            .is_some_and(|given| given.eq_ignore_ascii_case(ext))),
                "Select an existing .{ext} file"
            );
        }
        _ => anyhow::bail!("Unknown path field"),
    }
    Ok(())
}

pub fn migrate_core_exe(paths: &mut Paths, beside: Option<&Path>) -> bool {
    let is_legacy_name = paths
        .larp_exe
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("larp.exe"));
    if is_legacy_name
        && let Some(parent) = paths.larp_exe.parent()
    {
        let sibling = parent.join("vodka.exe");
        if sibling.is_file() {
            paths.larp_exe = sibling;
            return true;
        }
    }
    if (paths.larp_exe.as_os_str().is_empty() || !paths.larp_exe.is_file())
        && let Some(dir) = beside
    {
        let beside_vodka = dir.join("vodka.exe");
        if beside_vodka.is_file() {
            paths.larp_exe = beside_vodka;
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dlss_int8_defaults_to_off_and_validates_modes() {
        let mut config: Config =
            serde_json::from_str(r#"{"launch": {"dlssPreset": "K"}}"#).unwrap();
        assert_eq!(config.launch.dlss_int8, "off");
        for mode in [
            "off",
            "auto-precision",
            "auto-performance",
            "m-int8",
            "m-perf",
            "l-int8",
            "l-perf",
        ] {
            config.launch.dlss_int8 = mode.into();
            config.validate().unwrap();
        }
        config.launch.dlss_int8 = "unsupported".into();
        assert_eq!(
            config.validate().unwrap_err().to_string(),
            "Choose a supported DLSS INT8 mode"
        );
    }

    #[test]
    fn keeps_a_chosen_rt_mode_and_fixes_an_unknown_one() {
        let dir = tempfile::tempdir().unwrap();
        for (given, kept) in [("off", DEFAULT_RT), ("lite", "lite"), ("hardware", "hardware"), ("bogus", DEFAULT_RT)] {
            fs::write(
                dir.path().join("launcher-config.json"),
                format!(r#"{{"launch": {{"rt": "{given}"}}}}"#),
            )
            .unwrap();
            assert_eq!(Config::load(dir.path()).unwrap().launch.rt, kept, "{given}");
        }
    }

    #[test]
    fn migrates_legacy_larp_exe_to_vodka_exe() {
        let dir = tempfile::tempdir().unwrap();
        let legacy = dir.path().join("larp.exe");
        let vodka = dir.path().join("vodka.exe");
        fs::write(&legacy, b"old").unwrap();
        fs::write(&vodka, b"new").unwrap();
        let mut paths = Paths {
            larp_exe: legacy,
            ..Paths::default()
        };
        assert!(migrate_core_exe(&mut paths, None));
        assert_eq!(paths.larp_exe, vodka);
    }

    #[test]
    fn config_round_trips_paths_launch_and_palette() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::initial(dir.path());
        config.launch.resolution = "2560x1440".into();
        config.launch.card_budget = Some(6144);
        config.theme.preset = "paper".into();
        config
            .theme
            .colors
            .insert("accent".into(), "#333333".into());
        config.save(dir.path()).unwrap();
        assert_eq!(Config::load(dir.path()).unwrap(), config);
        config
            .theme
            .colors
            .insert("accent".into(), "#xyzxyz".into());
        assert!(config.save(dir.path()).is_err());
        assert_eq!(
            Config::load(dir.path()).unwrap().theme.colors["accent"],
            "#333333"
        );
    }

    #[test]
    fn custom_env_round_trips_and_validates_names() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::initial(dir.path());
        config
            .launch
            .custom_env
            .insert("LARP_D3D12_DRED".into(), "1".into());
        config.save(dir.path()).unwrap();
        let loaded = Config::load(dir.path()).unwrap();
        assert_eq!(loaded.launch.custom_env["LARP_D3D12_DRED"], "1");

        config
            .launch
            .custom_env
            .insert("BAD=NAME".into(), "1".into());
        assert!(config.validate().is_err());
        config.launch.custom_env.remove("BAD=NAME");

        config
            .launch
            .custom_env
            .insert("PATH".into(), "C:\\evil".into());
        assert!(config.validate().is_err());
        config.launch.custom_env.remove("PATH");

        config
            .launch
            .custom_env
            .insert("LARP_GAME_DIR".into(), "D:\\other".into());
        assert!(config.validate().is_err());
        config.launch.custom_env.remove("LARP_GAME_DIR");

        config
            .launch
            .custom_env
            .insert("larp_d3d12_dred".into(), "0".into());
        assert!(config.validate().is_err());
        config.launch.custom_env.remove("larp_d3d12_dred");

        config
            .launch
            .custom_env
            .insert("LARP_TEST_CTRL".into(), "a\nb".into());
        assert!(config.validate().is_err());
    }

    #[test]
    fn pipeline_workers_validates_and_lazy_pipelines_defaults_on() {
        let mut config = Config::default();
        assert!(config.launch.lazy_pipelines);
        assert_eq!(config.launch.pipeline_workers, None);
        config.validate().unwrap();

        config.launch.pipeline_workers = Some(12);
        config.validate().unwrap();

        config.launch.pipeline_workers = Some(0);
        assert!(config.validate().is_err());

        config.launch.pipeline_workers = Some(33);
        assert!(config.validate().is_err());
    }
}
