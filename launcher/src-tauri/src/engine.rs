//! Which engine Play starts (Upgrade GT(a)), and the one for AMD cards: our build of WingVIn (GPL-3.0-or-later), in
//! `engine\` beside the launcher. Every other card gets Vodka Continued (`continued`), and vodka.exe, the Classic
//! engine, is there for both. Saves and mods are the launcher's own, so all of them go on from the same save. The AMD
//! engine's settings are in `engine\config.toml`, which its page in the game's pause menu writes too: the launcher
//! changes single lines there and keeps every other one.

use std::{
    fs,
    os::windows::io::AsRawHandle,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
};

use anyhow::{Context, Result, ensure};
use serde::Serialize;
use windows::Win32::{
    Foundation::{CloseHandle, HANDLE},
    System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW, TerminateJobObject},
};

use crate::{
    config::{self, Config},
    hardware::Hardware,
    pack::Pack,
    settings::{DEFAULT, Values, atomic_write, read_optional},
};

const FOLDER: &str = "engine";
const EXE: &str = "upgrade-engine.exe";
const FILE: &str = "config.toml";

/// The AMD engine as it is published with this launcher's release. Its source is beside it there.
pub const PACK: Pack = Pack {
    title: "the AMD engine",
    folder: FOLDER,
    exe: EXE,
    urls: &["https://github.com/vankata7pisaka/upgrade-gta-launcher/releases/download/v1.6.1/upgrade-engine-amd-win64.zip"],
    sha256: "f2ab08ddc70fef2136f7973812b9bdc6689728856aaa8a8deeda805f5086678d",
    bytes: 150_854_334,
    takes: |_| true,
};

/// What Play has to fetch for an engine, where it is not there yet.
pub fn pack(engine: Engine) -> Option<&'static Pack> {
    match engine {
        Engine::Amd => Some(&PACK),
        Engine::Continued => Some(&crate::continued::PACK),
        Engine::Classic => None,
    }
}

/// Written when the card stopped answering: from then on the driver covers all of the title's addresses again
/// (`PV_COVER=all`, about 500 MB of the card's memory), as long as the engine stays the same build.
const COVER_ALL: &str = "cover-all";

/// `LaunchOptions::engine`: the best one for the card, or always the named one.
pub const MODES: &[&str] = &["auto", "continued", "classic"];
pub const DEFAULT_MODE: &str = "auto";

/// What Play can start.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    Amd,
    Continued,
    Classic,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Choice {
    value: &'static str,
    label: &'static str,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Setting {
    /// Section and key in `config.toml`.
    key: &'static str,
    label: &'static str,
    description: &'static str,
    choices: &'static [Choice],
    /// What a new `config.toml` gets on a card under 10 GB, and on a larger one.
    #[serde(skip)]
    start: (&'static str, &'static str),
}

const fn c(value: &'static str, label: &'static str) -> Choice {
    Choice { value, label }
}

