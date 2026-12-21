//! A car's radio plays the same station for everyone, and as near as the game lets us the same song at the same place.
//!
//! Whoever sits in the car and changes the station tells the others; the newest word counts. The driver also says every
//! [`AGAIN`] what plays and how far it is, so that a friend who gets in later hears it too.

use super::*;
use super::plugin::{self, Now};
use crate::core::worldlog::server_us;
use revived_proto::Radio;

const N_PLAYER_STATION: u64 = 0x0329_D4DB_2FC4_C2D5;
const N_CAR_STATION: u64 = 0x54A9_D57A_BE78_4094;
const N_CAR_RADIO_IS_ON: u64 = 0x2D6C_7D8A_7350_6B74;
const N_SET_CAR_STATION: u64 = 0xBB47_85FF_35F1_69D8;
const N_CAR_RADIO_ON: u64 = 0x31B0_1D2D_A84E_FE7B;
const N_CAR_RADIO_OFF: u64 = 0xE762_788D_9217_7600;
const N_SONG: u64 = 0x82C1_2348_BE8E_F532;
const N_SONG_TIME: u64 = 0x9F04_FC8D_DB7D_C4CA;
const N_SONG_SET: u64 = 0x998A_94AA_11CD_5714;
const N_SONG_SEEK: u64 = 0xB5F3_6A82_7459_0B89;

const LOOK_EVERY: Duration = Duration::from_millis(400);
const AGAIN: Duration = Duration::from_secs(10);
/// After we tuned the radio ourselves, the game takes a moment; what it plays meanwhile is nobody's choice.
const SETTLE: Duration = Duration::from_secs(4);
/// A car whose radio can be heard.
const EARSHOT_M: f32 = 35.0;
/// Songs further apart than this are brought together.
const SONG_OFF_S: f32 = 1.5;
/// A song that changes this close to its end has simply ended.
const SONG_END_S: f64 = 4.0;
const MOST_TRIES: u32 = 5;

/// The radio of one car as its passengers last agreed on it.
#[derive(Debug, Default)]
struct Dial {
    /// What plays (`None`: not looked at yet).
    agreed: Option<u32>,
    /// Another station heard in the last look: it has to stay for two, as the wheel runs through them.
    other: Option<u32>,
    /// We only got in: what plays already is the driver's choice, not ours.
    guest: bool,
    quiet_until: Option<Instant>,
}

impl Dial {
    /// A look at what plays. True: somebody in this game changed it.
    fn look(&mut self, hears: u32, now: Instant) -> bool {
        if self.quiet_until.is_some_and(|t| now < t) {
            return false;
        }
        match self.agreed {
            None if self.guest => self.agreed = Some(hears),
            Some(a) if a == hears => self.other = None,
            _ if self.other == Some(hears) => {
                self.other = None;
                self.agreed = Some(hears);
                return true;
            }
            _ => self.other = Some(hears),
        }
        false
    }

    fn set(&mut self, station: u32, now: Instant) {
        *self = Dial { agreed: Some(station), other: None, guest: self.guest, quiet_until: Some(now + SETTLE) };
    }
}

/// The song of the plugin's Custom station as last seen here: was the change somebody's choice?
#[derive(Debug, Default)]
struct SongWatch {
    last: Option<(String, f64, f64)>,
}

impl SongWatch {
    fn changed_by_hand(&mut self, n: &Now) -> bool {
        let was = self.last.replace((n.song.clone(), n.pos_s, n.len_s));
        match was {
            Some((song, pos, len)) => song != n.song && !song.is_empty() && !n.song.is_empty() && (len <= 0.0 || pos < len - SONG_END_S),
            None => false,
        }
    }
}

/// What another player said about a car, and how far we are with it.
struct Theirs {
    from: u8,
    radio: Radio,
    /// The same station on this game's wheel. `None`: not looked up yet.
    station: Option<u32>,
    tries: u32,
    next: Instant,
    /// The plugin has been asked for this song.
    asked: bool,
}

#[derive(Default)]
pub(super) struct Cars {
    last: Option<Instant>,
    /// The car we sit in (its driver), and its dial.
    in_car_of: Option<u8>,
    dial: Dial,
    song: SongWatch,
    told_at: Option<Instant>,
    /// By the driver of the car.
    theirs: BTreeMap<u8, Theirs>,
    names: BTreeMap<u8, String>,
    /// What the player was told about (a station or a song they don't have), once each.
    noted: Option<String>,
}

