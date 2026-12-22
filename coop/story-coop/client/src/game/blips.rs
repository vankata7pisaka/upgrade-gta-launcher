//! A85 (part of A67): remote players on the game's own map, the minimap and the pause map.
//!
//! The game's blips are drawn by the game itself, so they sit exactly right on both maps, rotate
//! with the minimap and keep the map's own look. Each remote player gets one point blip at its
//! network position (it exists before the player's body has streamed, and works in vehicles too),
//! named with the player's name. The game's blip art comes from its own data, so the tester's icon
//! pack is used for our own UI (tags, session bar) and not here.
//!
//! Every call here runs on VIper's home thread (the cheat-input hook), from [`super::dedicated`].
//! The blip routines come from viper-rt's `engine::gameui`, pinned to Xbox 1.0.2.1 like the rest.
//! Their sites are checked in [`validate`]; if any differs, blips stay off and nothing else is
//! affected (unlike the sites `dedicated::install` needs, which stop the whole feature).
//!
//! Test knobs (runner only): `REVIVED_BLIP_TYPE` (a type name such as `BLIP_STYLE_LOCATION`, or a
//! hash `0x…`) picks the on-foot type; `REVIVED_BLIP_STYLE` = `friendly` (default), `colour` (one
//! of the game's colour styles per player, matching the tag colour) or `none`; `REVIVED_BLIPS=0`
//! turns blips off.
use std::collections::BTreeMap;
use std::time::{Duration, Instant};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use viper_rt::{engine::gameui as ui, hash::joaat, layout::game as g, math::Vec3};

static SITES_OK: AtomicBool = AtomicBool::new(false);

/// Checks the game routines the blips use against the mapped title. Non-fatal.
pub fn validate(base: usize) -> Result<(), String> {
    let sites = [
        g::BLIP_MGR_READ,
        g::BLIP_CREATE,
        g::BLIP_POOL_READ,
        g::BLIP_FROM_ID,
        g::BLIP_REMOVE,
        g::BLIP_POINT_PROVIDER,
        g::BLIP_RADIUS_PROVIDER,
        g::MAP_WAYPOINT_TYPE_READ,
        g::BLIP_TYPES_READ,
        g::BLIP_SET_NAME,
        g::BLIP_NAME_FROM_TEXT,
        g::BLIP_NAME_FREE,
        g::BLIP_ADD_STYLE,
        g::BLIP_REMOVE_STYLE,
        g::BLIP_SET_TYPE,
        g::GAME_ALLOC,
    ];
    for site in sites {
        let mut bytes = vec![0; site.bytes.len()];
        if !site.is_known() || !super::mem::read_into(base + site.rva as usize, &mut bytes) || bytes != site.bytes {
            SITES_OK.store(false, Relaxed);
            return Err(format!("blips off: mapped title differs at {}", site.name));
        }
    }
    SITES_OK.store(true, Relaxed);
    Ok(())
}

/// The map routines are the ones known: markers may be made and looked at.
pub fn ready() -> bool {
    SITES_OK.load(Relaxed)
}

/// "Person" blip names, tried in order only if BLIP_STYLE_LOCATION is missing. Only names the game's
/// own blip-type table contains are used; the report says which one matched.
const PERSON_TYPES: [&str; 14] = [
    "BLIP_STYLE_PLAYER",
    "BLIP_STYLE_OTHER_PLAYER",
    "BLIP_STYLE_MP_PLAYER",
    "BLIP_STYLE_MULTIPLAYER",
    "BLIP_STYLE_FRIEND",
    "BLIP_STYLE_BUDDY",
    "BLIP_STYLE_COMPANION",
    "BLIP_STYLE_PARTNER",
    "BLIP_STYLE_CONTACT",
    "BLIP_STYLE_CHARACTER",
    "BLIP_STYLE_PED",
    "BLIP_STYLE_FRIENDLY_PED",
    "BLIP_STYLE_TEAMMATE",
    "BLIP_STYLE_CREW",
];
/// The default on foot: the location pin (seen on the minimap and compass in a85-04).
const LOCATION: &str = "BLIP_STYLE_LOCATION";
const CAR: &str = "BLIP_STYLE_CAR";
const FRIENDLY: &str = "BLIP_STYLE_FRIENDLY";
const FLASH: &str = "BLIP_STYLE_WARNING_FLASH";
/// Upgrade GT(a): keeps a marker on the edge of the minimap while its place is further off than the minimap shows, as the
/// game's own mission markers are. Without it a friend across the city was nowhere on it.
const FAR_TOO: [&str; 2] = ["BLIP_MODIFIER_RADAR_EDGE_ALWAYS", "BLIP_MODIFIER_LONG_RANGE"];
/// The game's colour styles, in the order of [`TINTS`] (repeating).
const COLOURS: [&str; 4] =
    ["BLIP_STYLE_DEBUG_GREEN", "BLIP_STYLE_DEBUG_PINK", "BLIP_STYLE_DEBUG_YELLOW", "BLIP_STYLE_DEBUG_BLUE"];

