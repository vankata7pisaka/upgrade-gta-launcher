//! The F8 menu: players, trainer (A137), teleports, PvP and diagnostics. Local only: it moves and changes the
//! local player; what needs game commands it hands to the trainer as [`Action`]s (`dedicated::trainer`).
//!
//! A143 (0.0.91): the tester's redesign ("ReVIvedMP in-game menu", docs/F8-MENU.md) replaces the old text menu:
//! a page tree drawn by `MenuPanel` in the name-tag movie (`root.menu2`). Keys: F8 open/close, arrows move,
//! Enter select, Backspace back, Left/Right change, F search, Shift+Enter favourite/save; the old F-keys still
//! work (F9/F10 move, F11 select, F7 back, F6 change). `REVIVED_MENU=classic` brings back the old text menu
//! (F7 next page, F9/F10 up/down, F11 do it, F6 the page's second action).
use std::time::{Duration, Instant};
use std::{path::Path, sync::OnceLock};

use viper_rt::{engine, math::Vec3};
use windows_sys::Win32::{
    System::Threading::GetCurrentProcessId,
    UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
};

#[link(name = "user32")]
extern "system" {
    fn GetAsyncKeyState(key: i32) -> i16;
}

pub struct Preset {
    name: String,
    at: Vec3,
}
static PRESETS: OnceLock<Vec<Preset>> = OnceLock::new();

pub fn load_presets(path: &Path) -> Result<usize, String> {
    let data = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let mut rows = Vec::new();
    for row in data.lines().filter(|row| !row.trim().is_empty()) {
        let fields: Vec<_> = row.split('\t').collect();
        let [name, x, y, z] = fields.as_slice() else {
            continue;
        };
        let (Ok(x), Ok(y), Ok(z)) = (x.parse(), y.parse(), z.parse()) else {
            continue;
        };
        let at = Vec3::new(x, y, z);
        if !name.is_empty() && at.is_finite() {
            rows.push(Preset {
                name: name.chars().filter(|c| !c.is_control()).take(72).collect(),
                at,
            });
        }
    }
    rows.sort_by(|a, b| a.name.cmp(&b.name));
    let len = rows.len();
    PRESETS.set(rows).map_err(|_| "presets already loaded")?;
    Ok(len)
}

/// What the menu asks the trainer to do (it has the game commands; the menu only has positions).
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Into player `id`'s car (our copy of it), in a free seat.
    IntoCar(u8),
    God(bool),
    NeverWanted(bool),
    Heal,
    Repair,
    /// Spawn a vehicle of this model next to us and put us in it (replaces the last one spawned).
    Spawn(u64),
    /// Play as this ped model; `None`: back to our own character.
    Model(Option<u64>),
    /// A chat line or server command (`/passive on`).
    Chat(String),
    /// A143: fill body armor.
    Armor,
    /// A143: run speed multiplier (1.0 = the game's own).
    RunSpeed(f32),
    /// A143: stamina kept full.
    Stamina(bool),
    /// A143: a map waypoint at (x, y).
    WaypointAt(f32, f32),
    /// Upgrade GT(a): the car we sit in into our own slot (0 or 1).
    CarStore(u8),
    /// Upgrade GT(a): our own slot's car next to us.
    CarTake(u8),
}

/// What the trainer shows on the menu's pages.
#[derive(Default)]
pub struct View<'a> {
    pub god: bool,
    pub never_wanted: bool,
    /// Vehicle categories: (name, [(model hash, label)]).
    pub vehicles: &'a [(&'static str, Vec<(u64, String)>)],
    /// Ped models to play as: (None = our own character, label).
    pub models: &'a [(Option<u64>, String)],
    /// PvP: our state in words, and one line per other player.
    pub pvp_me: String,
    pub pvp_others: Vec<String>,
    /// Passive now (F11 on the PvP page turns it the other way).
    pub passive: bool,
    /// Teams server: F6 cycles our team.
    pub teams: bool,
    pub team: u8,
    /// The newest chat lines (server replies to /passive, /pvp).
    pub chat: Vec<String>,
    /// The trainer's answer to the last action.
    pub result: &'a str,
}

#[derive(Default)]
pub struct Menu {
    pressed: [bool; 6],
    tab: usize,
    /// Selected row per page.
    index: [usize; TABS.len()],
    /// Selected vehicle category.
    category: usize,
    peer_id: Option<u8>,
    pub open: bool,
    pub hide_tags: bool,
    saved: Option<Vec3>,
    /// "Skip this mission" was pressed once.
    skip_asked: Option<Instant>,
    /// A long teleport waiting for the destination's collision to load (A74): (where, since, height known).
    travel: Option<(Vec3, Instant, bool)>,
    message: String,
    pub text: String,
    pub log: Option<String>,
    /// Actions for the trainer, taken every tick.
    pub actions: Vec<Action>,
    /// A143: the new menu (see `poll_panel`).
    ui: Ui,
    /// What `root.menu2` shows: the head line and the rows ("" head: hidden).
    pub panel_head: String,
    pub panel_rows: String,
}

pub struct Player<'a> {
    pub id: u8,
    pub name: &'a str,
    pub at: Option<Vec3>,
    /// Our copy of their car exists (they drive or ride).
    pub in_car: bool,
    /// A143: the session's host (lowest id).
    pub host: bool,
}

/// How long a long teleport waits for collision before giving up (the player stays put).
const TRAVEL_TIMEOUT: Duration = Duration::from_secs(10);
const TABS: [&str; 7] = ["PLAYERS", "SELF", "VEHICLES", "MODEL", "TELEPORT", "PVP", "DIAGNOSTICS"];
const SELF_ROWS: [&str; 5] = ["God mode", "Never wanted", "Heal", "Teleport to waypoint", "Repair my vehicle"];
const PVP_ROWS: usize = 2;

impl Menu {
    /// Advances a pending long teleport: keeps asking for the destination's collision, and moves the player
    /// (or the car they sit in) only once `ground_z` finds ground near the destination height (no falling
    /// through an unloaded world). A waypoint has no height: any ground below 1500 m counts. Runs every tick,
    /// menu open or not (called by the trainer's tick).
    pub fn travel_step(&mut self, local: usize) {
        let Some((at, since, exact)) = self.travel else { return };
        if local == 0 {
            return;
        }
        engine::request_collision_at(at);
        let from = if exact { Vec3::new(at.x, at.y, at.z + 3.0) } else { Vec3::new(at.x, at.y, 1500.0) };
        let ground = engine::ground_z(from).filter(|z| !exact || (z - at.z).abs() <= 6.0);
        if let Some(z) = ground {
            let to = Vec3::new(at.x, at.y, z + 0.2);
            match unsafe { engine::ped_vehicle(local) } {
                Some(car) => unsafe {
                    engine::set_entity_position(car, Vec3::new(to.x, to.y, to.z + 1.0), true);
                },
                None => unsafe { engine::set_ped_position(local, to, true) },
            }
            self.travel = None;
            self.message = format!("Teleported ({:.1} s to load)", since.elapsed().as_secs_f32());
            self.log = Some(format!("long teleport landed at {:.1}, {:.1}, {:.1} after {:.1} s", at.x, at.y, z, since.elapsed().as_secs_f32()));
        } else if since.elapsed() >= TRAVEL_TIMEOUT {
            self.travel = None;
            self.message = "Destination didn't load in 10 s; stayed here".into();
            self.log = Some(format!("long teleport to {:.1}, {:.1}, {:.1} timed out", at.x, at.y, at.z));
        }
    }

    /// Teleports to `at` now if it is close and level, else after its collision loads.
    pub(super) fn go(&mut self, local: usize, here: Vec3, at: Vec3) -> String {
        if !at.is_finite() {
            return "Destination is not a valid position".into();
        }
        if here.distance(at) <= 35.0 && (at.z - here.z).abs() <= 3.0 && unsafe { engine::ped_vehicle(local) }.is_none() {
            unsafe { engine::set_ped_position(local, at, true) };
            return "Teleported".into();
        }
        self.travel = Some((at, Instant::now(), true));
        format!("Loading the destination ({:.0} m)...", here.distance(at))
    }

    /// To the map waypoint (A137): its height comes from the height map when it has one, else from the
    /// ground once loaded.
    pub fn waypoint(&mut self, local: usize) -> String {
        let Some((x, y)) = engine::waypoint() else {
            return "No waypoint set: mark one on the map first".into();
        };
        let here = unsafe { engine::position(local) };
        match engine::terrain_height(x, y) {
            Some(h) => self.travel = Some((Vec3::new(x, y, h), Instant::now(), true)),
            None => self.travel = Some((Vec3::new(x, y, 0.0), Instant::now(), false)),
        }
        self.log = Some(format!("waypoint teleport to {x:.1}, {y:.1}"));
        format!("To the waypoint ({:.0} m)...", (here.x - x).hypot(here.y - y))
    }

    /// The menu's page and keys; `local` is 0 while the player can't use it (pauses, cutscenes). Long teleports
    /// are stepped by the caller ([`Menu::travel_step`]), so test commands can use them too.
    pub fn poll(&mut self, players: &[Player], local: usize, stats: &str, view: &View) {
        if classic_menu() {
            self.poll_classic(players, local, stats, view);
        } else {
            self.poll_panel(players, local, stats, view);
        }
    }

