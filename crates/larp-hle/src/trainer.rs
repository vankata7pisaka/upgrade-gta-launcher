//! The trainer menu over the game (F9; F5 is left to GrandTheftMenu's), right
//! of the middle so that a mod menu on the left can show beside it: a few
//! single-player cheats for the
//! title's build 1.0.2.1, each off until chosen in the menu. Driven like the
//! settings menu (`crate::settings`): the keyboard's arrows, Enter and
//! Escape, or a pad's d-pad, A and B. While it is open, and until every key
//! is let go after it closes, the title is given no pad or keyboard input.
//!
//! Nothing is done to the title while no cheat is on: no hook is placed for
//! the menu, and the cheats that hold a value ([`tick`]) write it from the
//! input poll (`crate::modules::gameinput`) only while they are on. The
//! title's own values are not given back when a cheat is switched off: the
//! title moves them on itself (health heals, the wanted level is the
//! title's again at the next crime).
//!
//! What a cheat touches was found by reading the running title's memory
//! (`game` below); a cheat whose place is not known for this build is shown
//! dimmed and does nothing.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use larp_gpu::overlay::{self, Band, Panel, Row, Span, Tone};

/// The menu's actions, as bits of what is held.
pub const UP: u32 = 1;
pub const DOWN: u32 = 2;
pub const LEFT: u32 = 4;
pub const RIGHT: u32 = 8;
pub const CONFIRM: u32 = 0x10;
pub const BACK: u32 = 0x20;
pub const TOGGLE: u32 = 0x40;

const DIRECTIONS: u32 = UP | DOWN | LEFT | RIGHT;
const REPEAT_AFTER: Duration = Duration::from_millis(350);
const REPEAT_EVERY: Duration = Duration::from_millis(90);

const COLUMNS: u16 = 60;
const LABEL_AT: u16 = 2;
const VALUE_AT: u16 = 40;

/// The build the cheats' places belong to (preferred base `0x140000000`).
const BUILD_1_0_2_1: &str = "b99f876b74d4a77f";

/// The mapped title image of build 1.0.2.1, 0 for another build.
static BASE: AtomicUsize = AtomicUsize::new(0);

/// Records the title image for the cheats. Places no hook.
pub fn install_for(blake3_hex: &str, base: usize) {
    if blake3_hex.to_ascii_lowercase().starts_with(BUILD_1_0_2_1) {
        BASE.store(base, Ordering::Release);
        tracing::info!("trainer: F9 menu ready for build 1.0.2.1");
    } else {
        tracing::info!("trainer: not for this build, the F9 menu shows its cheats as unavailable");
    }
}

fn base() -> Option<usize> {
    match BASE.load(Ordering::Acquire) {
        0 => None,
        b => Some(b),
    }
}

/// A row of the menu.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Item {
    PoliceOff,
    GodMode,
    InfiniteAmmo,
    Money,
    AllWeapons,
    SpawnVehicle,
    CloneKey,
}

const ITEMS: [Item; 7] = [
    Item::PoliceOff,
    Item::GodMode,
    Item::InfiniteAmmo,
    Item::Money,
    Item::AllWeapons,
    Item::SpawnVehicle,
    Item::CloneKey,
];

impl Item {
    fn label(self) -> &'static str {
        match self {
            Item::PoliceOff => "Police off (no wanted level)",
            Item::GodMode => "God mode",
            Item::InfiniteAmmo => "Infinite ammo",
            Item::Money => "Money: set $10,000,000",
            Item::AllWeapons => "Give all weapons",
            Item::SpawnVehicle => "Spawn vehicle in front",
            Item::CloneKey => "Clone car key (phone)",
        }
    }

    fn about(self) -> &'static str {
        match self {
            Item::PoliceOff => "Keeps your wanted level at zero while on: no stars, no chase.",
            Item::GodMode => "Keeps your health full while on.",
            Item::InfiniteAmmo => "Keeps the ammo of the weapon in your hands full while on.",
            Item::Money => "Sets the cash of the character you play to 10 million.",
            Item::AllWeapons => "Puts every weapon in your inventory.",
            Item::SpawnVehicle => "Puts a vehicle on the road in front of you.",
            Item::CloneKey => "The phone's car key cloning.",
        }
    }

    /// The flag of a cheat that stays on, None for an action.
    fn flag(self) -> Option<&'static AtomicBool> {
        match self {
            Item::PoliceOff => Some(&POLICE_OFF),
            Item::GodMode => Some(&GOD_MODE),
            Item::InfiniteAmmo => Some(&INFINITE_AMMO),
            _ => None,
        }
    }

    /// Whether this build's place for the cheat is known.
    fn available(self) -> bool {
        base().is_some() && game::supports(self)
    }
}