/// Player colours (0xRRGGBB): light, saturated tints for the icon pack's `tint` art, as its README
/// advises. The first four line up with [`COLOURS`].
pub const TINTS: [u32; 8] = [0x74EDCC, 0xFF8FB8, 0xFFD36E, 0x7CC8FF, 0xC7A2FF, 0xFFAB6E, 0xB8F06E, 0xFF7A7A];

/// A player's colour, the same in the tag, the session bar and (with `colour`) the blip.
pub fn tint(id: u8) -> u32 {
    TINTS[id as usize % TINTS.len()]
}

/// What a remote player needs on the map.
pub struct BlipPeer<'a> {
    pub id: u8,
    pub name: &'a str,
    pub at: Vec3,
    pub dead: bool,
    pub in_vehicle: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Style {
    /// Upgrade GT(a), the default: every player green (`BLIP_STYLE_DEBUG_GREEN`), else as `Friendly`.
    Green,
    Friendly,
    Colour,
    None,
}

struct Mark {
    blip: u32,
    at: Vec3,
    name: String,
    in_vehicle: bool,
    dead: bool,
    style: Option<u32>,
    /// When the player was last in the list (they drop out for a moment now and then).
    seen: Instant,
}

/// How long a blip stays after its player drops out of the list, so short gaps don't blink it.
const GRACE: Duration = Duration::from_secs(3);

#[derive(Default)]
struct Types {
    foot: u32,
    foot_name: String,
    car: Option<u32>,
    friendly: Option<u32>,
    flash: Option<u32>,
    colours: Vec<u32>,
    count: usize,
    /// Upgrade GT(a): the green style, if the game has it.
    green: Option<u32>,
    /// Upgrade GT(a): those of [`FAR_TOO`] the game has.
    far_too: Vec<u32>,
    /// Upgrade GT(a): blip types named for letters that the game has (none known yet; looked for, for the report).
    letters: Vec<String>,
}

/// Upgrade GT(a): the name on a player's blip, their first letter in front ("(G) Gosheto").
fn label(name: &str) -> String {
    match name.trim().chars().next() {
        Some(c) => format!("({}) {}", c.to_uppercase(), name.trim()),
        None => String::new(),
    }
}

/// Upgrade GT(a): names a blip type with the letter `c` might have in the game's data.
fn letter_names(c: char) -> [String; 6] {
    [
        format!("BLIP_STYLE_LETTER_{c}"),
        format!("BLIP_LETTER_{c}"),
        format!("BLIP_STYLE_{c}"),
        format!("BLIP_STYLE_CHAR_{c}"),
        format!("BLIP_STYLE_TEXT_{c}"),
        format!("BLIP_STYLE_INITIAL_{c}"),
    ]
}

#[derive(Default)]
pub struct Blips {
    marks: BTreeMap<u8, Mark>,
    types: Option<Types>,
    style: Option<Style>,
    off: Option<bool>,
    pub created: u64,
    pub removed: u64,
    pub moves: u64,
    pub lost: u64,
    note: String,
}