    fn poll_classic(&mut self, players: &[Player], local: usize, stats: &str, view: &View) {
        const KEYS: [i32; 6] = [0x77, 0x76, 0x78, 0x79, 0x7a, 0x75]; // F8, F7, F9, F10, F11, F6
        let mut pid = 0;
        let foreground = unsafe { GetForegroundWindow() };
        if foreground.is_null() {
            return;
        }
        unsafe { GetWindowThreadProcessId(foreground, &mut pid) };
        if pid != unsafe { GetCurrentProcessId() } {
            return;
        }
        let down = KEYS.map(|key| unsafe { GetAsyncKeyState(key) } < 0);
        let [toggle, tab, prev, next, apply, alternate] = std::array::from_fn(|i| down[i] && !self.pressed[i]);
        self.pressed = down;
        let shift = unsafe { GetAsyncKeyState(0x10) } < 0;
        if toggle {
            self.open = !self.open;
        }
        if !self.open || local == 0 {
            self.text.clear();
            return;
        }
        let here = unsafe { engine::position(local) };
        if tab {
            self.tab = (self.tab + 1) % TABS.len();
            self.peer_id = None;
            self.message.clear();
        }
        let presets = PRESETS.get().map(Vec::as_slice).unwrap_or_default();
        if self.tab == 0 {
            if let Some(i) = self.peer_id.and_then(|id| players.iter().position(|p| p.id == id)) {
                self.index[0] = i;
            }
        }
        if self.tab == 2 && alternate && !view.vehicles.is_empty() {
            self.category = (self.category + 1) % view.vehicles.len();
            self.index[2] = 0;
        }
        let cars = view.vehicles.get(self.category);
        let len = match self.tab {
            0 => players.len(),
            1 => SELF_ROWS.len(),
            2 => cars.map_or(0, |c| c.1.len()),
            3 => view.models.len(),
            4 => presets.len() + 1,
            5 => PVP_ROWS,
            _ => 0,
        };
        let step = if shift { 10 } else { 1 };
        let i = &mut self.index[self.tab];
        if len > 0 {
            *i = (*i).min(len - 1);
            if prev {
                *i = (*i + len - step % len) % len;
            }
            if next {
                *i = (*i + step) % len;
            }
        }
        let i = *i;
        let mut msg = None;
        let page = match self.tab {
            0 => match players.get(i) {
                Some(p) => {
                    self.peer_id = Some(p.id);
                    if apply {
                        msg = Some(match p.at {
                            Some(at) => self.go(local, here, at),
                            None => "Their body is still loading".into(),
                        });
                    }
                    if alternate {
                        msg = Some(if p.in_car {
                            self.actions.push(Action::IntoCar(p.id));
                            format!("Into {}'s car...", p.name)
                        } else {
                            "They are not in a car".into()
                        });
                    }
                    let distance = p.at.map(|at| format!("{:.0} m away", here.distance(at))).unwrap_or_else(|| "body loading".into());
                    let car = if p.in_car { "  [in a car]" } else { "" };
                    let list: String = players
                        .iter()
                        .enumerate()
                        .map(|(k, q)| format!("{} #{} {}\n", if k == i { ">" } else { " " }, q.id, q.name))
                        .collect();
                    format!("PLAYERS  {}/{len}   {distance}{car}\n{list}F11  Teleport to player   F6  Into their car", i + 1)
                }
                None => "PLAYERS\nNo other players here yet".into(),
            },
            1 => {
                if apply {
                    msg = Some(match i {
                        0 => {
                            self.actions.push(Action::God(!view.god));
                            format!("God mode {}", if view.god { "off" } else { "on" })
                        }
                        1 => {
                            self.actions.push(Action::NeverWanted(!view.never_wanted));
                            format!("Never wanted {}", if view.never_wanted { "off" } else { "on" })
                        }
                        2 => {
                            self.actions.push(Action::Heal);
                            "Healed".into()
                        }
                        3 => self.waypoint(local),
                        _ => {
                            self.actions.push(Action::Repair);
                            "Repairing...".into()
                        }
                    });
                }
                let rows: String = SELF_ROWS
                    .iter()
                    .enumerate()
                    .map(|(k, name)| {
                        let state = match k {
                            0 => if view.god { "  ON" } else { "  off" },
                            1 => if view.never_wanted { "  ON" } else { "  off" },
                            _ => "",
                        };
                        format!("{} {name}{state}\n", if k == i { ">" } else { " " })
                    })
                    .collect();
                format!("SELF\n{rows}F11  Do it / switch")
            }
            2 => match cars {
                Some((cat, list)) if !list.is_empty() => {
                    let (hash, label) = &list[i];
                    if apply {
                        self.actions.push(Action::Spawn(*hash));
                        msg = Some(format!("Spawning {label}..."));
                    }
                    let near: String = (i.saturating_sub(2)..(i + 3).min(list.len()))
                        .map(|k| format!("{} {}\n", if k == i { ">" } else { " " }, list[k].1))
                        .collect();
                    format!("VEHICLES  {cat} ({}/{})  {}/{len}\n{near}F11  Spawn and get in   F6  Next category\nShift+F9/F10  10 at a time", self.category + 1, view.vehicles.len(), i + 1)
                }
                Some((cat, _)) => format!("VEHICLES  {cat}\nNone in this category\nF6  Next category"),
                None => "VEHICLES\nReading the game's vehicle list...".into(),
            },
            3 => match view.models.get(i) {
                Some((hash, label)) => {
                    if apply {
                        self.actions.push(Action::Model(*hash));
                        msg = Some(format!("Changing to {label}..."));
                    }
                    let near: String = (i.saturating_sub(2)..(i + 3).min(view.models.len()))
                        .map(|k| format!("{} {}\n", if k == i { ">" } else { " " }, view.models[k].1))
                        .collect();
                    format!("MODEL  {}/{len}\n{near}F11  Play as this   (on foot only)\nShift+F9/F10  10 at a time", i + 1)
                }
                None => "MODEL\nReading the game's models...".into(),
            },
            4 => {
                if i == 0 {
                    if apply {
                        msg = Some(self.waypoint(local));
                    }
                    format!("TELEPORT  1/{len}\n> Map waypoint\nF11  Teleport (in a car: with the car)")
                } else {
                    let p = &presets[i - 1];
                    if apply {
                        msg = Some(self.go(local, here, p.at));
                    }
                    format!("TELEPORT  {}/{len}\n> {}  ({:.0} m away)\nF11  Teleport   Shift+F9/F10  10 at a time", i + 1, p.name, here.distance(p.at))
                }
            }
            5 => {
                if apply {
                    let line = match i {
                        0 if view.passive => "/passive off",
                        0 => "/passive on",
                        _ => "/pvp status",
                    };
                    self.actions.push(Action::Chat(line.into()));
                    msg = Some(format!("Sent {line}"));
                }
                if alternate && view.teams {
                    let team = (view.team + 1) % 5;
                    self.actions.push(Action::Chat(format!("/team {team}")));
                    msg = Some(format!("Sent /team {team}"));
                }
                let rows = [if view.passive { "Leave passive mode (PvP on)" } else { "Passive mode (nobody can hurt you)" }, "Ask the server for my status"];
                let rows: String = rows.iter().enumerate().map(|(k, r)| format!("{} {r}\n", if k == i { ">" } else { " " })).collect();
                let others: String = view.pvp_others.iter().map(|l| format!("  {l}\n")).collect();
                let chat: String = view.chat.iter().rev().take(3).rev().map(|l| format!("  {l}\n")).collect();
                let team = if view.teams { "   F6  Next team" } else { "" };
                format!("PVP   {}\n{rows}{others}{chat}F11  Do it{team}", view.pvp_me)
            }
            _ => {
                if alternate {
                    self.saved = Some(here);
                    msg = Some("Saved this position".into());
                }
                if next {
                    self.hide_tags = !self.hide_tags;
                }
                if prev {
                    self.log = Some(format!("{stats} | local {:.2}, {:.2}, {:.2}", here.x, here.y, here.z));
                    msg = Some("Diagnostics written to revived.log".into());
                }
                if apply {
                    msg = Some(match self.saved {
                        Some(at) => self.go(local, here, at),
                        None => "No position saved (F6 saves one)".into(),
                    });
                }
                format!(
                    "DIAGNOSTICS\n{stats}\nLocal {:.2}, {:.2}, {:.2}\nF9  Log snapshot   F10  Tags: {}\nF6  Save position   F11  Return",
                    here.x,
                    here.y,
                    here.z,
                    if self.hide_tags { "off" } else { "on" }
                )
            }
        };
        if let Some(m) = msg {
            self.message = m;
        } else if !view.result.is_empty() && self.message.ends_with("...") {
            // The trainer's answer replaces "Spawning ...", "Changing to ...".
            self.message = view.result.to_string();
        }
        self.text = format!(
            "ReVIved   F8 Close   F7 Page {}/{}: {}   F9/F10 Browse\n\n{page}\n{}",
            self.tab + 1,
            TABS.len(),
            TABS[self.tab],
            self.message
        );
    }
}

// ---------------------------------------------------------------------------------------------------------------
// A143: the new menu.

/// `REVIVED_MENU=classic`: the old text menu.
fn classic_menu() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("REVIVED_MENU").is_ok_and(|v| v.eq_ignore_ascii_case("classic")))
}

