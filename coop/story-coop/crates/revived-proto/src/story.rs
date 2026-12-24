//! Story Co-op (0.9.0): what the two games tell each other about the story itself, all in [`crate::Event::Story`].
//!
//! [`Story::Marks`], [`Story::Objective`] and [`Story::Scene`] come from the Story Host only; the server keeps the
//! newest of each for a friend who joins later. The others come from either player and go to everyone else.

use crate::codec::{Error, Reader, Result, Writer};
use crate::packet::{decode_items, encode_items};

/// Most mission markers in one message (27 bytes each).
pub const MAX_MARKS: usize = 24;
/// Longest objective line, in bytes (a string's length is one byte on the wire).
pub const MAX_OBJECTIVE: usize = 250;
/// Longest name of a music source or a song of the radio plugin, in bytes.
pub const MAX_SOURCE: usize = 60;
pub const MAX_SONG: usize = 150;

/// One marker on the Story Host's map that belongs to the mission.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Mark {
    /// The marker's id in the host's game: the same marker keeps it while it moves.
    pub key: u32,
    /// The game's own names (hashes) for what it looks like: the base type and one style over it (0 = none).
    pub kind: u32,
    pub style: u32,
    pub at: [f32; 3],
    /// 0: a point, else an area of this many metres.
    pub radius: f32,
}

/// What a car's radio plays.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Radio {
    /// The player whose car it is (the driver), who may be the receiver.
    pub car: u8,
    /// The station's hash, 0 = off.
    pub station: u32,
    /// The game's own song on it (0 = not known), and how far into the song it was at `at_us`.
    pub track: u32,
    pub pos_ms: u32,
    /// The server's clock when `pos_ms` was read.
    pub at_us: u64,
    /// Stations of the radio plugin: which of its sources, which song there, and that song as a player reads it.
    pub source: String,
    pub song: String,
    pub title: String,
}

/// A door of a building.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Door {
    /// Found like the broken objects: by its model and the place it hangs.
    pub model: u32,
    pub at: [f32; 3],
    /// How far open, -100 to 100 (the sign is the side it swings to).
    pub open: i8,
    pub locked: bool,
}

/// A cutscene on the Story Host's screen, with what is needed to play the same one.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Scene {
    /// The scene's name hash; 0 = no cutscene (any more).
    pub name: u32,
    pub guid: u64,
    pub flags: u64,
    pub list: u32,
    /// How far into it the host was at `at_us` (server clock).
    pub pos_ms: u32,
    pub at_us: u64,
    /// Where it plays: a quaternion and a place in the world.
    pub rot: [f32; 4],
    pub at: [f32; 3],
    pub can_skip: bool,
    /// How many of its people the mission put into it itself (a [`Part`] each).
    pub people: u8,
}

/// Upgrade GT(a): somebody the mission put into a cutscene. A scene has only the people that come with it: these stand
/// about in the host's world, and without them the others saw a scene with nobody in it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Part {
    /// The scene's name hash, and the name it knows this person by.
    pub scene: u32,
    pub name: u32,
    /// Who it is: a model and what they wear (as [`crate::Event::Outfit`] has it).
    pub model: u32,
    pub items: Vec<[u32; 2]>,
}

/// Upgrade GT(a): what happened to a player's car that its own game doesn't know: another player shot at it, or (said by
/// the player whose car it is) it blew up.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CarHit {
    /// The player whose car it is, and its model (they may be in another one by now).
    pub car: u8,
    pub model: u32,
    /// Where it was then: a new car of the same kind somewhere else has nothing to do with it.
    pub at: [f32; 3],
    /// What it lost: doors, tyres and windows (a bit each), and body and engine health (of 250).
    pub doors: u8,
    pub tyres: u8,
    pub windows: u8,
    pub body: u8,
    pub engine: u8,
    pub boom: bool,
}

/// Upgrade GT(a): this player is on the way into a car: their body here gets in as they do, instead of being in the seat
/// all at once when they have sat down.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Board {
    /// The player whose car it is, or was last (0 = nobody's).
    pub car: u8,
    /// Its model (0: they gave it up), and where it stands.
    pub model: u32,
    pub at: [f32; 3],
    /// The seat, as the game's scripts count: -1 is the driver's, 0 the one beside it.
    pub seat: i8,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Story {
    /// Every mission marker there is now (an empty list takes them all off).
    Marks(Vec<Mark>),
    /// The objective line as the host's game has it, and whether it is on the screen. Empty: none.
    Objective { text: String, shown: bool },
    Radio(Radio),
    Door(Door),
    Scene(Scene),
    Part(Part),
    CarHit(CarHit),
    /// Upgrade GT(a): the mission gave the Story Host this weapon, or this much more ammo for it: the friend gets the same.
    Gift { weapon: u32, ammo: u16 },
    Board(Board),
}

impl Story {
    /// Only the Story Host may say it, and whoever joins later is told.
    pub fn from_host_only(&self) -> bool {
        matches!(self, Story::Marks(_) | Story::Objective { .. } | Story::Scene(_) | Story::Part(_) | Story::Gift { .. })
    }