static POLICE_OFF: AtomicBool = AtomicBool::new(false);
static GOD_MODE: AtomicBool = AtomicBool::new(false);
static INFINITE_AMMO: AtomicBool = AtomicBool::new(false);
/// Any cheat that holds a value is on: the one thing [`tick`] reads otherwise.
static ANY_ON: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
struct Menu {
    open: bool,
    cursor: usize,
    held: u32,
    repeat: Option<(u32, Instant)>,
    /// Closed, and the keys that were held are not let go yet.
    swallow: bool,
    /// The last action's outcome.
    note: Option<(String, Tone)>,
}

static MENU: Mutex<Option<Menu>> = Mutex::new(None);

/// Whether the menu is open.
pub fn open() -> bool {
    MENU.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|m| m.open)
}

/// The menu's share of a poll of the input: `held` actions and `anything`
/// pressed. Returns true if the title is to get no input from this poll.
pub fn input(held: u32, anything: bool) -> bool {
    let mut guard = MENU.lock().unwrap_or_else(|e| e.into_inner());
    let m = guard.get_or_insert_with(Menu::default);
    let pressed = held & !m.held;
    m.held = held;
    if pressed & TOGGLE != 0 {
        if m.open {
            close(m);
        } else {
            m.open = true;
            m.swallow = false;
            m.note = None;
            show(m);
            tracing::info!("trainer: menu opened");
        }
        return true;
    }
    if !m.open {
        if m.swallow && anything {
            return true;
        }
        m.swallow = false;
        return false;
    }
    let now = Instant::now();
    let mut act = pressed;
    match m.repeat {
        _ if pressed & DIRECTIONS != 0 => {
            let d = pressed & DIRECTIONS;
            m.repeat = Some((d & d.wrapping_neg(), now + REPEAT_AFTER));
        }
        Some((d, _)) if held & d == 0 => m.repeat = None,
        Some((d, at)) if now >= at => {
            act |= d;
            m.repeat = Some((d, now + REPEAT_EVERY));
        }
        _ => {}
    }
    if act != 0 {
        act_on(m, act);
        if m.open {
            show(m);
        }
    }
    true
}

fn close(m: &mut Menu) {
    m.open = false;
    m.repeat = None;
    m.swallow = true;
    overlay::hide_on_right();
}

fn act_on(m: &mut Menu, act: u32) {
    let n = ITEMS.len();
    if act & BACK != 0 {
        close(m);
        return;
    }
    if act & UP != 0 {
        m.cursor = (m.cursor + n - 1) % n;
        m.note = None;
    }
    if act & DOWN != 0 {
        m.cursor = (m.cursor + 1) % n;
        m.note = None;
    }
    if act & (CONFIRM | LEFT | RIGHT) != 0 {
        let item = ITEMS[m.cursor];
        if !item.available() {
            m.note = Some(("Not found in this build of the game.".to_owned(), Tone::Fixed));
            return;
        }
        match item.flag() {
            Some(flag) => {
                let on = !flag.load(Ordering::Acquire);
                flag.store(on, Ordering::Release);
                let any = ITEMS.iter().filter_map(|i| i.flag()).any(|f| f.load(Ordering::Acquire));
                ANY_ON.store(any, Ordering::Release);
                tracing::info!(cheat = ?item, on, "trainer: cheat switched");
                m.note = Some((format!("{}: {}", item.label(), if on { "ON" } else { "off" }), Tone::Now));
            }
            None if act & CONFIRM != 0 => {
                let outcome = game::act(item);
                tracing::info!(cheat = ?item, ?outcome, "trainer: action");
                m.note = Some(match outcome {
                    Ok(text) => (text, Tone::Now),
                    Err(text) => (text, Tone::Fixed),
                });
            }
            None => {}
        }
    }
}