pub const SETTINGS: &[Setting] = &[
    Setting {
        key: "display.output",
        label: "Resolution",
        description: "Size of the picture the game hands to Windows.",
        choices: &[
            c("1280x720", "1280 × 720"),
            c("1600x900", "1600 × 900"),
            c("1920x1080", "1920 × 1080"),
            c("2560x1440", "2560 × 1440"),
            c("3840x2160", "3840 × 2160"),
        ],
        start: ("1920x1080", "1920x1080"),
    },
    Setting {
        key: "display.fullscreen",
        label: "Window",
        description: "Fullscreen fills the monitor without a border.",
        choices: &[c("true", "Fullscreen"), c("false", "Window")],
        start: ("true", "true"),
    },
    Setting {
        key: "display.upscaler",
        label: "Upscaler",
        description: "Draws at a lower resolution and builds the full picture from it. FSR 4.1 has the better picture, FSR 3.1 costs a little less. Off draws every pixel and is the slowest.",
        choices: &[
            c("fsr4", "FSR 4.1"),
            c("fsr3", "FSR 3.1"),
            c("xess", "XeSS"),
            c("title", "Game's own"),
            c("off", "Off (native)"),
        ],
        start: ("fsr4", "fsr4"),
    },
    Setting {
        key: "display.upscaler_quality",
        label: "Upscaler quality",
        description: "Quality draws 1280 × 720 for a 1080p picture.",
        choices: &[
            c("native", "Native (100%)"),
            c("ultra_quality", "Ultra Quality"),
            c("quality", "Quality"),
            c("balanced", "Balanced"),
            c("performance", "Performance"),
            c("ultra_performance", "Ultra Performance"),
        ],
        start: ("quality", "quality"),
    },
    Setting {
        key: "display.frame_generation",
        label: "Frame generation",
        description: "Shows one generated frame after every drawn one.",
        choices: &[c("off", "Off"), c("xefg", "XeSS 2×"), c("fsr", "FSR 2×")],
        start: ("xefg", "off"),
    },
    Setting {
        key: "display.frame_interval",
        label: "FPS cap",
        description: "Frames the game draws in a second. Frame generation shows twice as many.",
        choices: &[
            c("0", "No cap"),
            c("33.33", "30"),
            c("25", "40"),
            c("20", "50"),
            c("16.67", "60"),
        ],
        start: ("0", "0"),
    },
    Setting {
        key: "display.texture_detail",
        label: "Texture detail",
        description: "Half looks almost the same and is faster on 8 GB cards, where Full does not fit in the card's memory.",
        choices: &[c("full", "Full"), c("half", "Half"), c("quarter", "Quarter")],
        start: ("half", "full"),
    },
    Setting {
        key: "display.ray_tracing",
        label: "Ray tracing",
        description: "Minimal is faster, but rooms can get very dark.",
        choices: &[c("on", "On"), c("off", "Minimal")],
        start: ("on", "on"),
    },
    Setting {
        key: "display.ray_tracing_quality",
        label: "Ray tracing quality",
        description: "High adds ray-traced sun and lamp shadows, Ultra also sharper reflections.",
        choices: &[c("console", "Console"), c("high", "High"), c("ultra", "Ultra")],
        start: ("console", "console"),
    },
    Setting {
        key: "graphics.lod_scale",
        label: "Draw distance",
        description: "How far buildings and objects keep their detailed models.",
        choices: &[
            c(DEFAULT, "Console"),
            c("0.75", "75%"),
            c("0.5", "50%"),
            c("0.3", "30%"),
        ],
        start: ("0.5", DEFAULT),
    },
    Setting {
        key: "graphics.grass_lod",
        label: "Grass distance",
        description: "How far the detailed grass reaches.",
        choices: &[
            c(DEFAULT, "Console"),
            c("0.6", "60%"),
            c("0.4", "40%"),
            c("0.2", "20%"),
        ],
        start: ("0.4", DEFAULT),
    },
    Setting {
        key: "display.small_objects",
        label: "Small objects",
        description: "Leaves out small things far away.",
        choices: &[c("default", "All"), c("fewer", "Fewer"), c("fewest", "Fewest")],
        start: ("fewer", "default"),
    },
    Setting {
        key: "title.console",
        label: "Console profile",
        description: "Which Xbox the game runs as. Series S needs less of the card's memory.",
        choices: &[c("series-s", "Series S"), c("series-x", "Series X")],
        start: ("series-s", "series-x"),
    },
    Setting {
        key: "display.vsync",
        label: "VSync",
        description: "Stops tearing. Adds some input lag.",
        choices: &[c("false", "Off"), c("true", "On")],
        start: ("false", "false"),
    },
    Setting {
        key: "display.perf_hud",
        label: "FPS overlay",
        description: "F3 in the game changes it too.",
        choices: &[c("off", "Off"), c("fps", "FPS"), c("mini", "Small"), c("full", "Full")],
        start: ("off", "off"),
    },
];

/// What a new file gets besides [`SETTINGS`].
const FIXED: &[(&str, &str)] = &[("title.first_person", "false"), ("discord.status", "false")];

pub fn exe(root: &Path) -> PathBuf {
    root.join(FOLDER).join(EXE)
}

/// Whether an earlier start still runs, one this launcher no longer watches included: two games at once fill the PC's
/// memory. Windows lets nobody write to the file of a running program.
pub fn in_use(root: &Path) -> bool {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    [exe(root), crate::continued::exe(root)].iter().any(|exe| {
        let opened = fs::OpenOptions::new().write(true).open(exe);
        opened.is_err_and(|error| error.raw_os_error() == Some(ERROR_SHARING_VIOLATION))
    })
}

/// The new engine is two programs: the one Play starts and the game that one starts. Ending the first alone left the
/// game running, without a window to close it by, and its memory taken.
pub struct Group(HANDLE);