    /// Numbers that a game could choke on never get past the server.
    pub fn is_sane(&self) -> bool {
        let place = |p: &[f32; 3]| p.iter().all(|c| c.is_finite() && c.abs() < 100_000.0);
        match self {
            Story::Marks(m) => m.iter().all(|m| place(&m.at) && m.radius.is_finite() && (0.0..20_000.0).contains(&m.radius)),
            Story::Door(d) => place(&d.at) && (-100..=100).contains(&d.open),
            Story::Scene(s) => s.name == 0 || (place(&s.at) && s.rot.iter().all(|c| c.is_finite() && c.abs() <= 1.01) && s.pos_ms < 3_600_000),
            Story::Objective { .. } | Story::Radio(_) => true,
            Story::CarHit(h) => place(&h.at),
            Story::Part(p) => p.scene != 0 && p.name != 0 && p.model != 0,
            Story::Gift { weapon, ammo } => *weapon != 0 && *ammo <= 9999,
            Story::Board(b) => b.model == 0 || (place(&b.at) && (-1..=14).contains(&b.seat)),
        }
    }

    pub(crate) fn encode(&self, w: &mut Writer) {
        match self {
            Story::Marks(marks) => {
                w.u8(1);
                let n = marks.len().min(MAX_MARKS);
                w.u8(n as u8);
                for m in &marks[..n] {
                    w.u32(m.key);
                    w.u32(m.kind);
                    w.u32(m.style);
                    w.f32s(&m.at);
                    w.u16(m.radius.clamp(0.0, 20_000.0) as u16);
                }
            }
            Story::Objective { text, shown } => {
                w.u8(2);
                w.u8(u8::from(*shown));
                w.str(text, MAX_OBJECTIVE);
            }
            Story::Radio(r) => {
                w.u8(3);
                w.u8(r.car);
                w.u32(r.station);
                w.u32(r.track);
                w.u32(r.pos_ms);
                w.u64(r.at_us);
                w.str(&r.source, MAX_SOURCE);
                w.str(&r.song, MAX_SONG);
                w.str(&r.title, MAX_SONG);
            }
            Story::Door(d) => {
                w.u8(4);
                w.u32(d.model);
                w.f32s(&d.at);
                w.u8(d.open as u8);
                w.u8(u8::from(d.locked));
            }
            Story::Scene(s) => {
                w.u8(5);
                w.u32(s.name);
                if s.name != 0 {
                    w.u64(s.guid);
                    w.u64(s.flags);
                    w.u32(s.list);
                    w.u32(s.pos_ms);
                    w.u64(s.at_us);
                    w.f32s(&s.rot);
                    w.f32s(&s.at);
                    w.u8(u8::from(s.can_skip));
                    w.u8(s.people);
                }
            }
            Story::CarHit(h) => {
                w.u8(7);
                w.u8(h.car);
                w.u32(h.model);
                w.f32s(&h.at);
                for part in [h.doors, h.tyres, h.windows, h.body, h.engine, u8::from(h.boom)] {
                    w.u8(part);
                }
            }
            Story::Gift { weapon, ammo } => {
                w.u8(8);
                w.u32(*weapon);
                w.u16(*ammo);
            }
            Story::Board(b) => {
                w.u8(9);
                w.u8(b.car);
                w.u32(b.model);
                w.f32s(&b.at);
                w.u8(b.seat as u8);
            }
            Story::Part(p) => {
                w.u8(10);
                w.u32(p.scene);
                w.u32(p.name);
                w.u32(p.model);
                encode_items(w, &p.items);
            }
        }
    }

