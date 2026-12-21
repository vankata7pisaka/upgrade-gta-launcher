//! B107: session recording. Owner: Agent B.
//!
//! `revived-server --record DIR` (or `record = "DIR"` in revived-server.toml) writes one path file per
//! player stint (join to leave) from the states the server relays: `DIR/<nn>-<name>.path`, in the
//! revived-net `path` format (`t x y z heading move [veh…]`, the same as `REVIVED_RECORD` and
//! `revived-bot --path`). `t` is seconds since the recording started, at most 10 lines a second per
//! player. `bot/replay/replay.py DIR` plays the files back with one bot each.
//!
//! [`Recorder`] does no I/O: it turns states into [`Rec`] items and `main.rs` writes them.

use std::collections::BTreeMap;

use revived_net::path::format_line;
use revived_net::proto::PlayerState;

/// Least time between two lines of one player (10 Hz; the bot interpolates in between).
pub const RECORD_GAP_US: u64 = 100_000;

#[derive(Clone, Debug, PartialEq)]
pub enum Rec {
    /// Start a new file `name` (a bare file name, safe on Windows and Linux) with this header text.
    Open { file: String, header: String },
    /// Append one line to a file opened earlier.
    Line { file: String, line: String },
    /// That player left: the file is complete.
    Close { file: String },
}

struct Stint {
    name: String,
    file: String,
    last_state_us: u64,
    last_line_us: Option<u64>,
}

pub struct Recorder {
    start_us: u64,
    version: String,
    stints: BTreeMap<u8, Stint>,
    opened: u32,
}

impl Recorder {
    /// Recording starts at server time `start_us`; `version` goes in each file's header.
    pub fn new(start_us: u64, version: &str) -> Self {
        Self { start_us, version: version.into(), stints: BTreeMap::new(), opened: 0 }
    }

    /// Files opened so far.
    pub fn files(&self) -> u32 {
        self.opened
    }

    /// Takes everyone in the session now: (id, name, server time the state arrived, state).
    /// Players missing from `players` have left, and a new name under the same id is a new stint.
    pub fn feed<'a>(&mut self, players: impl IntoIterator<Item = (u8, &'a str, u64, PlayerState)>) -> Vec<Rec> {
        let mut out = Vec::new();
        let mut seen = Vec::new();
        for (id, name, t_us, s) in players {
            seen.push(id);
            if self.stints.get(&id).is_some_and(|st| st.name != name) {
                let st = self.stints.remove(&id).unwrap();
                out.push(Rec::Close { file: st.file });
            }
            if !self.stints.contains_key(&id) {
                self.opened += 1;
                let file = format!("{:02}-{}.path", self.opened, file_safe(name));
                let header = format!(
                    "# revived-server {} recording (B107): player #{id} {name:?}\n\
                     # t = seconds since the recording started; replay: bot/replay/replay.py\n\
                     # name: {name}\n",
                    self.version
                );
                out.push(Rec::Open { file: file.clone(), header });
                self.stints.insert(id, Stint { name: name.into(), file, last_state_us: u64::MAX, last_line_us: None });
            }
            let st = self.stints.get_mut(&id).unwrap();
            if t_us == st.last_state_us || t_us < self.start_us {
                continue; // nothing new from this player
            }
            st.last_state_us = t_us;
            if st.last_line_us.is_some_and(|l| t_us < l + RECORD_GAP_US) {
                continue;
            }
            if !s.pos.iter().all(|p| p.is_finite()) || !s.heading.is_finite() {
                continue;
            }
            st.last_line_us = Some(t_us);
            let t = (t_us - self.start_us) as f64 / 1e6;
            out.push(Rec::Line { file: st.file.clone(), line: format_line(t, &s) });
        }
        let gone: Vec<u8> = self.stints.keys().copied().filter(|id| !seen.contains(id)).collect();
        for id in gone {
            let st = self.stints.remove(&id).unwrap();
            out.push(Rec::Close { file: st.file });
        }
        out
    }
}