const THEME_KEYS: [&str; 5] = ["original", "slate", "daylight", "leonida-dusk", "warming"];
const THEME_NAMES: [&str; 5] = ["Original", "Slate", "Daylight", "Leonida dusk", "Warming"];
const SIZES: [u32; 3] = [90, 100, 115];
const SPEEDS: [f32; 6] = [1.0, 1.2, 1.4, 1.6, 1.8, 2.0];
/// Rows shown at once; the rest scroll.
const MAX_ROWS: usize = 12;
/// What a hotkey can do (Settings › Controls and hotkeys).
const BINDABLE: [&str; 6] = ["God mode", "Never wanted", "Heal", "Teleport to waypoint", "Repair my vehicle", "Spawn first favourite car"];
/// Keys a hotkey can use: F1–F5, F12 and the numpad digits (F6–F11 and the arrows belong to the menu).
const BIND_KEYS: [(i32, &str); 16] = [
    (0x70, "F1"),
    (0x71, "F2"),
    (0x72, "F3"),
    (0x73, "F4"),
    (0x74, "F5"),
    (0x7B, "F12"),
    (0x60, "Num 0"),
    (0x61, "Num 1"),
    (0x62, "Num 2"),
    (0x63, "Num 3"),
    (0x64, "Num 4"),
    (0x65, "Num 5"),
    (0x66, "Num 6"),
    (0x67, "Num 7"),
    (0x68, "Num 8"),
    (0x69, "Num 9"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum Page {
    #[default]
    Main,
    StoryCoop,
    Players,
    Player(u8),
    Me,
    Appearance,
    Models,
    Vehicles,
    Weapons,
    Teleport,
    Places,
    Spots,
    World,
    Pvp,
    Hud,
    Settings,
    Keys,
    Diag,
}

impl Page {
    fn searchable(self) -> bool {
        matches!(self, Page::Models | Page::Vehicles | Page::Places)
    }
}

/// What a row does.
#[derive(Clone, Debug, PartialEq)]
enum Op {
    None,
    Go(Page),
    God,
    Never,
    Heal,
    Armor,
    RunSpeed,
    Stamina,
    Model(Option<u64>),
    VehCat,
    Spawn(u64),
    Repair,
    Waypoint,
    ToPlayer(u8),
    IntoCar(u8),
    WaypointTo(u8),
    Place(usize),
    Spot(usize),
    SaveSpot,
    Back,
    Coords,
    Passive,
    Team,
    PvpStatus,
    Tags,
    Theme,
    Classic,
    Side,
    Size,
    Layout,
    Bind(usize),
    Log,
    SavePos,
    ReturnPos,
    CoopReunite,
    CoopSkipMission,
    CoopPassHost,
    CoopSwap,
    CoopStealth,
    CoopLockMissions,
    CoopSaveNow,
    CoopAutoReunite,
    CoopSharedScenes,
    CarStore(u8),
    CarTake(u8),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Sub,
    Toggle(bool),
    List,
    Slider(f32),
    Act,
    Locked,
    Info,
}

struct Row {
    label: String,
    kind: Kind,
    /// Right-hand text: a list's value, a slider's number, a lock's reason, a count.
    value: String,
    desc: String,
    new: bool,
    star: bool,
    op: Op,
}

fn row(label: impl Into<String>, kind: Kind, value: impl Into<String>, desc: impl Into<String>, op: Op) -> Row {
    Row { label: label.into(), kind, value: value.into(), desc: desc.into(), new: false, star: false, op }
}

fn locked(label: &str, why: &str, desc: &str) -> Row {
    row(label, Kind::Locked, why, desc, Op::None)
}

/// What the menu keeps between sessions: `%APPDATA%\ReVIved\menu.txt`, `key=value` lines. Local only.
#[derive(Clone, Debug, PartialEq)]
struct Prefs {
    theme: usize,
    classic_row: bool,
    right: bool,
    size: usize,
    classic_keys: bool,
    run_speed: usize,
    stamina: bool,
    favs: Vec<u64>,
    spots: Vec<(String, Vec3)>,
    binds: [Option<i32>; BINDABLE.len()],
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs { theme: launcher_theme(), classic_row: false, right: false, size: 1, classic_keys: false, run_speed: 0, stamina: false, favs: Vec::new(), spots: Vec::new(), binds: [None; BINDABLE.len()] }
    }
}

fn prefs_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("APPDATA").map(|a| Path::new(&a).join("ReVIved"))
}

/// The launcher's theme (Settings › Themes), the menu's default.
fn launcher_theme() -> usize {
    let Some(text) = prefs_dir().and_then(|d| std::fs::read_to_string(d.join("launcher.toml")).ok()) else { return 0 };
    text.lines()
        .filter_map(|l| l.trim().strip_prefix("theme"))
        .filter_map(|r| r.trim_start().strip_prefix('='))
        .filter_map(|v| THEME_KEYS.iter().position(|k| *k == v.trim().trim_matches('"')))
        .next()
        .unwrap_or(0)
}

impl Prefs {
    fn load() -> Prefs {
        let mut p = Prefs::default();
        let Some(text) = prefs_dir().and_then(|d| std::fs::read_to_string(d.join("menu.txt")).ok()) else { return p };
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let n = v.trim().parse::<usize>().ok();
            match k.trim() {
                "theme" => p.theme = THEME_KEYS.iter().position(|t| *t == v.trim()).unwrap_or(p.theme),
                "classic_row" => p.classic_row = v.trim() == "1",
                "right" => p.right = v.trim() == "1",
                "size" => p.size = n.unwrap_or(1).min(SIZES.len() - 1),
                "classic_keys" => p.classic_keys = v.trim() == "1",
                "run_speed" => p.run_speed = n.unwrap_or(0).min(SPEEDS.len() - 1),
                "stamina" => p.stamina = v.trim() == "1",
                "fav" => {
                    if let Ok(h) = u64::from_str_radix(v.trim(), 16) {
                        if p.favs.len() < 64 && !p.favs.contains(&h) {
                            p.favs.push(h);
                        }
                    }
                }
                "spot" => {
                    let f: Vec<&str> = v.split('\t').collect();
                    if let [name, x, y, z] = f.as_slice() {
                        if let (Ok(x), Ok(y), Ok(z)) = (x.parse(), y.parse(), z.parse()) {
                            let at = Vec3::new(x, y, z);
                            if at.is_finite() && p.spots.len() < 64 {
                                p.spots.push((name.chars().filter(|c| !c.is_control()).take(40).collect(), at));
                            }
                        }
                    }
                }
                k if k.starts_with("bind") => {
                    if let (Ok(i), Ok(key)) = (k[4..].parse::<usize>(), v.trim().parse::<i32>()) {
                        if i < BINDABLE.len() && BIND_KEYS.iter().any(|(c, _)| *c == key) {
                            p.binds[i] = Some(key);
                        }
                    }
                }
                _ => {}
            }
        }
        p
    }

    fn save(&self) {
        let Some(dir) = prefs_dir() else { return };
        let mut out = format!(
            "theme={}\nclassic_row={}\nright={}\nsize={}\nclassic_keys={}\nrun_speed={}\nstamina={}\n",
            THEME_KEYS[self.theme], self.classic_row as u8, self.right as u8, self.size, self.classic_keys as u8, self.run_speed, self.stamina as u8
        );
        for h in &self.favs {
            out += &format!("fav={h:x}\n");
        }
        for (name, at) in &self.spots {
            out += &format!("spot={name}\t{}\t{}\t{}\n", at.x, at.y, at.z);
        }
        for (i, b) in self.binds.iter().enumerate() {
            if let Some(k) = b {
                out += &format!("bind{i}={k}\n");
            }
        }
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join("menu.txt"), out);
    }
}

/// Typing into the menu: a search, or coordinates.
#[derive(Clone, Debug, PartialEq)]
enum Typing {
    Search,
    Coords,
}

#[derive(Default)]
struct Ui {
    prefs: Option<Prefs>,
    page: Page,
    sel: usize,
    /// Pages to go back to, with their selected row.
    stack: Vec<(Page, usize)>,
    /// Key states last tick: [up, down, left, right, enter, back, f, esc, f7, f9, f10, f11, f6].
    held: [bool; 13],
    /// The key held for repeat and when it repeats next.
    repeat: Option<(usize, Instant)>,
    typing: Option<Typing>,
    typed: String,
    /// The search kept on a searchable page.
    query: String,
    letters: Vec<bool>,
    toast: Option<(String, Instant)>,
    /// Where the last teleport started (Teleport › Back to the last spot).
    last_spot: Option<Vec3>,
    /// Settings › Controls: the hotkey being set.
    binding: Option<usize>,
    bind_held: [bool; BIND_KEYS.len()],
    /// Run speed and stamina told to the trainer once at start.
    applied: bool,
}

/// Letters, digits and punctuation the search box takes: (virtual key, character).
fn letter_keys() -> [(i32, char); 52] {
    let mut out = [(0, ' '); 52];
    for i in 0..26 {
        out[i] = (0x41 + i as i32, (b'a' + i as u8) as char);
    }
    for i in 0..10 {
        out[26 + i] = (0x30 + i as i32, (b'0' + i as u8) as char);
    }
    for i in 0..10 {
        out[36 + i] = (0x60 + i as i32, (b'0' + i as u8) as char);
    }
    out[46] = (0x20, ' ');
    out[47] = (0xBC, ',');
    out[48] = (0xBD, '-');
    out[49] = (0xBE, '.');
    out[50] = (0x6D, '-');
    out[51] = (0x6E, '.');
    out
}