/// Where a song is now that was at `pos_ms` at `at_us`.
fn pos_now_s(r: &Radio, server: Option<u64>) -> f32 {
    let gone = server.map_or(0, |now| now.saturating_sub(r.at_us).min(60_000_000));
    r.pos_ms as f32 / 1000.0 + gone as f32 / 1e6
}

impl Cars {
    pub(super) fn theirs(&mut self, from: u8, radio: Radio) {
        let same = self.theirs.get(&radio.car).filter(|t| t.radio.station == radio.station && t.radio.source == radio.source);
        let station = same.and_then(|t| t.station);
        let tries = same.map_or(0, |t| t.tries);
        self.theirs.insert(radio.car, Theirs { from, station, tries, next: Instant::now(), asked: false, radio });
    }
}

impl World {
    pub(super) fn radio_tick(&mut self, local: usize, in_coop: bool, peers: &[Peer]) {
        if !due(&mut self.together.radio.last, LOOK_EVERY) {
            return;
        }
        let me = crate::game::LOCAL_ID.load(Relaxed);
        if !in_coop || peers.is_empty() || me == 0 {
            let last = self.together.radio.last;
            self.together.radio = Cars { last, ..Default::default() };
            return;
        }
        self.together.radio.theirs.retain(|id, _| *id == me || peers.iter().any(|p| p.id == *id));
        self.together.radio.names = peers.iter().map(|p| (p.id, p.name.clone())).collect();
        // SAFETY: a live ped, and the vehicle it sits in.
        let car = unsafe { engine::ped_vehicle(local) };
        let driver = car.map(|c| self.cars.iter().find(|(_, k)| k.ptr == c && k.live()).map_or(me, |(id, _)| *id));
        if self.together.radio.in_car_of != driver {
            let r = &mut self.together.radio;
            r.in_car_of = driver;
            r.dial = Dial { guest: driver != Some(me), ..Default::default() };
            r.song = SongWatch::default();
            r.told_at = None;
            if let Some(d) = driver {
                // Getting in is no choice of station: it plays what was last said of this car, if anything was.
                match r.theirs.get_mut(&d).filter(|_| d != me) {
                    Some(t) => {
                        t.tries = 0;
                        t.next = Instant::now();
                        r.dial.set(t.station.unwrap_or(t.radio.station), Instant::now());
                    }
                    None if d != me => r.dial.quiet_until = Some(Instant::now() + SETTLE),
                    None => {}
                }
            }
        }
        if let Some(d) = driver {
            self.radio_tell(me, d);
        }
        self.radio_play(local, me, driver, car);
    }

    /// We sit in the car of `driver`: tell the others when somebody here changed the station or the song.
    fn radio_tell(&mut self, me: u8, driver: u8) {
        let Some(n_hears) = self.native(N_PLAYER_STATION) else { return };
        // SAFETY (here and below): AUDIO script commands with the arguments their handlers read.
        let hears = unsafe { cmd::invoke(n_hears, &Args::new(), 1) }.u32();
        let now = Instant::now();
        let ours = plugin::STATIONS.contains(&hears).then(|| plugin::now(hears)).flatten();
        let r = &mut self.together.radio;
        let quiet = r.dial.quiet_until.is_some_and(|t| now < t);
        let mut tell = r.dial.look(hears, now);
        if let Some(n) = &ours {
            // Nothing here chose a song that came with the other's word.
            let by_hand = r.song.changed_by_hand(n);
            tell |= by_hand && !quiet && r.dial.agreed == Some(hears);
        }
        // The driver repeats it, but not over a word of the passenger's that isn't carried out yet.
        tell |= driver == me && r.dial.agreed == Some(hears) && !quiet && r.told_at.is_none_or(|t| t.elapsed() >= AGAIN);
        if !tell {
            return;
        }
        r.told_at = Some(now);
        r.theirs.remove(&driver); // ours is the newest word now
        let mut radio = Radio { car: driver, station: hears, at_us: server_us().unwrap_or(0), ..Default::default() };
        if let Some(n) = ours {
            radio.source = n.source;
            if n.flags & plugin::SONG != 0 {
                radio.song = n.song;
                radio.title = n.title;
                radio.pos_ms = (n.pos_s * 1000.0) as u32;
            }
        } else if hears != 0 && !plugin::STATIONS.contains(&hears) {
            if let (Some(n_song), Some(n_time)) = (self.native(N_SONG), self.native(N_SONG_TIME)) {
                radio.track = unsafe { cmd::invoke(n_song, Args::new().u32(hears), 1) }.u32();
                let t = unsafe { cmd::invoke(n_time, Args::new().u32(hears), 1) }.f32();
                radio.pos_ms = if t.is_finite() { (t.clamp(0.0, 36_000.0) * 1000.0) as u32 } else { 0 };
            }
        }
        crate::core::worldlog::event("radio", &format!("told: car of #{driver} plays {hears:08x} {:?}", radio.title));
        crate::game::story_out(Story::Radio(radio));
    }