fn span(column: u16, text: impl Into<String>, tone: Tone) -> Span {
    Span { column, text: text.into(), tone }
}

fn row(band: Band, spans: Vec<Span>) -> Row {
    Row { band, spans }
}

fn show(m: &Menu) {
    let mut rows = Vec::new();
    let hint = "F9 close";
    rows.push(row(
        Band::Title,
        vec![
            span(1, "TRAINER", Tone::Heading),
            span(COLUMNS.saturating_sub(overlay::display_width(hint) as u16 + 1), hint, Tone::Dim),
        ],
    ));
    rows.push(row(Band::Plain, vec![span(1, "Single player. Every cheat starts off.", Tone::Dim)]));
    rows.push(row(Band::Rule, Vec::new()));
    for (i, item) in ITEMS.iter().enumerate() {
        let selected = i == m.cursor;
        let available = item.available();
        let label_tone = if !available {
            Tone::Dim
        } else if selected {
            Tone::Heading
        } else {
            Tone::Text
        };
        let (value, value_tone) = if !available {
            ("n/a".to_owned(), Tone::Dim)
        } else {
            match item.flag() {
                Some(f) if f.load(Ordering::Acquire) => ("ON".to_owned(), Tone::Now),
                Some(_) => ("off".to_owned(), Tone::Value),
                None => ("Enter".to_owned(), Tone::Value),
            }
        };
        rows.push(row(
            if selected { Band::Selected } else { Band::Plain },
            vec![span(LABEL_AT, item.label(), label_tone), span(VALUE_AT, value, value_tone)],
        ));
    }
    rows.push(row(Band::Rule, Vec::new()));
    let item = ITEMS[m.cursor.min(ITEMS.len() - 1)];
    rows.push(row(Band::Plain, vec![span(1, item.about(), Tone::Text)]));
    let (note, tone) = m.note.clone().unwrap_or_else(|| {
        if item.available() {
            (String::new(), Tone::Dim)
        } else {
            ("Not found in this build of the game.".to_owned(), Tone::Fixed)
        }
    });
    rows.push(row(Band::Plain, vec![span(1, note, tone)]));
    rows.push(row(Band::Rule, Vec::new()));
    rows.push(row(
        Band::Plain,
        vec![span(1, "Up/Down move   Enter switch/do   Esc close", Tone::Dim)],
    ));
    overlay::show_on_right(Panel { columns: COLUMNS, rows });
}

/// Holds the values of the cheats that are on. Called at every poll of the
/// input; reads one flag while none is on.
pub fn tick() {
    if !ANY_ON.load(Ordering::Acquire) {
        return;
    }
    let Some(base) = base() else { return };
    if POLICE_OFF.load(Ordering::Relaxed) {
        game::hold_police_off(base);
    }
    if GOD_MODE.load(Ordering::Relaxed) {
        game::hold_god_mode(base);
    }
    if INFINITE_AMMO.load(Ordering::Relaxed) {
        game::hold_ammo(base);
    }
}

/// The title's places, build 1.0.2.1.
mod game {
    use super::Item;

    /// Whether the cheat's place is known.
    pub(super) fn supports(item: Item) -> bool {
        match item {
            Item::PoliceOff | Item::GodMode | Item::InfiniteAmmo | Item::Money | Item::AllWeapons | Item::SpawnVehicle | Item::CloneKey => false,
        }
    }

    pub(super) fn act(item: Item) -> Result<String, String> {
        let _ = item;
        Err("Not found in this build of the game.".to_owned())
    }

    pub(super) fn hold_police_off(_base: usize) {}

    pub(super) fn hold_god_mode(_base: usize) {}

    pub(super) fn hold_ammo(_base: usize) {}
}