// SAFETY: a job's handle may be used from any thread.
unsafe impl Send for Group {}

impl Group {
    /// Puts a program just started, and all it starts from now on, together.
    pub fn of(child: &Child) -> Result<Self> {
        // SAFETY: a new job without a name; the handle is closed once, by `drop`.
        let group = Self(unsafe { CreateJobObjectW(None, None) }.context("Grouping the new engine's programs")?);
        // SAFETY: both handles are open.
        unsafe { AssignProcessToJobObject(group.0, HANDLE(child.as_raw_handle())) }
            .context("Grouping the new engine's programs")?;
        Ok(group)
    }

    /// Ends them all.
    pub fn end(&self) -> Result<()> {
        // SAFETY: the job's handle is open.
        unsafe { TerminateJobObject(self.0, 1) }.context("Stopping the game")
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        // SAFETY: opened by `of`, closed here only.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// AMD cards with RDNA 2 or newer: RX 6000, 7000 and 9000.
fn fits(vendor: Option<u32>, name: Option<&str>) -> bool {
    let Some(name) = name.filter(|_| vendor == Some(0x1002)) else {
        return false;
    };
    name.split("RX ")
        .nth(1)
        .map(|rest| rest.chars().take_while(char::is_ascii_digit).collect::<String>())
        .and_then(|digits| digits.parse::<u32>().ok())
        .is_some_and(|model| (6000..10_000).contains(&model))
}

/// The engines this card can run, the best first. One that is not there yet counts: Play fetches it.
fn ready(hw: &Hardware) -> Vec<Engine> {
    let amd = fits(hw.vendor_id, hw.gpu.as_deref());
    amd.then_some(Engine::Amd).into_iter().chain([Engine::Continued, Engine::Classic]).collect()
}

fn pick(mode: &str, ready: &[Engine]) -> Engine {
    match mode {
        "classic" => Engine::Classic,
        "continued" => Engine::Continued,
        _ => ready[0],
    }
}

/// The engine Play starts.
pub fn chosen(config: &Config, hw: &Hardware) -> Engine {
    pick(&config.launch.engine, &ready(hw))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    /// The engines this card can run, the best first.
    engines: Vec<Engine>,
    /// Those of them Play has to fetch first.
    missing: Vec<Engine>,
    /// The AMD engine's.
    settings: &'static [Setting],
    values: Values,
}

pub fn page(root: &Path, hw: &Hardware) -> Result<Page> {
    let engines = ready(hw);
    if engines.contains(&Engine::Amd) {
        create(root, hw)?;
    }
    let missing = engines.iter().copied().filter(|e| pack(*e).is_some_and(|pack| pack.wanted(root))).collect();
    Ok(Page {
        engines,
        missing,
        settings: SETTINGS,
        values: values(&read_optional(&root.join(FOLDER).join(FILE))?),
    })
}

/// Writes the chosen values. An unknown name or value is refused.
pub fn save(root: &Path, changes: &Values) -> Result<Values> {
    for (key, value) in changes {
        let setting = SETTINGS.iter().find(|s| s.key == key).with_context(|| format!("Unknown engine setting {key}"))?;
        ensure!(setting.choices.iter().any(|choice| choice.value == value), "Invalid value for {}", setting.label);
    }
    write(root, changes)?;
    Ok(values(&read_optional(&root.join(FOLDER).join(FILE))?))
}

fn write(root: &Path, changes: &Values) -> Result<()> {
    let path = root.join(FOLDER).join(FILE);
    let before = read_optional(&path)?;
    let after = rewrite(&before, changes);
    if after != before {
        atomic_write(&path, after.as_bytes())?;
    }
    Ok(())
}

/// The first `config.toml`, for this card.
fn create(root: &Path, hw: &Hardware) -> Result<()> {
    if root.join(FOLDER).join(FILE).is_file() {
        return Ok(());
    }
    let memory = hw.vram_bytes.map_or(8 << 30, |bytes| bytes as u64);
    let small = memory < 10 << 30;
    let mut first: Values = SETTINGS
        .iter()
        .map(|s| (s.key, if small { s.start.0 } else { s.start.1 }))
        .chain(FIXED.iter().copied())
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect();
    if memory < 7 << 30 {
        first.insert("display.texture_detail".to_owned(), "quarter".to_owned());
    }
    write(root, &first)
}

/// The command that starts the game in the new engine.
pub fn command(config: &Config, root: &Path, hw: &Hardware) -> Result<Command> {
    let paths = &config.paths;
    config::validate_path("gameDir", &paths.game_dir)?;
    create(root, hw)?;
    write(root, &Values::from([("game".to_owned(), paths.game_dir.display().to_string())]))?;
    let data = config::data_dir(&paths.data_dir)?;
    fs::create_dir_all(&data).with_context(|| format!("Creating {}", data.display()))?;
    let mut child = crate::process::command(exe(root));
    child
        .current_dir(root.join(FOLDER))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("NO_COLOR", "1")
        .env("RUST_BACKTRACE", "1")
        .env("UPGRADE_SAVES", data)
        // Empty: a start without mods.
        .env("UPGRADE_MODS", if config.mods.enabled { crate::mods::mods_dir(root) } else { PathBuf::new() })
        .arg("run");
    if covers_all(root) {
        child.env("PV_COVER", "all");
    }
    child.envs(&config.launch.custom_env);
    Ok(child)
}

/// Names the build of the engine: its size and time.
fn stamp(root: &Path) -> Option<String> {
    let meta = fs::metadata(exe(root)).ok()?;
    let time = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    Some(format!("{} {time}", meta.len()))
}

fn covers_all(root: &Path) -> bool {
    let written = fs::read_to_string(root.join(FOLDER).join(COVER_ALL)).ok();
    written.is_some() && written.as_deref().map(str::trim) == stamp(root).as_deref()
}

/// The card stopped answering. Returns whether the next start is a safer one (it is not when this one was already).
pub fn card_lost(root: &Path) -> bool {
    if covers_all(root) {
        return false;
    }
    stamp(root).is_some_and(|stamp| fs::write(root.join(FOLDER).join(COVER_ALL), stamp + "\n").is_ok())
}

/// A line that says the card stopped answering.
pub fn says_card_lost(line: &str) -> bool {
    line.contains("VK_ERROR_DEVICE_LOST")
}

/// The title's code is in memory: the start is over and its window opens.
pub fn says_running(line: &str) -> bool {
    line.starts_with("mapped at ")
}

/// `shaders: 195/62992 (0%), 187 compiled, ...`.
pub fn progress(line: &str) -> Option<(u64, u64)> {
    let (done, rest) = line.trim().strip_prefix("shaders: ")?.split_once('/')?;
    let (done, total): (u64, u64) = (done.parse().ok()?, rest.split_whitespace().next()?.parse().ok()?);
    (total > 0).then_some((done.min(total), total))
}

/// What a start that ended badly is told as.
pub fn ended(code: Option<i32>, panic: Option<&str>, lost: bool, safer: bool) -> String {
    let code = code.map(|raw| format!(" ({:#010x})", raw as u32)).unwrap_or_default();
    if lost {
        let next = if safer {
            "The next Play starts in a safer way, which uses about 500 MB more of the card's memory."
        } else {
            "Start the game again. If it keeps happening, choose Vodka Continued on the Drive page."
        };
        return format!("The graphics card stopped answering{code}. {next}");
    }
    let panic = panic.map(|at| format!(": {}", at.chars().take(160).collect::<String>())).unwrap_or_default();
    format!(
        "The new engine stopped{code}{panic}. Start the game again. If it keeps happening, choose Vodka Continued on the Drive page and send the newest file of {FOLDER}\\logs."
    )
}

/// A value as TOML writes it.
fn literal(value: &str) -> String {
    if value == "true" || value == "false" || value.parse::<f64>().is_ok() {
        // A whole number too is read as milliseconds or a scale.
        value.to_owned()
    } else if value.contains('\'') {
        format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        format!("'{value}'")
    }
}

/// The plain text of a string, number or truth value; none for anything longer.
fn plain(raw: &str) -> Option<String> {
    let raw = raw.trim();
    for quote in ['\'', '"'] {
        if let Some(rest) = raw.strip_prefix(quote) {
            let text = rest.split(quote).next()?;
            return Some(if quote == '"' { text.replace("\\\\", "\\") } else { text.to_owned() });
        }
    }
    let text = raw.split('#').next()?.trim();
    (!text.is_empty() && !text.starts_with(['[', '{'])).then(|| text.to_owned())
}

/// The table a line opens.
fn table(line: &str) -> Option<&str> {
    let line = line.trim();
    line.strip_prefix('[')?.split(']').next().map(|name| name.trim_start_matches('[').trim())
}

/// `section.key` of a line that sets one.
fn name(section: &str, line: &str) -> Option<String> {
    let line = line.trim();
    if line.starts_with(['#', '[']) {
        return None;
    }
    let key = line.split_once('=')?.0.trim();
    Some(if section.is_empty() { key.to_owned() } else { format!("{section}.{key}") })
}

/// The settings of this page the file holds, by the value of their choice: the engine writes 33.333333333333336
/// where the choice says 33.33. A value no choice has stays as it is.
fn values(text: &str) -> Values {
    let mut found = Values::new();
    let mut section = String::new();
    for line in text.trim_start_matches('\u{feff}').lines() {
        if let Some(opened) = table(line) {
            section = opened.to_owned();
        } else if let Some(key) = name(&section, line)
            && let Some(setting) = SETTINGS.iter().find(|s| s.key == key)
            && let Some(value) = line.split_once('=').and_then(|(_, raw)| plain(raw))
        {
            let number = value.parse::<f64>().ok();
            let same = |choice: &&Choice| {
                choice.value == value
                    || number.zip(choice.value.parse::<f64>().ok()).is_some_and(|(a, b)| (a - b).abs() < 0.02)
            };
            let value = setting.choices.iter().find(same).map_or(value, |choice| choice.value.to_owned());
            found.insert(key, value);
        }
    }
    found
}

/// `text` with `changes` made: a key's own line replaced, a new one put at the end of its table, and `default`
/// takes the line out.
fn rewrite(text: &str, changes: &Values) -> String {
    let newline = if text.contains("\r\n") || text.is_empty() { "\r\n" } else { "\n" };
    let mut lines: Vec<String> = Vec::new();
    let mut section = String::new();
    let mut left = changes.clone();
    for line in text.trim_start_matches('\u{feff}').lines() {
        if let Some(opened) = table(line) {
            section = opened.to_owned();
        } else if let Some(key) = name(&section, line)
            && let Some(value) = changes.get(&key)
        {
            if left.remove(&key).is_some() && value != DEFAULT {
                lines.push(format!("{} = {}", key.rsplit('.').next().unwrap_or(&key), literal(value)));
            }
            continue;
        }
        lines.push(line.to_owned());
    }
    for (key, value) in left.iter().filter(|(_, value)| *value != DEFAULT) {
        let (section, key) = key.split_once('.').unwrap_or(("", key));
        let line = format!("{key} = {}", literal(value));
        let start = if section.is_empty() {
            Some(0)
        } else {
            lines.iter().position(|l| table(l) == Some(section)).map(|at| at + 1)
        };
        match start {
            Some(start) => {
                let end = lines[start..].iter().position(|l| table(l).is_some()).map_or(lines.len(), |n| start + n);
                let after = lines[start..end].iter().rposition(|l| !l.trim().is_empty()).map_or(start, |n| start + n + 1);
                lines.insert(after, line);
                // A first line above a table: an empty one between them.
                if section.is_empty() && after == 0 && lines.get(1).is_some_and(|l| table(l).is_some()) {
                    lines.insert(1, String::new());
                }
            }
            None => {
                if lines.last().is_some_and(|l| !l.trim().is_empty()) {
                    lines.push(String::new());
                }
                lines.push(format!("[{section}]"));
                lines.push(line);
            }
        }
    }
    if lines.is_empty() {
        return String::new();
    }
    lines.join(newline) + newline
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(pairs: &[(&str, &str)]) -> Values {
        pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
    }

    /// How many programs of the group still run.
    fn alive(group: &Group) -> u32 {
        use windows::Win32::System::JobObjects::{
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JobObjectBasicAccountingInformation, QueryInformationJobObject,
        };
        let mut told = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        // SAFETY: the structure this question writes, and its size.
        unsafe {
            QueryInformationJobObject(
                Some(group.0),
                JobObjectBasicAccountingInformation,
                (&raw mut told).cast(),
                size_of_val(&told) as u32,
                None,
            )
        }
        .unwrap();
        told.ActiveProcesses
    }

    fn within_seconds(mut done: impl FnMut() -> bool) -> bool {
        (0..100).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(50));
            done()
        })
    }

    #[test]
    fn stopping_ends_what_the_started_program_started_too() {
        let mut first = crate::process::command("cmd.exe");
        let mut child = first.args(["/c", "ping -n 30 127.0.0.1"]).stdout(Stdio::null()).spawn().unwrap();
        let group = Group::of(&child).unwrap();
        assert!(within_seconds(|| alive(&group) >= 2), "the second program is not in the group");
        group.end().unwrap();
        assert!(within_seconds(|| alive(&group) == 0));
        assert_eq!(child.wait().unwrap().code(), Some(1));
    }

    #[test]
    fn a_running_engine_is_seen() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = std::env::temp_dir().join(format!("upgrade-engine-in-use-{}", std::process::id()));
        fs::create_dir_all(root.join(FOLDER)).unwrap();
        assert!(!in_use(&root), "there is no engine");
        fs::write(exe(&root), b"MZ").unwrap();
        assert!(!in_use(&root));
        // As Windows holds the file of a running program: to be read only.
        let held = fs::OpenOptions::new().read(true).share_mode(1).open(exe(&root)).unwrap();
        assert!(in_use(&root));
        drop(held);
        assert!(!in_use(&root));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn runs_on_rdna_2_and_newer_only() {
        for name in ["AMD Radeon RX 6650 XT", "AMD Radeon RX 7900 XTX", "AMD Radeon RX 9070", "AMD Radeon RX 6600M"] {
            assert!(fits(Some(0x1002), Some(name)), "{name}");
        }
        for name in ["AMD Radeon RX 5700 XT", "AMD Radeon RX 580", "AMD Radeon RX 640", "AMD Radeon(TM) Graphics"] {
            assert!(!fits(Some(0x1002), Some(name)), "{name}");
        }
        assert!(!fits(Some(0x10de), Some("NVIDIA GeForce RTX 3060")));
        assert!(!fits(None, None));
    }

    #[test]
    fn each_card_gets_its_engine() {
        use Engine::{Amd, Classic, Continued};
        let card = |vendor: u32, name: &str| Hardware {
            vendor_id: Some(vendor),
            gpu: Some(name.to_owned()),
            ..crate::hardware::detect()
        };
        let amd = ready(&card(0x1002, "AMD Radeon RX 6650 XT"));
        assert_eq!(amd, [Amd, Continued, Classic]);
        let nvidia = ready(&card(0x10de, "NVIDIA GeForce RTX 4060"));
        assert_eq!(nvidia, [Continued, Classic]);
        for (mode, on_amd, on_nvidia) in
            [("auto", Amd, Continued), ("continued", Continued, Continued), ("classic", Classic, Classic)]
        {
            assert!(MODES.contains(&mode));
            assert_eq!(pick(mode, &amd), on_amd, "{mode}");
            assert_eq!(pick(mode, &nvidia), on_nvidia, "{mode}");
        }
    }

    #[test]
    fn an_engine_that_is_not_there_is_fetched() {
        let root = tempfile::tempdir().unwrap();
        for engine in [Engine::Amd, Engine::Continued] {
            let pack = pack(engine).unwrap();
            assert!(pack.wanted(root.path()) && !pack.is_there(root.path()), "{engine:?}");
            assert!(pack.urls.iter().all(|url| url.starts_with("https://")));
            assert!(pack.bytes > 0 && pack.sha256.len() == 64);
        }
        assert!(pack(Engine::Classic).is_none());
        fs::create_dir_all(root.path().join(FOLDER)).unwrap();
        fs::write(exe(root.path()), b"MZ").unwrap();
        assert!(!PACK.wanted(root.path()), "put there by hand");
    }

    #[test]
    #[ignore = "downloads both engines"]
    fn the_published_engines_can_be_fetched() {
        let root = tempfile::tempdir().unwrap();
        for engine in [Engine::Amd, Engine::Continued] {
            let pack = pack(engine).unwrap();
            pack.install(root.path(), &|| false, &mut |_, _| {}).unwrap();
            assert!(pack.is_there(root.path()) && !pack.wanted(root.path()), "{engine:?}");
        }
    }

    #[test]
    fn changes_keep_every_other_line() {
        let text = "game = 'D:\\Game'\n# mine\n[display]\nupscaler = \"fsr3\" # kept by hand\nfov = 1.2\n\n[keys]\nmenu = \"F5\"\n";
        let out = rewrite(text, &set(&[("display.upscaler", "fsr4"), ("display.vsync", "true"), ("graphics.lod_scale", "0.5")]));
        assert_eq!(
            out,
            "game = 'D:\\Game'\n# mine\n[display]\nupscaler = 'fsr4'\nfov = 1.2\nvsync = true\n\n[keys]\nmenu = \"F5\"\n\n[graphics]\nlod_scale = 0.5\n"
        );
        // Nothing to change: the same text.
        assert_eq!(rewrite(&out, &set(&[("display.upscaler", "fsr4")])), out);
        // `default` takes the line out, and another table's key of the same name stays.
        let two = "[a]\nlod_scale = 1\n[graphics]\nlod_scale = 0.5\n";
        assert_eq!(rewrite(two, &set(&[("graphics.lod_scale", DEFAULT)])), "[a]\nlod_scale = 1\n[graphics]\n");
    }

    #[test]
    fn a_new_file_opens_with_the_games_folder() {
        let mut text = rewrite("", &set(&[("display.output", "1920x1080"), ("title.console", "series-s")]));
        assert_eq!(text, "[display]\r\noutput = '1920x1080'\r\n\r\n[title]\r\nconsole = 'series-s'\r\n");
        text = rewrite(&text, &set(&[("game", "D:\\It's here\\Game")]));
        assert!(text.starts_with("game = \"D:\\\\It's here\\\\Game\"\r\n\r\n[display]\r\n"), "{text}");
        assert_eq!(rewrite(&text, &set(&[("game", "D:\\It's here\\Game")])), text);
    }

    #[test]
    fn values_come_back_as_choices() {
        let found = values("[display]\nframe_interval = 33.333333333333336\nupscaler = \"fsr3\"\nvsync = false # off\n[graphics]\nlod_scale = 0.65\n");
        assert_eq!(found, set(&[("display.frame_interval", "33.33"), ("display.upscaler", "fsr3"), ("display.vsync", "false"), ("graphics.lod_scale", "0.65")]));
    }

    #[test]
    fn every_start_value_is_a_choice() {
        for setting in SETTINGS {
            for start in [setting.start.0, setting.start.1] {
                assert!(setting.choices.iter().any(|choice| choice.value == start), "{} {start}", setting.key);
            }
        }
    }

    #[test]
    fn textures_start_by_the_cards_memory() {
        let start = |mb: Option<usize>| {
            let root = std::env::temp_dir().join(format!("ugta-engine-start-{}-{mb:?}", std::process::id()));
            fs::create_dir_all(root.join(FOLDER)).unwrap();
            let hw = Hardware { vram_bytes: mb.map(|mb| mb << 20), ..crate::hardware::detect() };
            create(&root, &hw).unwrap();
            let text = fs::read_to_string(root.join(FOLDER).join(FILE)).unwrap();
            fs::remove_dir_all(&root).unwrap();
            values(&text)["display.texture_detail"].clone()
        };
        assert_eq!(start(Some(4080)), "quarter");
        assert_eq!(start(Some(8146)), "half");
        assert_eq!(start(None), "half");
        assert_eq!(start(Some(12272)), "full");
    }

    #[test]
    fn saving_refuses_what_it_does_not_know() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join(FOLDER)).unwrap();
        assert!(save(root.path(), &set(&[("display.nothing", "1")])).is_err());
        assert!(save(root.path(), &set(&[("display.upscaler", "magic")])).is_err());
        let saved = save(root.path(), &set(&[("display.upscaler", "fsr4")])).unwrap();
        assert_eq!(saved, set(&[("display.upscaler", "fsr4")]));
    }

    #[test]
    fn a_lost_card_makes_the_next_start_safer_once() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join(FOLDER)).unwrap();
        fs::write(exe(root.path()), b"one build").unwrap();
        assert!(!covers_all(root.path()));
        assert!(card_lost(root.path()));
        assert!(covers_all(root.path()));
        assert!(!card_lost(root.path()), "already the safer start");
        // Another build starts as new.
        fs::write(exe(root.path()), b"another build").unwrap();
        assert!(!covers_all(root.path()));
    }

    #[test]
    fn reads_the_shader_progress() {
        assert_eq!(progress("shaders: 195/62992 (0%), 187 compiled, 8 cached, 0 failed, 51s"), Some((195, 62992)));
        assert_eq!(progress("shaders: heavy compiles: 12"), None);
        assert!(says_running("mapped at      0x140000000 (preferred 0x140000000)"));
        assert!(says_card_lost("ERROR VK_ERROR_DEVICE_LOST in vkQueueSubmit2"));
    }
}