    /// Carries out what the others said about the cars near us.
    fn radio_play(&mut self, local: usize, me: u8, driver: Option<u8>, car: Option<usize>) {
        let natives = (
            self.native(N_CAR_STATION),
            self.native(N_CAR_RADIO_IS_ON),
            self.native(N_SET_CAR_STATION),
            self.native(N_CAR_RADIO_ON),
            self.native(N_CAR_RADIO_OFF),
        );
        let (Some(n_station), Some(n_is_on), Some(n_set), Some(n_on), Some(n_off)) = natives else { return };
        let here = unsafe { engine::position(local) };
        for id in self.together.radio.theirs.keys().copied().collect::<Vec<_>>() {
            let in_it = driver == Some(id);
            let ptr = if in_it { car } else { self.cars.get(&id).filter(|c| c.live() && c.awake).map(|c| c.ptr) };
            let Some(ptr) = ptr.filter(|_| id != me || in_it) else { continue };
            if !in_it && unsafe { engine::position(ptr) }.distance(here) > EARSHOT_M {
                continue;
            }
            let now = Instant::now();
            let Some(t) = self.together.radio.theirs.get_mut(&id).filter(|t| now >= t.next) else { continue };
            t.next = now + Duration::from_secs(2);
            let who = t.from;
            let mut note = None;
            // The same station here. The plugin's live ones can be in another order in its stations.txt.
            if t.station.is_none() || (in_it && !t.asked && plugin::STATIONS.contains(&t.radio.station)) {
                t.asked = in_it;
                let theirs = &t.radio;
                let ask = Now {
                    station: theirs.station,
                    flags: u32::from(in_it && !theirs.song.is_empty()) * plugin::SONG,
                    pos_s: f64::from(pos_now_s(theirs, server_us())),
                    source: theirs.source.clone(),
                    song: theirs.song.clone(),
                    title: theirs.title.clone(),
                    ..Default::default()
                };
                let same = if plugin::STATIONS.contains(&theirs.station) { plugin::follow(&ask) } else { None };
                t.station = Some(same.unwrap_or(theirs.station));
                if same == Some(0) {
                    note = Some(format!("plays {}, which your radio doesn't have", if theirs.source.is_empty() { "a station" } else { &theirs.source }));
                }
            }
            let want = t.station.unwrap_or(t.radio.station);
            let off = t.radio.station == 0;
            if want == 0 && !off {
                self.radio_note(who, note);
                continue;
            }
            let radio = t.radio.clone();
            let tries = t.tries;
            unsafe {
                // One handle for one car (see `objects::obj_state` on why not more).
                let h = Handle(engine::script_handle(ptr));
                let on = cmd::invoke(n_is_on, Args::new().handle(h).bool(false), 1).bool();
                let plays = cmd::invoke(n_station, Args::new().handle(h), 1).u32();
                let right = if off { !on } else { on && plays == want };
                if !right && tries < MOST_TRIES {
                    if off {
                        cmd::invoke(n_off, Args::new().handle(h).bool(false), 1);
                    } else {
                        let took = cmd::invoke(n_set, Args::new().handle(h).u32(want).bool(true).bool(false), 1).bool();
                        cmd::invoke(n_on, Args::new().handle(h).bool(false), 1);
                        if !took && tries + 1 == MOST_TRIES {
                            note = Some("plays a station your radio doesn't have".into());
                        }
                    }
                    if in_it {
                        self.together.radio.dial.set(want, now);
                    }
                    if let Some(t) = self.together.radio.theirs.get_mut(&id) {
                        t.tries += 1;
                    }
                } else if right {
                    if let Some(t) = self.together.radio.theirs.get_mut(&id) {
                        t.tries = 0;
                    }
                    if in_it && !off {
                        if plugin::STATIONS.contains(&want) {
                            // The plugin looks for the song by itself; say so once if it isn't there.
                            if plugin::now(want).is_some_and(|n| n.flags & plugin::MISSING != 0) && !radio.title.is_empty() {
                                note = Some(format!("plays {} (not in your music)", radio.title));
                            }
                        } else {
                            self.same_song(want, &radio);
                        }
                    }
                }
            }
            self.radio_note(who, note);
        }
    }