impl Blips {
    /// Brings the map in line with `peers`: one blip each, created, moved, restyled or removed.
    pub fn sync(&mut self, peers: &[BlipPeer<'_>]) {
        if *self.off.get_or_insert_with(|| std::env::var("REVIVED_BLIPS").is_ok_and(|v| v == "0")) {
            return;
        }
        if !SITES_OK.load(Relaxed) {
            return;
        }
        if ui::blip_mgr() == 0 {
            // Loading or the map is torn down: the game dropped its blips; start over when it's back.
            if !self.marks.is_empty() {
                self.lost += self.marks.len() as u64;
                self.marks.clear();
            }
            return;
        }
        if self.types.is_none() {
            self.types = Some(resolve_types());
        }
        let style = *self.style.get_or_insert_with(|| match std::env::var("REVIVED_BLIP_STYLE").as_deref() {
            Ok("colour") | Ok("color") => Style::Colour,
            Ok("none") => Style::None,
            Ok("friendly") => Style::Friendly,
            _ => Style::Green,
        });
        let types = self.types.as_ref().unwrap();
        if types.foot == 0 {
            self.note = "no usable blip type".into();
            return;
        }

        // Players who left (missing for longer than GRACE): take their blips off.
        let now = Instant::now();
        let gone: Vec<u8> = self
            .marks
            .iter()
            .filter(|(id, m)| !peers.iter().any(|p| p.id == **id) && now.duration_since(m.seen) > GRACE)
            .map(|(id, _)| *id)
            .collect();
        for id in gone {
            if let Some(m) = self.marks.remove(&id) {
                ui::remove_blip(m.blip);
                self.removed += 1;
            }
        }

        for p in peers {
            if !p.at.is_finite() {
                continue;
            }
            // The game can drop a blip on its own (map reset): recreate it.
            if self.marks.get(&p.id).is_some_and(|m| ui::blip_from_id(m.blip) == 0) {
                self.marks.remove(&p.id);
                self.lost += 1;
            }
            let want_type = if p.in_vehicle { types.car.unwrap_or(types.foot) } else { types.foot };
            let want_style = match style {
                Style::Green => types.green.or(types.friendly),
                Style::Friendly => types.friendly,
                Style::Colour => (!types.colours.is_empty())
                    .then(|| types.colours[(p.id as usize % TINTS.len()) % types.colours.len()])
                    .or(types.friendly),
                Style::None => None,
            };
            let Some(m) = self.marks.get_mut(&p.id) else {
                let Some(blip) = ui::create_point_blip(want_type, p.at) else {
                    self.note = "blip create failed (pool full?)".into();
                    continue;
                };
                ui::set_blip_name(blip, &label(p.name));
                if let Some(s) = want_style {
                    ui::set_blip_style(blip, s, true);
                }
                types.far_too.iter().for_each(|s| {
                    ui::set_blip_style(blip, *s, true);
                });
                if p.dead {
                    if let Some(f) = types.flash {
                        ui::set_blip_style(blip, f, true);
                    }
                }
                self.marks.insert(
                    p.id,
                    Mark { blip, at: p.at, name: p.name.to_owned(), in_vehicle: p.in_vehicle, dead: p.dead, style: want_style, seen: now },
                );
                self.created += 1;
                continue;
            };
            m.seen = now;
            if m.at.distance(p.at) > 0.25 && ui::move_point_blip(m.blip, p.at) {
                m.at = p.at;
                self.moves += 1;
            }
            if m.in_vehicle != p.in_vehicle && ui::set_blip_type(m.blip, want_type) {
                m.in_vehicle = p.in_vehicle;
                // A new base type replaces the look; put the style back on top.
                if let Some(s) = m.style {
                    ui::set_blip_style(m.blip, s, true);
                }
                types.far_too.iter().for_each(|s| {
                    ui::set_blip_style(m.blip, *s, true);
                });
                if m.dead {
                    if let Some(f) = types.flash {
                        ui::set_blip_style(m.blip, f, true);
                    }
                }
            }
            if m.style != want_style {
                if let Some(s) = m.style {
                    ui::set_blip_style(m.blip, s, false);
                }
                if let Some(s) = want_style {
                    ui::set_blip_style(m.blip, s, true);
                }
                m.style = want_style;
            }
            if m.dead != p.dead {
                if let Some(f) = types.flash {
                    ui::set_blip_style(m.blip, f, p.dead);
                }
                m.dead = p.dead;
            }
            if m.name != p.name {
                ui::set_blip_name(m.blip, &label(p.name));
                m.name = p.name.to_owned();
            }
        }
    }

    /// This marker stands for another player.
    pub fn is_ours(&self, blip: u32) -> bool {
        self.marks.values().any(|m| m.blip == blip)
    }

    /// Takes every blip off the map (feature switched off, or leaving the session).
    pub fn clear(&mut self) {
        for (_, m) in std::mem::take(&mut self.marks) {
            ui::remove_blip(m.blip);
            self.removed += 1;
        }
    }

    /// One line for the runner's status file.
    pub fn report(&self) -> String {
        let t = self.types.as_ref();
        format!(
            "blips: on={} shown={} created={} removed={} moves={} lost={} style={:?} foot={} car={} types={} green={} far_too={} letters={:?} pool={:?} {}",
            SITES_OK.load(Relaxed) && self.off != Some(true),
            self.marks.len(),
            self.created,
            self.removed,
            self.moves,
            self.lost,
            self.style,
            t.map_or("-", |t| t.foot_name.as_str()),
            t.is_some_and(|t| t.car.is_some()),
            t.map_or(0, |t| t.count),
            t.is_some_and(|t| t.green.is_some()),
            t.map_or(0, |t| t.far_too.len()),
            t.map(|t| t.letters.clone()).unwrap_or_default(),
            ui::blip_pool_usage(),
            self.note
        )
    }
}

/// Picks blip types the game actually defines (an unknown type makes the game return no blip).
fn resolve_types() -> Types {
    let all = ui::blip_types();
    // Upgrade GT(a) test knob: `REVIVED_BLIP_TYPES_DUMP=<file>` writes every blip type hash the game has, one a
    // line, to look for named ones (a letter or number marker) offline.
    if let Some(path) = std::env::var_os("REVIVED_BLIP_TYPES_DUMP").filter(|p| !p.is_empty()) {
        let mut hashes: Vec<u32> = all.iter().copied().collect();
        hashes.sort_unstable();
        let text: String = hashes.iter().map(|h| format!("{h:#010x}\n")).collect();
        let _ = std::fs::write(path, text);
    }
    let has = |name: &str| {
        let h = joaat(name);
        all.contains(&h).then_some(h)
    };
    let mut t = Types {
        car: has(CAR),
        friendly: has(FRIENDLY),
        flash: has(FLASH),
        colours: COLOURS.iter().filter_map(|c| has(c)).collect(),
        count: all.len(),
        green: has(COLOURS[0]),
        far_too: FAR_TOO.iter().filter_map(|n| has(n)).collect(),
        letters: ['A', 'G', 'I', 'Z']
            .into_iter()
            .flat_map(letter_names)
            .filter(|n| has(n).is_some())
            .collect(),
        ..Types::default()
    };
    let forced = std::env::var("REVIVED_BLIP_TYPE").ok().and_then(|v| {
        let h = match v.strip_prefix("0x") {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => joaat(&v),
        };
        all.contains(&h).then_some((h, v))
    });
    // a85-03/04: BLIP_STYLE_BUDDY (the first person-type match) made live blips that didn't show on
    // the pause map; BLIP_STYLE_LOCATION showed as a teal pin on the minimap and compass. LOCATION
    // is the default; the person types stay as fallbacks and can be tried with REVIVED_BLIP_TYPE.
    let picked = forced
        .or_else(|| has(LOCATION).map(|h| (h, LOCATION.to_string())))
        .or_else(|| PERSON_TYPES.iter().find_map(|n| has(n).map(|h| (h, n.to_string()))))
        .or_else(|| ui::waypoint_blip_type().map(|h| (h, "waypoint type".to_string())));
    if let Some((h, name)) = picked {
        t.foot = h;
        t.foot_name = name;
    }
    t
}

#[cfg(test)]
mod upgrade_tests {
    use super::*;

    #[test]
    fn a_blip_is_named_with_the_first_letter_in_front() {
        assert_eq!(label("Gosheto"), "(G) Gosheto");
        assert_eq!(label(" ivan "), "(I) ivan");
        assert_eq!(label("Жоро"), "(Ж) Жоро");
        assert_eq!(label(""), "");
    }
}