/// A player name as part of a file name: letters, digits, `-` and `_`; anything else becomes `_`.
fn file_safe(name: &str) -> String {
    let s: String = name.chars().take(24).map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    if s.is_empty() {
        "player".into()
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use revived_net::path::Path;
    use revived_net::proto::{MoveMode, VehicleState};

    fn st(x: f64) -> PlayerState {
        PlayerState { pos: [x, 2.0, 3.0], heading: 0.5, move_mode: MoveMode::Run, health: 200, ..Default::default() }
    }

    fn lines(recs: &[Rec], file: &str) -> Vec<String> {
        recs.iter()
            .filter_map(|r| match r {
                Rec::Line { file: f, line } if f == file => Some(line.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn one_file_per_stint_and_10hz() {
        let mut r = Recorder::new(1_000_000, "0.0.48");
        let mut all = Vec::new();
        // 20 Hz states for 2 s from two players; the second joins 1 s late.
        for k in 0..40u64 {
            let t = 1_000_000 + k * 50_000;
            let mut ps = vec![(1u8, "Peyton", t, st(k as f64))];
            if k >= 20 {
                ps.push((2u8, "bot one", t, st(-(k as f64))));
            }
            all.extend(r.feed(ps));
        }
        assert_eq!(r.files(), 2);
        assert!(all.contains(&Rec::Open { file: "01-Peyton.path".into(), header: all_header(&all, "01-Peyton.path") }));
        let a = lines(&all, "01-Peyton.path");
        let b = lines(&all, "02-bot_one.path");
        assert_eq!(a.len(), 20, "10 Hz over 2 s");
        assert_eq!(b.len(), 10);
        assert!(a[0].starts_with("0.000 "));
        assert!(b[0].starts_with("1.000 "), "aligned to the recording start: {}", b[0]);
        // Player 1 leaves: its file closes, player 2's stays open.
        let recs = r.feed(vec![(2u8, "bot one", 3_000_000, st(0.0))]);
        assert!(recs.contains(&Rec::Close { file: "01-Peyton.path".into() }));
        // A different name under id 2 is a new stint.
        let recs = r.feed(vec![(2u8, "other", 3_100_000, st(0.0))]);
        assert_eq!(recs[0], Rec::Close { file: "02-bot_one.path".into() });
        assert!(matches!(&recs[1], Rec::Open { file, .. } if file == "03-other.path"));
    }

    fn all_header(all: &[Rec], file: &str) -> String {
        all.iter()
            .find_map(|r| match r {
                Rec::Open { file: f, header } if f == file => Some(header.clone()),
                _ => None,
            })
            .unwrap()
    }

    #[test]
    fn same_state_twice_is_one_line_and_bad_states_skipped() {
        let mut r = Recorder::new(0, "x");
        let mut all = r.feed(vec![(1u8, "a", 0, st(0.0))]);
        all.extend(r.feed(vec![(1u8, "a", 0, st(0.0))]));
        all.extend(r.feed(vec![(1u8, "a", 200_000, st(f64::NAN))]));
        all.extend(r.feed(vec![(1u8, "a", 300_000, st(1.0))]));
        assert_eq!(lines(&all, "01-a.path").len(), 2);
    }

    #[test]
    fn recording_parses_back_as_a_path() {
        let mut r = Recorder::new(0, "x");
        let mut text = String::new();
        for k in 0..30u64 {
            let mut s = st(k as f64);
            if k >= 10 {
                s.set_vehicle(Some(VehicleState { model: 0xb779a091, seat: 0, pos: s.pos, rot: [0.0, 0.0, 0.0, 1.0], ..Default::default() }));
            }
            for rec in r.feed(vec![(4u8, "drv", 500_000 + k * 100_000, s)]) {
                match rec {
                    Rec::Open { header, .. } => text += &header,
                    Rec::Line { line, .. } => {
                        text += &line;
                        text.push('\n');
                    }
                    Rec::Close { .. } => {}
                }
            }
        }
        let p = Path::parse(&text).expect("recording is a valid path file");
        assert_eq!(p.len(), 30);
        assert!((p.duration() - 2.9).abs() < 1e-6);
        let mid = p.sample(1.5);
        assert!((mid.pos[0] - 15.0).abs() < 1e-6);
        assert!(mid.vehicle.is_some());
    }

    #[test]
    fn file_names_are_safe() {
        assert_eq!(file_safe("a/b\\c:d*e"), "a_b_c_d_e");
        assert_eq!(file_safe(""), "player");
        assert_eq!(file_safe("Jäsón"), "J_s_n");
    }
}