static FG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A key held now, while the game is in front.
pub(super) fn key(vk: i32) -> bool {
    FG.load(std::sync::atomic::Ordering::Relaxed) && unsafe { GetAsyncKeyState(vk) < 0 }
}

/// Runner jobs (`menu key K`, `menu type TEXT`): presses taken on the next tick.
static INJECTED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

pub fn inject(k: &str) -> bool {
    let ok = matches!(k, "up" | "down" | "left" | "right" | "enter" | "back" | "shiftenter" | "search");
    if ok {
        if let Ok(mut q) = INJECTED.lock() {
            q.push(k.to_string());
        }
    }
    ok
}

pub fn inject_text(t: &str) {
    if let Ok(mut q) = INJECTED.lock() {
        q.push(format!("text:{t}"));
    }
}

impl Menu {
    fn prefs(&mut self) -> &mut Prefs {
        self.ui.prefs.get_or_insert_with(Prefs::load)
    }

    fn say(&mut self, msg: impl Into<String>) {
        self.ui.toast = Some((msg.into(), Instant::now()));
    }

    /// Teleport with "back" remembered.
    fn go_from(&mut self, local: usize, here: Vec3, at: Vec3) -> String {
        self.ui.last_spot = Some(here);
        self.go(local, here, at)
    }

    fn poll_panel(&mut self, players: &[Player], local: usize, stats: &str, view: &View) {
        if !self.ui.applied {
            self.ui.applied = true;
            let p = self.prefs().clone();
            if p.run_speed != 0 {
                self.actions.push(Action::RunSpeed(SPEEDS[p.run_speed]));
            }
            if p.stamina {
                self.actions.push(Action::Stamina(true));
            }
        }
        // Keys count only while the game is in front (runner jobs inject theirs either way).
        let mut pid = 0;
        let foreground = unsafe { GetForegroundWindow() };
        if !foreground.is_null() {
            unsafe { GetWindowThreadProcessId(foreground, &mut pid) };
        }
        let fg = !foreground.is_null() && pid == unsafe { GetCurrentProcessId() };
        FG.store(fg, std::sync::atomic::Ordering::Relaxed);
        let f8 = key(0x77);
        let toggle = f8 && !self.pressed[0];
        self.pressed[0] = f8;
        if toggle {
            self.open = !self.open;
            self.ui.typing = None;
        }
        // Hotkeys work with the menu closed too (not while typing or setting one).
        if local != 0 && self.ui.typing.is_none() {
            self.hotkeys(local, view);
        }
        if !self.open || local == 0 {
            self.text.clear();
            self.panel_head.clear();
            self.panel_rows.clear();
            return;
        }
        let here = unsafe { engine::position(local) };
        // Keys: edges, with repeat for up/down/left/right after 0.4 s (every 0.08 s).
        const VKS: [i32; 13] = [0x26, 0x28, 0x25, 0x27, 0x0D, 0x08, 0x46, 0x1B, 0x76, 0x78, 0x79, 0x7A, 0x75];
        let down = VKS.map(key);
        let mut hit = [false; 13];
        for i in 0..13 {
            hit[i] = down[i] && !self.ui.held[i];
        }
        let now = Instant::now();
        for i in [0, 1, 2, 3, 9, 10] {
            if hit[i] {
                self.ui.repeat = Some((i, now + Duration::from_millis(400)));
            }
        }
        if let Some((i, at)) = self.ui.repeat {
            if !down[i] {
                self.ui.repeat = None;
            } else if now >= at {
                hit[i] = true;
                self.ui.repeat = Some((i, now + Duration::from_millis(80)));
            }
        }
        self.ui.held = down;
        let mut shift = key(0x10);
        // Runner jobs: one injected press per tick.
        let injected = INJECTED.lock().ok().and_then(|mut q| if q.is_empty() { None } else { Some(q.remove(0)) });
        match injected.as_deref() {
            Some("up") => hit[0] = true,
            Some("down") => hit[1] = true,
            Some("left") => hit[2] = true,
            Some("right") => hit[3] = true,
            Some("enter") => hit[4] = true,
            Some("back") => hit[5] = true,
            Some("search") => hit[6] = true,
            Some("shiftenter") => {
                hit[4] = true;
                shift = true;
            }
            Some(t) if t.starts_with("text:") && self.ui.typing.is_some() => {
                self.ui.typed = t[5..].to_string();
                if self.ui.typing == Some(Typing::Search) {
                    self.ui.query = self.ui.typed.clone();
                }
            }
            _ => {}
        }
        // Setting a hotkey: the next bindable key, Backspace clears, Esc cancels.
        if let Some(b) = self.ui.binding {
            let keys = BIND_KEYS.map(|(vk, _)| key(vk));
            let pressed = keys.iter().zip(self.ui.bind_held.iter()).position(|(d, h)| *d && !*h);
            self.ui.bind_held = keys;
            if let Some(i) = pressed {
                self.prefs().binds[b] = Some(BIND_KEYS[i].0);
                self.prefs().save();
                self.ui.binding = None;
                self.say(format!("{} on {}", BINDABLE[b], BIND_KEYS[i].1));
            } else if hit[5] {
                self.prefs().binds[b] = None;
                self.prefs().save();
                self.ui.binding = None;
                self.say(format!("{}: no hotkey", BINDABLE[b]));
            } else if hit[7] {
                self.ui.binding = None;
            }
            hit = [false; 13];
        }
        // Typing: letters, digits, space and comma; Backspace deletes; Enter keeps; Esc clears.
        if let Some(t) = self.ui.typing.clone() {
            let keys = letter_keys();
            for (j, (vk, c)) in keys.iter().enumerate() {
                let d = key(*vk);
                if d && !self.ui.letters.get(j).copied().unwrap_or(true) && self.ui.typed.len() < 40 {
                    self.ui.typed.push(*c);
                }
                if let Some(l) = self.ui.letters.get_mut(j) {
                    *l = d;
                }
            }
            if hit[5] {
                if self.ui.typed.pop().is_none() {
                    self.ui.typing = None;
                }
            } else if hit[7] {
                self.ui.typed.clear();
                self.ui.typing = None;
                if t == Typing::Search {
                    self.ui.query.clear();
                }
            } else if hit[4] {
                self.ui.typing = None;
                if t == Typing::Coords {
                    let msg = match parse_coords(&self.ui.typed) {
                        Some((at, true)) => self.go_from(local, here, at),
                        Some((at, false)) => {
                            // No height given: land on the ground there, as a waypoint does.
                            self.ui.last_spot = Some(here);
                            self.travel = Some((at, Instant::now(), false));
                            format!("Loading the destination ({:.0} m)...", (here.x - at.x).hypot(here.y - at.y))
                        }
                        None => "Type X, Y, Z (Z may be left out)".into(),
                    };
                    self.say(msg);
                    self.ui.typed.clear();
                }
            }
            if t == Typing::Search {
                self.ui.query = self.ui.typed.clone();
            }
            hit = [false; 13];
        } else {
            self.ui.letters = letter_keys().map(|(vk, _)| key(vk)).to_vec();
        }
        let (title, rows) = self.page_rows(self.ui.page, players, here, stats, view);
        let len = rows.len();
        // Move.
        if len > 0 {
            let step = if shift { 10 } else { 1 };
            if hit[0] || hit[9] {
                self.ui.sel = (self.ui.sel + len - step % len) % len;
            }
            if hit[1] || hit[10] {
                self.ui.sel = (self.ui.sel + step) % len;
            }
            self.ui.sel = self.ui.sel.min(len - 1);
        } else {
            self.ui.sel = 0;
        }
        if hit[6] && self.ui.page.searchable() {
            self.ui.typing = Some(Typing::Search);
            self.ui.typed = self.ui.query.clone();
            self.ui.letters = letter_keys().map(|(vk, _)| key(vk)).to_vec();
        }
        if hit[5] || hit[8] {
            if !self.ui.query.is_empty() && self.ui.page.searchable() {
                self.ui.query.clear();
            } else if let Some((page, sel)) = self.ui.stack.pop() {
                self.ui.page = page;
                self.ui.sel = sel;
            } else {
                self.open = false;
            }
        }
        if let Some(r) = rows.get(self.ui.sel) {
            let dir = if hit[2] {
                -1
            } else if hit[3] || hit[12] {
                1
            } else {
                0
            };
            let enter = hit[4] || hit[11];
            if enter || dir != 0 {
                let op = r.op.clone();
                let kind = r.kind;
                if kind == Kind::Locked {
                    if enter {
                        self.say(format!("Locked: {}", r.value));
                    }
                } else if enter && shift {
                    self.shift_enter(&op, here);
                } else if dir == 0 || matches!(kind, Kind::List | Kind::Slider(_) | Kind::Toggle(_)) {
                    self.activate(&op, dir, local, here, players, view);
                }
            }
        }
        // The page again: what was just done may have changed it (a toggle, another page).
        drop(rows);
        let _ = title;
        let (title, rows) = self.page_rows(self.ui.page, players, here, stats, view);
        self.draw(&title, &rows, view);
        self.text.clear();
    }