    /// The game's own stations: the same song, at the same place in it.
    fn same_song(&mut self, station: u32, r: &Radio) {
        let natives = (self.native(N_SONG), self.native(N_SONG_TIME), self.native(N_SONG_SET), self.native(N_SONG_SEEK));
        let (Some(n_song), Some(n_time), Some(n_set), Some(n_seek)) = natives else { return };
        if r.track == 0 {
            return;
        }
        let Some(server) = server_us() else { return };
        // SAFETY: AUDIO script commands (u32 station, then a song hash or seconds); they look both up and do nothing when
        // there is no such song.
        unsafe {
            if cmd::invoke(n_song, Args::new().u32(station), 1).u32() != r.track {
                cmd::invoke(n_set, Args::new().u32(station).u32(r.track), 0);
                return; // the next look sees whether it took
            }
            let is = cmd::invoke(n_time, Args::new().u32(station), 1).f32();
            let want = pos_now_s(r, Some(server));
            if is.is_finite() && (is - want).abs() > SONG_OFF_S {
                cmd::invoke(n_seek, Args::new().u32(station).f32(want), 1);
            }
        }
    }

    fn radio_note(&mut self, who: u8, note: Option<String>) {
        let Some(note) = note.filter(|n| self.together.radio.noted.as_ref() != Some(n)) else { return };
        let name = self.together.radio.names.get(&who).cloned().unwrap_or_else(|| "Your partner".into());
        announce(std::iter::once(format!("{name} {note}")));
        self.together.radio.noted = Some(note);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_station_passed_over_on_the_wheel_is_not_told() {
        let (mut d, t) = (Dial::default(), Instant::now());
        assert!(!d.look(1, t));
        assert!(d.look(1, t), "the first station is news");
        assert!(!d.look(2, t));
        assert!(!d.look(3, t), "2 was only passed over");
        assert!(d.look(3, t));
        assert!(!d.look(3, t), "told once");
    }

    #[test]
    fn getting_into_a_car_is_no_choice_of_station() {
        let (mut d, t) = (Dial { guest: true, ..Default::default() }, Instant::now());
        assert!(!d.look(1, t) && !d.look(1, t));
        assert!(!d.look(2, t));
        assert!(d.look(2, t), "turning the dial in it is");
    }

    #[test]
    fn what_the_other_player_chose_is_not_told_back() {
        let (mut d, t) = (Dial::default(), Instant::now());
        d.set(7, t);
        // The old station for a moment, while the game retunes.
        for ms in [0, 400, 800, 3900] {
            assert!(!d.look(1, t + Duration::from_millis(ms)));
        }
        let later = t + SETTLE;
        assert!(!d.look(7, later));
        assert!(!d.look(0, later));
        assert!(d.look(0, later), "then turning it off is news again");
    }

    fn now(song: &str, pos: f64) -> Now {
        Now { song: song.into(), pos_s: pos, len_s: 200.0, ..Default::default() }
    }

    #[test]
    fn a_skipped_song_is_a_choice_and_one_that_ended_is_not() {
        let mut w = SongWatch::default();
        assert!(!w.changed_by_hand(&now("a", 10.0)));
        assert!(!w.changed_by_hand(&now("a", 11.0)));
        assert!(w.changed_by_hand(&now("b", 0.2)));
        assert!(!w.changed_by_hand(&now("b", 198.0)));
        assert!(!w.changed_by_hand(&now("c", 0.1)));
    }

    #[test]
    fn a_song_goes_on_while_the_word_is_under_way() {
        let r = Radio { pos_ms: 60_000, at_us: 5_000_000, ..Default::default() };
        assert_eq!(pos_now_s(&r, Some(7_500_000)), 62.5);
        assert_eq!(pos_now_s(&r, Some(1)), 60.0);
        assert_eq!(pos_now_s(&r, None), 60.0);
    }
}