    pub(crate) fn decode(r: &mut Reader) -> Result<Self> {
        Ok(match r.u8()? {
            1 => {
                let n = (r.u8()? as usize).min(MAX_MARKS);
                let mut marks = Vec::with_capacity(n);
                for _ in 0..n {
                    marks.push(Mark { key: r.u32()?, kind: r.u32()?, style: r.u32()?, at: r.f32s()?, radius: f32::from(r.u16()?) });
                }
                Story::Marks(marks)
            }
            2 => {
                let shown = r.u8()? != 0;
                Story::Objective { text: r.str(MAX_OBJECTIVE)?, shown }
            }
            3 => Story::Radio(Radio {
                car: r.u8()?,
                station: r.u32()?,
                track: r.u32()?,
                pos_ms: r.u32()?,
                at_us: r.u64()?,
                source: r.str(MAX_SOURCE)?,
                song: r.str(MAX_SONG)?,
                title: r.str(MAX_SONG)?,
            }),
            4 => Story::Door(Door { model: r.u32()?, at: r.f32s()?, open: r.u8()? as i8, locked: r.u8()? != 0 }),
            5 => match r.u32()? {
                0 => Story::Scene(Scene::default()),
                name => Story::Scene(Scene {
                    name,
                    guid: r.u64()?,
                    flags: r.u64()?,
                    list: r.u32()?,
                    pos_ms: r.u32()?,
                    at_us: r.u64()?,
                    rot: r.f32s()?,
                    at: r.f32s()?,
                    can_skip: r.u8()? != 0,
                    people: r.u8()?,
                }),
            },
            // (6 was the friend's vote to skip a cutscene, until 0.12.0.)
            7 => Story::CarHit(CarHit {
                car: r.u8()?,
                model: r.u32()?,
                at: r.f32s()?,
                doors: r.u8()?,
                tyres: r.u8()?,
                windows: r.u8()?,
                body: r.u8()?,
                engine: r.u8()?,
                boom: r.u8()? != 0,
            }),
            8 => Story::Gift { weapon: r.u32()?, ammo: r.u16()? },
            9 => Story::Board(Board { car: r.u8()?, model: r.u32()?, at: r.f32s()?, seat: r.u8()? as i8 }),
            10 => Story::Part(Part { scene: r.u32()?, name: r.u32()?, model: r.u32()?, items: decode_items(r)? }),
            _ => return Err(Error::BadValue("story message")),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Event, Header, Message, Packet, MAX_PACKET};

    fn there_and_back(what: Story) -> Story {
        let p = Packet { header: Header::default(), events: vec![(7, Event::Story { id: 2, what })], msg: Message::Events };
        match Packet::decode(&p.encode().unwrap()).unwrap().events.remove(0).1 {
            Event::Story { id: 2, what } => what,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn every_story_message_arrives_as_it_was_sent() {
        let mark = Mark { key: 0x8000_0012, kind: 0xABCD_EF01, style: 3, at: [-1234.5, 88.25, 12.0], radius: 40.0 };
        let radio = Radio {
            car: 2,
            station: 0x5F19_4C38,
            track: 9,
            pos_ms: 61_250,
            at_us: u64::MAX / 3,
            source: "local".into(),
            song: "01 - Energy.flac".into(),
            title: "Kraftstoff – Energy".into(),
        };
        let scene = Scene {
            name: 5,
            guid: u64::MAX - 1,
            flags: 1 << 40 | 1,
            list: 77,
            pos_ms: 12_345,
            at_us: 99,
            rot: [0.0, 0.0, 0.707, 0.707],
            at: [1.0, -2.0, 3.5],
            can_skip: true,
            people: 2,
        };
        for what in [
            Story::Marks(vec![mark; 3]),
            Story::Marks(Vec::new()),
            Story::Objective { text: "Get to the ~y~boat~s~.".into(), shown: true },
            Story::Radio(radio),
            Story::Door(Door { model: 4, at: [0.5, 1.5, -2.5], open: -87, locked: true }),
            Story::Scene(scene),
            Story::Scene(Scene::default()),
            Story::Part(Part { scene: 5, name: 0x257E_5BAC, model: 0x1545_B75D, items: vec![[1, 2], [3, 4]] }),
            Story::Gift { weapon: 0x298D_4E30, ammo: 120 },
            Story::Board(Board { car: 1, model: 0xFB88_898F, at: [-10.5, 2.25, 3.0], seat: -1 }),
            Story::Board(Board::default()),
            Story::CarHit(CarHit { car: 2, model: 0xFB88_898F, at: [1.5, -2.0, 30.0], doors: 1, tyres: 48, windows: 63, body: 128, engine: 250, boom: true }),
        ] {
            assert!(what.is_sane());
            assert_eq!(there_and_back(what.clone()), what);
        }
    }

    #[test]
    fn the_longest_messages_fit_in_a_packet() {
        let long = "é".repeat(400);
        for what in [
            Story::Marks(vec![Mark::default(); 200]),
            Story::Objective { text: long.clone(), shown: true },
            Story::Radio(Radio { source: long.clone(), song: long.clone(), title: long, ..Default::default() }),
            Story::Part(Part { items: vec![[1, 2]; 300], ..Default::default() }),
        ] {
            let p = Packet { header: Header::default(), events: vec![(1, Event::Story { id: 0, what })], msg: Message::Events };
            let len = p.encode().expect("fits").len();
            assert!(len <= MAX_PACKET, "{len}");
        }
    }

    #[test]
    fn places_that_are_not_places_are_not_sane() {
        for bad in [f32::NAN, f32::INFINITY, 1e9] {
            assert!(!Story::Marks(vec![Mark { at: [0.0, bad, 0.0], ..Default::default() }]).is_sane());
            assert!(!Story::Door(Door { at: [bad, 0.0, 0.0], ..Default::default() }).is_sane());
            assert!(!Story::Board(Board { model: 1, at: [bad, 0.0, 0.0], ..Default::default() }).is_sane());
            assert!(!Story::Scene(Scene { name: 1, at: [0.0, 0.0, bad], ..Default::default() }).is_sane());
            assert!(!Story::Scene(Scene { name: 1, rot: [bad, 0.0, 0.0, 1.0], ..Default::default() }).is_sane());
        }
    }
}