    /// Shift+Enter: a vehicle becomes a favourite (or stops being one), a saved spot is removed; anywhere else
    /// this spot is saved.
    fn shift_enter(&mut self, op: &Op, here: Vec3) {
        match op {
            Op::Spawn(h) => {
                let h = *h;
                let p = self.prefs();
                let msg = if let Some(i) = p.favs.iter().position(|f| *f == h) {
                    p.favs.remove(i);
                    "Removed from favourites"
                } else {
                    p.favs.insert(0, h);
                    p.favs.truncate(64);
                    "Added to favourites"
                };
                p.save();
                self.say(msg);
            }
            Op::Spot(i) => {
                let i = *i;
                let p = self.prefs();
                if i < p.spots.len() {
                    let (name, _) = p.spots.remove(i);
                    p.save();
                    self.say(format!("Removed {name}"));
                }
            }
            _ => self.save_spot(here),
        }
    }

    fn save_spot(&mut self, here: Vec3) {
        let p = self.prefs();
        if p.spots.len() >= 64 {
            self.say("64 spots saved already: remove one first");
            return;
        }
        let name = format!("Spot {}", p.spots.len() + 1);
        p.spots.push((name.clone(), here));
        p.save();
        self.say(format!("Saved as {name}"));
    }

    fn hotkeys(&mut self, local: usize, view: &View) {
        let binds = self.prefs().binds;
        let mut fire = None;
        for (i, b) in binds.iter().enumerate() {
            let Some(vk) = *b else { continue };
            let j = BIND_KEYS.iter().position(|(k, _)| *k == vk).unwrap_or(0);
            let d = key(vk);
            if d && !self.ui.bind_held[j] && self.ui.binding.is_none() {
                fire = Some(i);
            }
        }
        if self.ui.binding.is_none() {
            self.ui.bind_held = BIND_KEYS.map(|(vk, _)| key(vk));
        }
        let Some(i) = fire else { return };
        let msg = match i {
            0 => {
                self.actions.push(Action::God(!view.god));
                format!("God mode {}", if view.god { "off" } else { "on" })
            }
            1 => {
                self.actions.push(Action::NeverWanted(!view.never_wanted));
                format!("Never wanted {}", if view.never_wanted { "off" } else { "on" })
            }
            2 => {
                self.actions.push(Action::Heal);
                "Healed".into()
            }
            3 => {
                self.ui.last_spot = Some(unsafe { engine::position(local) });
                self.waypoint(local)
            }
            4 => {
                self.actions.push(Action::Repair);
                "Repairing...".into()
            }
            _ => match self.prefs().favs.first().copied() {
                Some(h) => {
                    self.actions.push(Action::Spawn(h));
                    "Spawning your favourite...".into()
                }
                None => "No favourite car yet (Shift+Enter on one in Vehicles)".into(),
            },
        };
        self.say(msg);
    }

    fn activate(&mut self, op: &Op, dir: i32, local: usize, here: Vec3, players: &[Player], view: &View) {
        let step = |v: usize, n: usize| if dir < 0 { (v + n - 1) % n } else { (v + 1) % n };
        let msg: Option<String> = match op {
            Op::None => None,
            Op::Go(page) => {
                self.ui.stack.push((self.ui.page, self.ui.sel));
                self.ui.page = *page;
                self.ui.sel = 0;
                self.ui.query.clear();
                None
            }
            Op::God => {
                self.actions.push(Action::God(!view.god));
                Some(format!("God mode {}", if view.god { "off" } else { "on" }))
            }
            Op::Never => {
                self.actions.push(Action::NeverWanted(!view.never_wanted));
                Some(format!("Never wanted {}", if view.never_wanted { "off" } else { "on" }))
            }
            Op::Heal => {
                self.actions.push(Action::Heal);
                Some("Healed".into())
            }
            Op::Armor => {
                self.actions.push(Action::Armor);
                Some("Armor...".into())
            }
            Op::RunSpeed => {
                let p = self.prefs();
                p.run_speed = if dir < 0 { p.run_speed.saturating_sub(1) } else { (p.run_speed + 1).min(SPEEDS.len() - 1) };
                if dir == 0 && p.run_speed == SPEEDS.len() - 1 {
                    p.run_speed = 0;
                }
                let v = SPEEDS[p.run_speed];
                p.save();
                self.actions.push(Action::RunSpeed(v));
                Some(format!("Run speed {v:.1}×"))
            }
            Op::Stamina => {
                let p = self.prefs();
                p.stamina = !p.stamina;
                let on = p.stamina;
                p.save();
                self.actions.push(Action::Stamina(on));
                Some(format!("Infinite stamina {}", if on { "on" } else { "off" }))
            }
            Op::Model(h) => {
                self.actions.push(Action::Model(*h));
                Some(if h.is_some() { "Changing model...".into() } else { "Back to your own character...".into() })
            }
            Op::VehCat => {
                let n = view.vehicles.len() + usize::from(!self.prefs().favs.is_empty());
                if n > 0 {
                    self.category = step(self.category, n);
                }
                None
            }
            Op::Spawn(h) => {
                self.actions.push(Action::Spawn(*h));
                Some("Spawning...".into())
            }
            Op::Repair => {
                self.actions.push(Action::Repair);
                Some("Repairing...".into())
            }
            Op::Waypoint => {
                self.ui.last_spot = Some(here);
                Some(self.waypoint(local))
            }
            Op::ToPlayer(id) => match players.iter().find(|p| p.id == *id) {
                Some(Player { at: Some(at), .. }) => Some(self.go_from(local, here, *at)),
                Some(_) => Some("Their body is still loading".into()),
                None => Some("They left".into()),
            },
            Op::IntoCar(id) => {
                self.actions.push(Action::IntoCar(*id));
                Some("Into their car...".into())
            }
            Op::WaypointTo(id) => match players.iter().find(|p| p.id == *id).and_then(|p| p.at) {
                Some(at) => {
                    self.actions.push(Action::WaypointAt(at.x, at.y));
                    Some("Waypoint set".into())
                }
                None => Some("Their body is still loading".into()),
            },
            Op::Place(i) => match PRESETS.get().and_then(|p| p.get(*i)) {
                Some(p) => Some(self.go_from(local, here, p.at)),
                None => None,
            },
            Op::Spot(i) => match self.prefs().spots.get(*i).cloned() {
                Some((_, at)) => Some(self.go_from(local, here, at)),
                None => None,
            },
            Op::SaveSpot => {
                self.save_spot(here);
                None
            }
            Op::Back => match self.ui.last_spot {
                Some(at) => {
                    let m = self.go(local, here, at);
                    self.ui.last_spot = Some(here);
                    Some(m)
                }
                None => Some("No teleport to go back from yet".into()),
            },
            Op::Coords => {
                self.ui.typing = Some(Typing::Coords);
                self.ui.typed.clear();
                self.ui.letters = letter_keys().map(|(vk, _)| key(vk)).to_vec();
                Some("Type X, Y, Z and press Enter".into())
            }
            Op::Passive => {
                let line = if view.passive { "/passive off" } else { "/passive on" };
                self.actions.push(Action::Chat(line.into()));
                Some(format!("Sent {line}"))
            }
            Op::Team => {
                let team = if dir < 0 { (view.team + 4) % 5 } else { (view.team + 1) % 5 };
                self.actions.push(Action::Chat(format!("/team {team}")));
                Some(format!("Sent /team {team}"))
            }
            Op::PvpStatus => {
                self.actions.push(Action::Chat("/pvp status".into()));
                Some("Asked the server".into())
            }
            Op::Tags => {
                self.hide_tags = !self.hide_tags;
                Some(format!("Name tags {}", if self.hide_tags { "off" } else { "on" }))
            }
            Op::Theme => {
                let p = self.prefs();
                p.theme = step(p.theme, THEME_KEYS.len());
                p.save();
                None
            }
            Op::Classic => {
                let p = self.prefs();
                p.classic_row = !p.classic_row;
                p.save();
                None
            }
            Op::Side => {
                let p = self.prefs();
                p.right = !p.right;
                p.save();
                None
            }
            Op::Size => {
                let p = self.prefs();
                p.size = step(p.size, SIZES.len());
                p.save();
                None
            }
            Op::Layout => {
                let p = self.prefs();
                p.classic_keys = !p.classic_keys;
                p.save();
                Some("Both key layouts always work; this picks the hints shown".into())
            }
            Op::Bind(i) => {
                if dir == 0 {
                    self.ui.binding = Some(*i);
                    self.ui.bind_held = BIND_KEYS.map(|(vk, _)| key(vk));
                    Some("Press F1–F5, F12 or a numpad key (Backspace: none, Esc: cancel)".into())
                } else {
                    None
                }
            }
            Op::Log => {
                self.log = Some(format!("menu snapshot | local {:.2}, {:.2}, {:.2}", here.x, here.y, here.z));
                Some("Written to revived.log".into())
            }
            Op::SavePos => {
                self.saved = Some(here);
                Some("Saved this position".into())
            }
            Op::ReturnPos => match self.saved {
                Some(at) => Some(self.go_from(local, here, at)),
                None => Some("No position saved yet".into()),
            },
            Op::CarStore(slot) => {
                self.actions.push(Action::CarStore(*slot));
                Some(format!("Keeping this car in your slot {}...", *slot + 1))
            }
            Op::CarTake(slot) => {
                self.actions.push(Action::CarTake(*slot));
                Some(format!("Bringing the car from your slot {}...", *slot + 1))
            }
            Op::CoopReunite => {
                crate::game::COOP_REUNITE_REQ.store(true, std::sync::atomic::Ordering::Release);
                Some("Reuniting with partner...".into())
            }
            Op::CoopSkipMission if helps() => Some("Only the Story Host can skip a mission".into()),
            Op::CoopLockMissions if helps() => Some("Only the Story Host decides that".into()),
            Op::CoopSkipMission => {
                // Twice: one press too many in this list and a mission nobody has played is passed for good.
                let again = self.skip_asked.take().is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(6));
                if again {
                    crate::game::COOP_SKIP_MISSION_REQ.store(true, std::sync::atomic::Ordering::Release);
                    None
                } else {
                    self.skip_asked = Some(std::time::Instant::now());
                    Some("Press once more to pass this mission without playing it".into())
                }
            }
            Op::CoopPassHost => {
                crate::game::COOP_PASSHOST_REQ.store(true, std::sync::atomic::Ordering::Release);
                Some("Passing Story Host...".into())
            }
            Op::CoopSwap => {
                self.actions.push(Action::Chat("/swap".into()));
                Some("Swapping Jason <-> Lucia...".into())
            }
            Op::CoopStealth => {
                self.actions.push(Action::Chat("/stealth".into()));
                let cur = crate::game::COOP_STEALTH_WINGMAN.load(std::sync::atomic::Ordering::Relaxed);
                Some(format!("Stealth Wingman {}", if cur { "off" } else { "on" }))
            }
            Op::CoopLockMissions => {
                let prev = crate::game::COOP_LOCK_MISSIONS.load(std::sync::atomic::Ordering::Relaxed);
                let next = !prev;
                crate::game::COOP_LOCK_MISSIONS.store(next, std::sync::atomic::Ordering::Relaxed);
                Some(format!("Missions wait for everyone: {}", if next { "on" } else { "off" }))
            }
            Op::CoopSaveNow => {
                crate::game::COOP_SAVE_NOW_REQ.store(true, std::sync::atomic::Ordering::Release);
                Some("Syncing shared save...".into())
            }
            Op::CoopAutoReunite => {
                let prev = crate::game::COOP_AUTO_REUNITE.load(std::sync::atomic::Ordering::Relaxed);
                let next = !prev;
                crate::game::COOP_AUTO_REUNITE.store(next, std::sync::atomic::Ordering::Relaxed);
                Some(format!("Auto-reunite after cutscenes {}", if next { "on" } else { "off" }))
            }
            Op::CoopSharedScenes => {
                let next = !crate::game::COOP_SHARED_SCENES.load(std::sync::atomic::Ordering::Relaxed);
                crate::game::COOP_SHARED_SCENES.store(next, std::sync::atomic::Ordering::Relaxed);
                Some(format!("Watch the host's cutscenes {}", if next { "on" } else { "off" }))
            }
        };
        if let Some(m) = msg {
            self.say(m);
        }
    }

    /// The rows of `page`, built fresh every tick from the game's state.
    fn page_rows(&mut self, page: Page, players: &[Player], here: Vec3, stats: &str, view: &View) -> (String, Vec<Row>) {
        let q = self.ui.query.to_lowercase();
        let matches = |s: &str| q.is_empty() || s.to_lowercase().contains(&q);
        let presets = PRESETS.get().map(Vec::as_slice).unwrap_or_default();
        let prefs = self.prefs().clone();
        let dist = |at: Vec3| {
            let d = here.distance(at);
            if d >= 1000.0 {
                format!("{:.1} km", d / 1000.0)
            } else {
                format!("{d:.0} m")
            }
        };
        let (title, rows): (&str, Vec<Row>) = match page {
            Page::Main => (
                "MAIN MENU",
                vec![
                    Row { new: true, ..row("Story Co-op", Kind::Sub, "Jason & Lucia", "Reunite with partner, swap Jason/Lucia, and sync your shared savegame.", Op::Go(Page::StoryCoop)) },
                    row("Players", Kind::Sub, format!("{} online", players.len() + 1), "Everyone in this session: go to them, get into their car, mark them on the map.", Op::Go(Page::Players)),
                    row("Self", Kind::Sub, "", "God mode, health and armor, wanted level, movement.", Op::Go(Page::Me)),
                    row("Appearance", Kind::Sub, "", "Pick a model to play as, or go back to your own character.", Op::Go(Page::Appearance)),
                    row("Vehicles", Kind::Sub, "", "Spawn by category or search, favourites, repair.", Op::Go(Page::Vehicles)),
                    Row { new: true, ..row("Weapons", Kind::Sub, "", "Your loadout from GTA VI's guns. Coming in a later build.", Op::Go(Page::Weapons)) },
                    row("Teleport", Kind::Sub, "", "Waypoint, players, places, your saved spots, coordinates.", Op::Go(Page::Teleport)),
                    row("World", Kind::Sub, "", "Time, weather and traffic for everyone. The host and admins only, once servers have roles.", Op::Go(Page::World)),
                    row("PvP", Kind::Sub, "", "Passive mode, teams and what this server allows.", Op::Go(Page::Pvp)),
                    Row { new: true, ..row("HUD and camera", Kind::Sub, "", "Name tags now; hiding the HUD and a free camera later.", Op::Go(Page::Hud)) },
                    row("Settings", Kind::Sub, "", "Theme, keys and hotkeys, where the menu sits.", Op::Go(Page::Settings)),
                    row("Diagnostics", Kind::Sub, "", "Session stats and position for bug reports.", Op::Go(Page::Diag)),
                ],
            ),
            Page::StoryCoop => {
                let me = crate::game::LOCAL_ID.load(std::sync::atomic::Ordering::Relaxed);
                let (role, flags) = crate::game::COOP_ROLES
                    .lock()
                    .ok()
                    .and_then(|m| m.get(&me).copied())
                    .unwrap_or((0, 0));
                let role_label = if role == 0 {
                    "Not in Story Co-op".to_string()
                } else if flags & revived_proto::coop_flags::STORY_HOST != 0 {
                    format!("{} (Story Host)", revived_proto::coop_role::name(role))
                } else {
                    format!("{} (Partner)", revived_proto::coop_role::name(role))
                };
                let save_label = crate::game::SAVE_SYNC_STATUS
                    .lock()
                    .ok()
                    .map(|s| s.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "Idle".into());
                let auto_reunite = crate::game::COOP_AUTO_REUNITE.load(std::sync::atomic::Ordering::Relaxed);
                let stealth = crate::game::COOP_STEALTH_WINGMAN.load(std::sync::atomic::Ordering::Relaxed);
                let lock_missions = crate::game::COOP_LOCK_MISSIONS.load(std::sync::atomic::Ordering::Relaxed);
                let (wallet, slots) = crate::game::dedicated::mine::VIEW.lock().map(|v| v.clone()).unwrap_or_default();
                (
                    "STORY CO-OP",
                    vec![
                        row("Your role", Kind::Info, role_label, "Host runs missions natively. Partner can help nearby (<=160m) or roam Vice City (>220m) & rob stores!", Op::None),
                        row("Shared save", Kind::Info, save_label, "Auto-uploaded when Story Host saves/autosaves and synced to Partner.", Op::None),
                        row("Your money", Kind::Info, wallet, "Each player has their own money. The Partner's is kept on their PC and comes back every time their game starts.", Op::None),
                        row("Keep this car in slot 1", Kind::Act, slots[0].clone(), "Your own car slot (each player has two): sit in a car and keep it here, with its paint and parts.", Op::CarStore(0)),
                        row("Take out slot 1", Kind::Act, slots[0].clone(), "Your slot 1 car appears next to you and you get in.", Op::CarTake(0)),
                        row("Keep this car in slot 2", Kind::Act, slots[1].clone(), "Your second own car slot.", Op::CarStore(1)),
                        row("Take out slot 2", Kind::Act, slots[1].clone(), "Your slot 2 car appears next to you and you get in.", Op::CarTake(1)),
                        row("Reunite with Partner", Kind::Act, "", "Teleport next to your partner, or hop straight into their vehicle.", Op::CoopReunite),
                        row("Skip this mission", Kind::Act, if helps() { "Host only" } else { "" }, "Only the Story Host: the mission that is on counts as passed, by the game's own pass. For chapters you already know. Press twice; save to another slot first.", Op::CoopSkipMission),
                        row("Pass Story Host to Partner", Kind::Act, "", "For Lucia/Jason-only missions: saves & hands Story Host to your partner, who then loads the save again (pause menu) to start missions.", Op::CoopPassHost),
                        row("Stealth Wingman (Solo Stealth)", Kind::Toggle(stealth), "", "Ghost your body on Host during solo stealth missions so guards ignore you while you tag along.", Op::CoopStealth),
                        row("Missions wait for everyone", if helps() { Kind::Info } else { Kind::Toggle(lock_missions) }, if helps() { "Host only" } else { "" }, "The Story Host alone starts missions; the others help. On: a mission begins only once everybody is within 60 m of the host.", Op::CoopLockMissions),
                        row("Swap Jason / Lucia", Kind::Act, "", "Quickly swap Jason <-> Lucia roles (/swap).", Op::CoopSwap),
                        row("Sync Shared Save Now", Kind::Act, "", "Story Host: upload current save now. Partner: download latest revision.", Op::CoopSaveNow),
                        row("Watch the host's cutscenes", Kind::Toggle(crate::game::COOP_SHARED_SCENES.load(std::sync::atomic::Ordering::Relaxed)), "", "Partner: mission cutscenes play on your screen too while you are near the host. Turn off if one makes your game stop.", Op::CoopSharedScenes),
                        row("Auto-reunite after cutscenes", Kind::Toggle(auto_reunite), "", "Auto-move Partner to Host if a mission cutscene warps Host away (skipped while roaming far away).", Op::CoopAutoReunite),
                    ],
                )
            }
            Page::Players => (
                "PLAYERS",
                if players.is_empty() {
                    vec![row("No other players here yet", Kind::Info, "", "Players show here once they join.", Op::None)]
                } else {
                    players
                        .iter()
                        .map(|p| {
                            let far = p.at.map(dist);
                            let desc = format!(
                                "{}{} · {}",
                                if p.host { "Host · " } else { "" },
                                if p.in_car { "in a car" } else { "on foot" },
                                far.as_deref().map_or("body loading".to_string(), |d| format!("{d} away"))
                            );
                            row(p.name, Kind::Sub, if p.host { "host".to_string() } else { far.unwrap_or_default() }, desc, Op::Go(Page::Player(p.id)))
                        })
                        .collect()
                },
            ),
            Page::Player(id) => {
                let p = players.iter().find(|p| p.id == id);
                let in_car = p.is_some_and(|p| p.in_car);
                return (
                    p.map_or("PLAYER".to_string(), |p| p.name.to_uppercase()),
                    vec![
                        row("Teleport to them", Kind::Act, p.and_then(|p| p.at).map(dist).unwrap_or_default(), "Far teleports wait for the ground to load before you land.", Op::ToPlayer(id)),
                        if in_car {
                            row("Get into their car", Kind::Act, "", "Puts you in a free seat of the car they're in.", Op::IntoCar(id))
                        } else {
                            locked("Get into their car", "Not in a car", "Puts you in a free seat of the car they're in.")
                        },
                        row("Set a waypoint to them", Kind::Act, "", "Marks where they are now on your map.", Op::WaypointTo(id)),
                        locked("Spectate", "Admins only (P3.1)", "Watch their camera. Comes with server roles and a free camera (A147)."),
                    ],
                );
            }
            Page::Me => (
                "SELF",
                vec![
                    row("God mode", Kind::Toggle(view.god), "", "Nothing can hurt you.", Op::God),
                    row("Never wanted", Kind::Toggle(view.never_wanted), "", "The police ignore you. Clears your wanted level right away.", Op::Never),
                    locked("Wanted level", "Coming (A148)", "Set your wanted level. The player with a wanted level runs the chase for everyone nearby."),
                    row("Heal", Kind::Act, "", "Fills your health.", Op::Heal),
                    row("Armor", Kind::Act, "", "Gives you a full vest.", Op::Armor),
                    locked("Noclip", "Coming soon", "Fly through walls. Locked for 30 s after another player shoots you, so it can't be used to escape a fight."),
                    locked("Super jump", "Coming (A148)", "Jump about three times higher."),
                    row("Run speed", Kind::Slider(prefs.run_speed as f32 / (SPEEDS.len() - 1) as f32), format!("{:.1}×", SPEEDS[prefs.run_speed]), "How fast you run, from normal to double. Left and Right change it.", Op::RunSpeed),
                    row("Infinite stamina", Kind::Toggle(prefs.stamina), "", "Sprint and swim without getting tired.", Op::Stamina),
                    row("Appearance", Kind::Sub, "", "Models, and outfits later.", Op::Go(Page::Appearance)),
                ],
            ),
            Page::Appearance => (
                "CHARACTER",
                vec![
                    row("Model", Kind::Sub, format!("{}", view.models.len()), "Play as any person model in the game. Everyone in the session sees it.", Op::Go(Page::Models)),
                    Row { new: true, ..locked("Outfit editor", "Coming (A146)", "Dress the model you picked, one clothing slot at a time: hat, glasses, mask, top, jacket, gloves, legs, shoes, bag.") },
                    locked("Saved outfits", "Coming (A146)", "Your outfits, each saved with its model. Works on any server."),
                    row("Back to my own character", Kind::Act, "", "Your character from your save, as you left it.", Op::Model(None)),
                ],
            ),
            Page::Models => {
                let rows: Vec<Row> = view
                    .models
                    .iter()
                    .filter(|(_, label)| matches(label))
                    .map(|(h, label)| row(label.clone(), Kind::Act, "", "Switch to this model (on foot only). Everyone in the session sees it.", Op::Model(*h)))
                    .collect();
                ("CHOOSE A MODEL", if rows.is_empty() { vec![row(if view.models.is_empty() { "Reading the game's models..." } else { "Nothing matches" }, Kind::Info, "", "", Op::None)] } else { rows })
            }
            Page::Vehicles => {
                let favs = !prefs.favs.is_empty();
                let n = view.vehicles.len() + usize::from(favs);
                let cat = if n == 0 { 0 } else { self.category % n };
                let all: Vec<&(u64, String)> = view.vehicles.iter().flat_map(|(_, l)| l.iter()).collect();
                let label_of = |h: u64| all.iter().find(|(k, _)| *k == h).map_or_else(|| format!("{:08x}", h as u32), |(_, l)| l.clone());
                let (cat_name, list): (String, Vec<(u64, String)>) = if !q.is_empty() {
                    ("Search".into(), all.iter().filter(|(_, l)| matches(l)).map(|e| (*e).clone()).collect())
                } else if favs && cat == 0 {
                    ("Favourites".into(), prefs.favs.iter().map(|h| (*h, label_of(*h))).collect())
                } else if let Some((name, l)) = view.vehicles.get(cat - usize::from(favs)) {
                    ((*name).into(), l.clone())
                } else {
                    ("Reading the game's vehicles...".into(), Vec::new())
                };
                let mut rows = vec![row("Category", Kind::List, cat_name, "Every vehicle the game has, read from the game itself. F: search them all.", Op::VehCat)];
                if list.is_empty() && !q.is_empty() {
                    rows.push(row("Nothing matches", Kind::Info, "", "Backspace clears the search.", Op::None));
                }
                for (h, label) in list {
                    let star = prefs.favs.contains(&h);
                    rows.push(Row { star, ..row(label, Kind::Act, "", "Spawns next to you and puts you in. Replaces the last one you spawned. Shift+Enter: favourite.", Op::Spawn(h)) });
                }
                rows.push(row("Repair my vehicle", Kind::Act, "", "Fixes damage, tyres and windows.", Op::Repair));
                rows.push(locked("Colours and parts", "Coming (A148)", "Paint, wheels, mods and plate."));
                self.category = cat;
                return ("VEHICLES".into(), rows);
            }
            Page::Weapons => (
                "LOADOUT",
                ["Sidearm 1", "Sidearm 2", "Long gun 1", "Long gun 2", "Throwable", "Melee", "Parachute", "Body armor", "Attachments and tints", "Equip this loadout", "Save as a loadout", "Saved loadouts"]
                    .iter()
                    .map(|l| locked(l, "Coming (A145)", "Like the game itself: two sidearms, two long guns, one throwable and one melee weapon, from GTA VI's 53 guns. Needs each gun's name and number from the game first."))
                    .collect(),
            ),
            Page::Teleport => (
                "TELEPORT",
                vec![
                    row("Map waypoint", Kind::Act, engine::waypoint().map(|(x, y)| dist(Vec3::new(x, y, here.z))).unwrap_or_else(|| "none set".into()), "In a car you go with the car.", Op::Waypoint),
                    row("To a player", Kind::Sub, "", "Pick someone in the session.", Op::Go(Page::Players)),
                    row("Places", Kind::Sub, format!("{}", presets.len()), "Named places, searchable (F).", Op::Go(Page::Places)),
                    Row { new: true, ..row("My saved spots", Kind::Sub, format!("{}", prefs.spots.len()), "Spots you saved with Shift+Enter anywhere in the menu.", Op::Go(Page::Spots)) },
                    if self.ui.last_spot.is_some() { row("Back to the last spot", Kind::Act, "", "Undo the last teleport.", Op::Back) } else { locked("Back to the last spot", "No teleport yet", "Undo the last teleport.") },
                    row("Coordinates", Kind::Act, "", "Jump to an exact position: type X, Y, Z and press Enter.", Op::Coords),
                ],
            ),
            Page::Places => {
                let rows: Vec<Row> = presets
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| matches(&p.name))
                    .map(|(i, p)| row(p.name.clone(), Kind::Act, dist(p.at), "Far teleports wait for the ground to load before you land.", Op::Place(i)))
                    .collect();
                ("PLACES", if rows.is_empty() { vec![row(if presets.is_empty() { "No places list loaded" } else { "Nothing matches" }, Kind::Info, "", "", Op::None)] } else { rows })
            }
            Page::Spots => {
                let mut rows = vec![row("Save this spot", Kind::Act, "", "Saves where you stand. Shift+Enter does the same from anywhere in the menu.", Op::SaveSpot)];
                for (i, (name, at)) in prefs.spots.iter().enumerate() {
                    rows.push(row(name.clone(), Kind::Act, dist(*at), "Enter: go there. Shift+Enter: remove it.", Op::Spot(i)));
                }
                ("MY SAVED SPOTS", rows)
            }
            Page::World => (
                "WORLD",
                ["Time of day", "Weather", "Freeze time", "Traffic", "People on foot"]
                    .iter()
                    .map(|l| locked(l, "Host only (P3.1)", "For everyone in the session. Opens for the host and admins once servers have roles."))
                    .collect(),
            ),
            Page::Pvp => {
                let mut rows = vec![
                    row("Passive mode", Kind::Toggle(view.passive), "", "Nobody can hurt you, and you can't hurt anyone.", Op::Passive),
                    if view.teams { row("Team", Kind::List, format!("{}", view.team), "Only on servers with teams.", Op::Team) } else { locked("Team", "No teams here", "Only on servers with teams.") },
                    row("My PvP state", Kind::Info, view.pvp_me.clone(), "What the server says about you.", Op::None),
                    row("Ask the server", Kind::Act, "", "Asks for your PvP state again.", Op::PvpStatus),
                ];
                for l in &view.pvp_others {
                    rows.push(row(l.clone(), Kind::Info, "", "", Op::None));
                }
                for l in view.chat.iter().rev().take(3).rev() {
                    rows.push(row(l.clone(), Kind::Info, "", "The server's last replies.", Op::None));
                }
                ("PVP", rows)
            }
            Page::Hud => (
                "HUD AND CAMERA",
                vec![
                    locked("Show HUD", "Coming (A147)", "Hide everything for clean screenshots."),
                    row("Name tags", Kind::Toggle(!self.hide_tags), "", "Names and distance over other players.", Op::Tags),
                    locked("Speedometer", "Coming soon", "Your speed in a vehicle, bottom right."),
                    locked("Photo mode", "Coming (A147)", "A free camera. The game keeps running for everyone else."),
                ],
            ),
            Page::Settings => (
                "SETTINGS",
                vec![
                    row("Theme", Kind::List, THEME_NAMES[prefs.theme], "Changes the menu at once. The default follows the launcher.", Op::Theme),
                    row("Selected row", Kind::List, if prefs.classic_row { "Classic" } else { "ReVIvedMP" }, "Classic is Rockstar's white bar with dark text.", Op::Classic),
                    row("Menu side", Kind::List, if prefs.right { "Right" } else { "Left" }, "Which side of the screen the menu sits on.", Op::Side),
                    row("Menu size", Kind::List, format!("{}%", SIZES[prefs.size]), "Bigger for TVs and 4K, smaller for laptops.", Op::Size),
                    locked("Sounds", "Coming (A147)", "The game's own menu sounds on move, select and back."),
                    row("Controls and hotkeys", Kind::Sub, "", "Key hints, and a key for any of the common actions.", Op::Go(Page::Keys)),
                ],
            ),
            Page::Keys => {
                let mut rows = vec![
                    row("Key hints", Kind::List, if prefs.classic_keys { "Classic F-keys" } else { "Arrows and Enter" }, "Both layouts always work: arrows, Enter, Backspace, or F9/F10, F11, F7, F6.", Op::Layout),
                    locked("Controller", "Coming (A144)", "Open the menu from a controller."),
                ];
                for (i, name) in BINDABLE.iter().enumerate() {
                    let v = if self.ui.binding == Some(i) {
                        "Press a key...".to_string()
                    } else {
                        prefs.binds[i].and_then(|k| BIND_KEYS.iter().find(|(c, _)| *c == k)).map_or("Not set".to_string(), |(_, n)| (*n).to_string())
                    };
                    rows.push(row(format!("{name} hotkey"), Kind::Act, v, "Enter, then press F1–F5, F12 or a numpad key. Works with the menu closed.", Op::Bind(i)));
                }
                ("CONTROLS AND HOTKEYS", rows)
            }
            Page::Diag => (
                "DIAGNOSTICS",
                vec![
                    row("Session", Kind::Info, format!("{} players", players.len() + 1), stats.to_string(), Op::None),
                    row("Position", Kind::Info, format!("{:.1}, {:.1}, {:.1}", here.x, here.y, here.z), "Your position in the world.", Op::None),
                    row("Write a log snapshot", Kind::Act, "", "For Send-Logs.cmd.", Op::Log),
                    row("Save this position", Kind::Act, "", "Kept until the game closes.", Op::SavePos),
                    row("Return to the saved position", Kind::Act, "", "Goes back to the position saved above.", Op::ReturnPos),
                ],
            ),
        };
        (title.to_string(), rows)
    }

    fn draw(&mut self, title: &str, rows: &[Row], view: &View) {
        let prefs = self.prefs().clone();
        if self.ui.toast.as_ref().is_some_and(|(_, t)| t.elapsed() >= Duration::from_secs(5)) {
            self.ui.toast = None;
        }
        // The trainer's answer replaces "Spawning...", "Changing model...".
        if !view.result.is_empty() && self.ui.toast.as_ref().is_some_and(|(m, _)| m.ends_with("...")) {
            self.ui.toast = Some((capitalise(view.result), Instant::now()));
        }
        if !self.message.is_empty() {
            let m = std::mem::take(&mut self.message);
            self.ui.toast = Some((m, Instant::now()));
        }
        let len = rows.len();
        let sel = self.ui.sel.min(len.saturating_sub(1));
        let start = sel.saturating_sub(5).min(len.saturating_sub(MAX_ROWS));
        let clean = |s: &str| s.replace(['\t', '\n'], " ");
        let mut out = String::new();
        for (i, r) in rows.iter().enumerate().skip(start).take(MAX_ROWS) {
            let (k, pct) = match r.kind {
                Kind::Sub => ('S', 0.0),
                Kind::Toggle(_) => ('T', 0.0),
                Kind::List => ('L', 0.0),
                Kind::Slider(f) => ('R', f * 100.0),
                Kind::Act => ('A', 0.0),
                Kind::Locked => ('X', 0.0),
                Kind::Info => ('I', 0.0),
            };
            let mut flags = String::new();
            if i == sel {
                flags.push('s');
            }
            if r.new {
                flags.push('n');
            }
            if r.star {
                flags.push('*');
            }
            if r.kind == Kind::Toggle(true) {
                flags.push('1');
            }
            out += &format!("{k}\t{}\t{}\t{flags}\t{pct:.0}\n", clean(&r.label), clean(&r.value));
        }
        let desc = rows.get(sel).map(|r| clean(&r.desc)).unwrap_or_default();
        let toast = self.ui.toast.as_ref().map(|(m, _)| clean(m)).unwrap_or_default();
        let footer = if self.ui.typing.is_some() {
            "Type   Enter Done   Backspace Delete   Esc Clear"
        } else if prefs.classic_keys {
            "F11 Select   F7 Back   F9/F10 Move   F6 Change   F8 Close"
        } else if self.ui.page.searchable() {
            "Enter Select   Backspace Back   ← → Change   F Search   F8 Close"
        } else {
            "Enter Select   Backspace Back   ← → Change   F8 Close"
        };
        let search = match &self.ui.typing {
            Some(Typing::Coords) => format!("?{}", if self.ui.typed.is_empty() { "X, Y, Z".into() } else { self.ui.typed.clone() }),
            Some(Typing::Search) => format!("?{}", self.ui.typed),
            None if self.ui.page.searchable() && !self.ui.query.is_empty() => format!("?{}", self.ui.query),
            None => String::new(),
        };
        self.panel_head = format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            prefs.theme,
            prefs.classic_row as u8,
            prefs.right as u8,
            SIZES[prefs.size],
            clean(title),
            if len == 0 { String::new() } else { format!("{} / {len}", sel + 1) },
            desc,
            toast,
            footer,
            clean(&search)
        );
        self.panel_rows = out;
    }
}

fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().collect::<String>() + c.as_str())
}

/// "X, Y, Z" or "X Y Z"; the bool says whether a height was given (without one the ground is found).
fn parse_coords(s: &str) -> Option<(Vec3, bool)> {
    let n: Vec<f32> = s.split(|c: char| c == ',' || c.is_whitespace()).filter(|t| !t.is_empty()).filter_map(|t| t.parse().ok()).collect();
    let (at, exact) = match n.as_slice() {
        [x, y] => (Vec3::new(*x, *y, 0.0), false),
        [x, y, z] => (Vec3::new(*x, *y, *z), true),
        _ => return None,
    };
    at.is_finite().then_some((at, exact))
}

/// We are in a Story Co-op that somebody else leads.
fn helps() -> bool {
    let me = crate::game::LOCAL_ID.load(std::sync::atomic::Ordering::Relaxed);
    let (role, flags) = crate::game::COOP_ROLES.lock().ok().and_then(|m| m.get(&me).copied()).unwrap_or((0, 0));
    role != 0 && flags & revived_proto::coop_flags::STORY_HOST == 0
}

#[cfg(test)]
mod panel_tests {
    use super::*;

    #[test]
    fn coords_parse() {
        assert_eq!(parse_coords("-920.2, -1044.5, 7.6").map(|(v, e)| (v.x, v.y, v.z, e)), Some((-920.2, -1044.5, 7.6, true)));
        assert_eq!(parse_coords("10 20").map(|(v, e)| (v.x, v.y, e)), Some((10.0, 20.0, false)));
        assert!(parse_coords("abc").is_none());
        assert!(parse_coords("1").is_none());
    }
}
