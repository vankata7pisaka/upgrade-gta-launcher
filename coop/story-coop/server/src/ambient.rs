//! B99/A80: ambient world sync, the server half. One player (the **host**) reports the traffic and
//! pedestrians its game runs near it; the server keeps the newest report of each entity and, at
//! [`RELAY_EVERY_US`], sends every other player the ones within [`AMBIENT_RADIUS_M`] of them, nearest
//! first, at most [`MAX_PER_PLAYER`]. Off unless `ambient = true` in revived-server.toml.
//!
//! Host choice: players say they can host with `AmbientOffer { on }`. A118 (area hosting): every player
//! has a **source**: itself (it hosts the area around it) or a host within [`AREA_JOIN_M`]. A player
//! that ends up more than [`AREA_LEAVE_M`] from its host hosts its own area from then on (its game keeps the
//! host's NPCs it had as copies and runs them itself); two hosts that meet become one area again, under the
//! one that was there. Each player hears its own source in `AmbientHost { id }` (its own id = "you host").
//! Entities, outfits, kills and vehicle states stay inside one area: keys are a host's own.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use revived_net::proto::{ambient_flags, AmbientEntity, AmbientKind, AMBIENT_RADIUS_M};

/// Relay rate to the other players: every server tick (50 ms, and a little less here, as ticks are not exact). Only
/// what was reported since the last one goes out, so this costs delay, not bandwidth.
pub const RELAY_EVERY_US: u64 = 40_000;
/// A moving player gets what is around the place they will be in this many seconds as well, at most
/// [`AHEAD_MAX_M`] ahead: at speed, what came into range around them was made when they had already passed it.
pub const AHEAD_S: f64 = 4.0;
pub const AHEAD_MAX_M: f64 = 150.0;
/// An entity not reported for this long is gone (the receivers drop it when it stops arriving).
pub const ENTITY_TTL_US: u64 = 1_000_000;
/// Most entities a player gets per relay (5 messages of 12, ~36 KB/s at 10 Hz; 36 before 0.0.52).
pub const MAX_PER_PLAYER: usize = 96;
/// B117: parked cars (`ambient_flags::PARKED`) a player gets per relay on top of [`MAX_PER_PLAYER`], so they
/// never push moving traffic out (2 more messages, ~14 KB/s at 10 Hz).
pub const MAX_PARKED_PER_PLAYER: usize = 48;
/// B117: a parked car lives this long without a report, so the host can send its parked list round-robin at
/// a low rate instead of every scan.
pub const PARKED_TTL_US: u64 = 5_000_000;
/// Most entities the server keeps from the host at once.
pub const MAX_STORED: usize = 512;
/// B111: most ped outfits kept for the current host (the oldest goes first).
pub const MAX_OUTFITS_STORED: usize = 256;
/// B111: most ped outfits a joiner gets at once (only peds the server still holds).
pub const MAX_OUTFITS_ON_JOIN: usize = 64;
/// A114: most vehicle looks kept per host, and most a player gets when it starts following one. (A street had 141 cars
/// in the first recorded session, and the host says a car's parts once: past 120 a friend never saw them.)
pub const MAX_LOOKS_STORED: usize = 320;
pub const MAX_LOOKS_ON_JOIN: usize = 200;
/// B118: a stored entity whose sample arrived longer ago than this takes any report, even one stamped older by
/// the host's clock (a host that restarted under its old id starts its clock again).
pub const REORDER_WINDOW_US: u64 = 250_000;
/// B119: most AmbientKill events the server passes on from one player per second (a ped dies once; a burst
/// from one grenade stays well under this, a looping client doesn't flood the host's reliable queue).
pub const MAX_KILLS_PER_SEC: u32 = 16;
/// B123: most A119 hits (AmbientKill with how >= 0x80) passed on from one player per second, counted apart from
/// deaths, so a follower spraying a crowd (one hit per ped per 200 ms) can never use up the budget of the death
/// report that follows (sent once).
pub const MAX_HITS_PER_SEC: u32 = 48;
/// A118 (area hosting): a player this near a host gets its world from it; two hosts this near become one.
pub const AREA_JOIN_M: f64 = 100.0;
/// A118: a player farther than this from its host hosts its own area (its copies of the host's NPCs stay
/// with it as its own). Above [`AREA_JOIN_M`], so a player at the edge doesn't switch back and forth.
pub const AREA_LEAVE_M: f64 = 160.0;
/// A118: places are sampled this often for "who came here" when two hosts meet.
pub const TRACK_EVERY_US: u64 = 5_000_000;
/// A118: when two hosts meet, the one that moved this much more in the last 5-10 s follows the other.
pub const AREA_MOVED_MARGIN_M: f64 = 15.0;
/// c93-109 (the tester saw NPCs twice on a joiner): a player that keeps jumping across the area edges (a
/// teleport, a loading screen that puts it back at its spawn, the trainer) was switched between hosting and
/// following 13 times, twice a second at worst; each switch made its game spawn its own NPCs next to the
/// host's copies. A player's source now stays at least this long after a change, unless it is more than
/// [`AREA_FAR_M`] from its host or its host stops hosting.
/// c93-109: a player's source stays at least this long after a change.
pub const AREA_DWELL_US: u64 = 10_000_000;
pub const AREA_FAR_M: f64 = 2.0 * AREA_LEAVE_M;
/// Story Co-op hybrid authority: within JOIN_M of the Story Host, Partner always shares the Host's
/// mission world (and can never steal it via wanted/robbery); past LEAVE_M, Partner hosts their own
/// local Vice City area so roaming and ambient store robberies work during solo missions!
pub const STORY_COOP_FOLLOW_JOIN_M: f64 = 160.0;
pub const STORY_COOP_ROAM_LEAVE_M: f64 = 220.0;
/// A vehicle lent to a follower goes back to the host after this long without a word from them; how far from them it
/// may be, and how many they may have at once.
pub const LOAN_TTL_US: u64 = 600_000;
pub const LOAN_RANGE_M: f64 = 120.0;
pub const MAX_LOANS: usize = 12;
/// P4.7 (0.0.90): how long a player who threatened store staff counts as robbing (as wanted level 1 does).
pub const ROB_HOLD_US: u64 = 180_000_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AmbientStats {
    /// Ambient messages taken from the host, and the entities in them.
    pub reports: u64,
    pub entities_in: u64,
    /// Ambient messages from a player who isn't the host (or with ambient off), dropped.
    pub not_host: u64,
    /// Entities refused: not finite, or the store was full.
    pub bad_entities: u64,
    /// B118: entity samples older (by the host's `time_us`) than the one stored, from a report that arrived late.
    pub stale_entities: u64,
    /// Entities sent out, summed over players.
    pub entities_out: u64,
    pub host_changes: u64,
    /// B111: ped outfits taken from the host, and dropped ones (not from the host, or ambient off).
    pub outfits_in: u64,
    pub outfits_not_host: u64,
    /// B119: AmbientKill events passed on to the host, and dropped ones (no host, from the host, unknown or
    /// non-ped key, bad `how`, over [`MAX_KILLS_PER_SEC`]).
    pub kills_in: u64,
    pub kills_dropped: u64,
}

/// A118: one host's world: what it reported and its peds' outfits. Keys are that host's own.
#[derive(Default)]
struct Area {
    /// (kind, key) -> (server time it arrived, entity, the host's `time_us` of its report, the server time the
    /// host sampled it). A118/A117: the
    /// kind is part of the key. A host's keys are the low 16 bits of its game's entity ids, and peds and
    /// vehicles are numbered separately there: in c93-47 the host had ped 0x0018 and vehicle 0x0018 at once,
    /// and with the key alone one of the two overwrote the other on every report.
    entities: HashMap<(u8, u16), (u64, AmbientEntity, u64, u64)>,
    /// When each entity's last word came in, as a count over all of them (see [`Ambient::heard`]).
    order: HashMap<(u8, u16), u64>,
    /// B111: key -> (order it arrived in, outfit items).
    outfits: BTreeMap<u16, (u64, Vec<[u32; 2]>)>,
    /// A114: vehicle key -> (order it arrived in, the parts fitted to it).
    looks: BTreeMap<u16, (u64, Vec<u32>)>,
}

/// A118: where a player was, for "who moved here and who was here already" when two hosts meet.
#[derive(Clone, Copy)]
struct Track {
    pos: [f64; 3],
    /// The place [`TRACK_EVERY_US`]..2x that ago, and when the newer sample was taken.
    older: [f64; 3],
    newer: [f64; 3],
    newer_us: u64,
}

#[derive(Default)]
pub struct Ambient {
    /// The first host (sticky): the weather authority, and where players without a known place get their world.
    host: u8,
    /// Story Co-op: when set, this player stays permanently pinned as the authoritative world host
    /// (no area hand-over or split worlds during Story Mode missions).
    pinned_host: Option<u8>,
    offers: BTreeSet<u8>,
    /// A118: every known player -> who it gets the ambient world from: itself (it hosts its own area) or a
    /// host near it. Not in the map: nobody (no host in reach and it can't host).
    source: BTreeMap<u8, u8>,
    /// A118: per host, its world.
    areas: BTreeMap<u8, Area>,
    /// A118: every known player's place (None until its first State).
    track: BTreeMap<u8, Option<Track>>,
    /// A116: players with a wanted level above 0, and the level (from their Wanted events).
    wanted: BTreeMap<u8, u8>,
    /// P4.7 (0.0.90): players who asked to take their area over to rob a store (AmbientKill how 4), and when.
    robbing: BTreeMap<u8, u64>,
    /// c93-109: when each player's source last changed, and the server time of the current `place`.
    changed_us: BTreeMap<u8, (u64, u8)>,
    now_us: u64,
    /// A host's vehicles that a follower runs: (host, key) -> (who, when they last said so).
    loans: BTreeMap<(u8, u16), (u8, u64)>,
    last_relay_us: Option<u64>,
    /// Reports about an entity taken in so far: what a player has been sent is told by this, not by the time, which
    /// two reports can share.
    heard: u64,
    outfit_seq: u64,
    /// B119: per player, (start of the current 1 s window, kills passed on in it).
    kill_rate: HashMap<u8, (u64, u32)>,
    /// B123: the same for hits (how >= 0x80), a budget of their own.
    hit_rate: HashMap<u8, (u64, u32)>,
    pub stats: AmbientStats,
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

impl Ambient {
    /// The first host (the weather authority), 0 = nobody.
    pub fn host(&self) -> u8 {
        self.host
    }

    /// Story Co-op: pins a single Story Host as permanent world authority (returns any source changes).
    pub fn set_pinned_host(&mut self, host: Option<u8>) -> Vec<(u8, u8)> {
        self.pinned_host = host;
        self.assign()
    }

    /// A118: who player `id` gets the ambient world from: `id` itself when it hosts its area, 0 = nobody.
    pub fn source_of(&self, id: u8) -> u8 {
        self.source.get(&id).copied().unwrap_or(0)
    }

    /// A118: `id` hosts an area.
    pub fn is_host(&self, id: u8) -> bool {
        id != 0 && self.source_of(id) == id
    }

    /// A118: the players who get their world from host `id` (not `id` itself).
    pub fn dependents(&self, id: u8) -> Vec<u8> {
        self.source.iter().filter(|(p, s)| **s == id && **p != id).map(|(p, _)| *p).collect()
    }

    /// Player `id` offers (or stops offering) to host. Returns (player, its new source) for everyone whose
    /// source changed.
    pub fn offer(&mut self, id: u8, on: bool) -> Vec<(u8, u8)> {
        if on {
            self.offers.insert(id);
        } else {
            self.offers.remove(&id);
        }
        self.track.entry(id).or_insert(None);
        self.assign()
    }

    /// A118: player `id` joined (no place known yet, no offer yet): it follows the first host until its first
    /// State says where it is. Returns (player, its new source) for everyone whose source changed.
    pub fn join(&mut self, id: u8) -> Vec<(u8, u8)> {
        self.track.entry(id).or_insert(None);
        self.assign()
    }

    /// A116: player `id`'s wanted level. A wanted player hosts the area it is in: the police that come for it
    /// exist in its own game, where its player is a real player to them; on any other host that player is a
    /// body the title's wanted system knows nothing about. So a follower that becomes wanted while its host is
    /// not takes the area over (the old host and its other followers follow it), and when two hosts meet the
    /// wanted one stays. Returns (player, its new source) for everyone whose source changed.
    pub fn set_wanted(&mut self, id: u8, level: u8) -> Vec<(u8, u8)> {
        if level == 0 {
            self.wanted.remove(&id);
        } else {
            self.wanted.insert(id, level);
        }
        self.assign()
    }

    /// `id` has a wanted level here.
    pub fn is_wanted(&self, id: u8) -> bool {
        self.wanted.contains_key(&id)
    }

    fn wanted_level(&self, id: u8) -> u8 {
        let robbing = self.robbing.get(&id).is_some_and(|t| self.now_us.saturating_sub(*t) < ROB_HOLD_US);
        self.wanted.get(&id).copied().unwrap_or(0).max(robbing as u8)
    }

    /// When `id` last asked to rob (+1, so a time of 0 counts), or 0: never, or longer than [`ROB_HOLD_US`] ago.
    fn rob_time(&self, id: u8) -> u64 {
        self.robbing.get(&id).filter(|t| self.now_us.saturating_sub(**t) < ROB_HOLD_US).map_or(0, |t| t + 1)
    }

    /// P4.7 (0.0.90): follower `id` threatens store staff (AmbientKill how 4). A store's hold-up runs in the
    /// store's own script, for that game's own player only: on the host the robber is a body, and the staff only
    /// cower (the tester, 2026-12-09: "they just cower and dont behave like theyre being robbed"). So the robber
    /// takes its area over, as a wanted follower does, and its own staff (kept hidden under the copies) come back.
    /// Counts as wanted level 1 for [`ROB_HOLD_US`]. Returns (player, its new source) for everyone whose source
    /// changed; nothing for a host, a player that can't host, or one asked within the last 2 s.
    pub fn rob(&mut self, id: u8, now_us: u64) -> Vec<(u8, u8)> {
        let host = self.source_of(id);
        if id == 0 || host == 0 || host == id || !self.offers.contains(&id) {
            return Vec::new();
        }
        if self.robbing.get(&id).is_some_and(|t| now_us.saturating_sub(*t) < 2_000_000) {
            return Vec::new();
        }
        self.robbing.insert(id, now_us);
        self.now_us = self.now_us.max(now_us);
        self.assign()
    }

    /// Player `id` left. Returns (player, its new source) for everyone whose source changed.
    pub fn remove(&mut self, id: u8) -> Vec<(u8, u8)> {
        self.offers.remove(&id);
        self.wanted.remove(&id);
        self.robbing.remove(&id);
        self.kill_rate.remove(&id);
        self.hit_rate.remove(&id);
        self.track.remove(&id);
        self.assign()
    }

    /// A118: where the players are now (those with a State). Returns (player, its new source) for everyone
    /// whose source changed: a player far from its host starts hosting its own area, hosts that meet become one.
    pub fn place(&mut self, players: &[(u8, [f64; 3])], now_us: u64) -> Vec<(u8, u8)> {
        for (id, pos) in players {
            let t = self.track.entry(*id).or_insert(None);
            match t {
                Some(t) => {
                    t.pos = *pos;
                    if now_us.saturating_sub(t.newer_us) >= TRACK_EVERY_US {
                        t.older = t.newer;
                        t.newer = *pos;
                        t.newer_us = now_us;
                    }
                }
                None => *t = Some(Track { pos: *pos, older: *pos, newer: *pos, newer_us: now_us }),
            }
        }
        self.now_us = now_us;
        self.assign()
    }

    /// c93-109: `id` got its current source less than [`AREA_DWELL_US`] ago (a source handed over since, by a
    /// wanted take-over, doesn't count).
    fn settling(&self, id: u8) -> bool {
        let now = self.source.get(&id).copied();
        self.changed_us.get(&id).is_some_and(|(t, s)| Some(*s) == now && self.now_us.saturating_sub(*t) < AREA_DWELL_US)
    }

    fn pos(&self, id: u8) -> Option<[f64; 3]> {
        self.track.get(&id).copied().flatten().map(|t| t.pos)
    }

    /// How far `id` has come in the last [`TRACK_EVERY_US`]..2x that.
    fn moved(&self, id: u8) -> f64 {
        self.track.get(&id).copied().flatten().map_or(0.0, |t| dist(t.pos, t.older))
    }

    /// A118: who hosts where. Players without a known place behave as before areas: the first to offer hosts,
    /// the rest follow it.
    fn assign(&mut self) -> Vec<(u8, u8)> {
        let before = self.source.clone();
        self.source.retain(|id, _| self.track.contains_key(id));
        // Story Co-op hybrid authority: the Story Host ALWAYS owns its own mission area (never stolen by
        // wanted/robbery), and any Partner within STORY_COOP_FOLLOW_JOIN_M..ROAM_LEAVE_M shares the Host's
        // world. If a Partner wanders past STORY_COOP_ROAM_LEAVE_M (e.g., roaming Vice City / robbing stores
        // while Host runs a solo Jason/Lucia mission), the Partner hosts their own local area so traffic,
        // pedestrians, and store robberies work natively until they return near the Story Host!
        if let Some(pin) = self.pinned_host.filter(|h| self.offers.contains(h) && self.track.contains_key(h)) {
            let pin_pos = self.pos(pin);
            self.source.clear();
            self.source.insert(pin, pin);
            let ids: Vec<u8> = self.track.keys().copied().filter(|&id| id != pin).collect();
            for id in ids {
                let can_host = self.offers.contains(&id);
                let was_following_pin = before.get(&id).copied() == Some(pin);
                let follow_pin = match (pin_pos, self.pos(id)) {
                    (Some(a), Some(b)) if can_host => {
                        let d = dist(a, b);
                        if was_following_pin {
                            d <= STORY_COOP_ROAM_LEAVE_M
                        } else {
                            d <= STORY_COOP_FOLLOW_JOIN_M
                        }
                    }
                    _ => true,
                };
                self.source.insert(id, if follow_pin { pin } else { id });
            }
            let src_ref = &self.source;
            self.areas.retain(|h, _| src_ref.get(h) == Some(h));
            for (&p, &s) in &self.source {
                if p == s {
                    self.areas.entry(p).or_default();
                }
            }
            self.host = pin;
            let mut changed = Vec::new();
            for id in before.keys().chain(self.source.keys()) {
                let now = self.source_of(*id);
                if before.get(id).copied().unwrap_or(0) != now && !changed.contains(&(*id, now)) && self.track.contains_key(id) {
                    changed.push((*id, now));
                }
            }
            for (id, src) in &changed {
                self.changed_us.insert(*id, (self.now_us, *src));
            }
            let track = &self.track;
            self.changed_us.retain(|id, _| track.contains_key(id));
            self.stats.host_changes += changed.len() as u64;
            return changed;
        }
        // Hosts that stopped offering. Players who can't host (never offered: ambient sync is off there, or a
        // bot) are placed anew every time: the nearest host, however far.
        let offers = &self.offers;
        self.source.retain(|id, _| offers.contains(id));
        // A116: a wanted follower of a host that is not wanted takes the area over (the most wanted, then the
        // lowest id); everyone who followed that host follows it, if in reach (checked below).
        let hosts: Vec<u8> = self.source.iter().filter(|(p, s)| p == s).map(|(p, _)| *p).collect();
        // P4.7 (0.0.90): a robbing follower (AmbientKill how 4) takes over a host that is not wanted and did not
        // rob more recently: the newest robber hosts the store.
        for h in hosts {
            let real = |id: u8| self.wanted.get(&id).copied().unwrap_or(0);
            if real(h) != 0 {
                continue;
            }
            let h_rob = self.rob_time(h);
            let next = self
                .source
                .iter()
                .filter(|(p, s)| **s == h && **p != h && self.offers.contains(p) && (real(**p) != 0 || self.rob_time(**p) > h_rob))
                .map(|(p, _)| *p)
                .max_by_key(|p| (real(*p), self.rob_time(*p), std::cmp::Reverse(*p)));
            if let Some(next) = next {
                for s in self.source.values_mut().filter(|s| **s == h) {
                    *s = next;
                }
            }
        }
        // Hosts that met: a wanted one stays; otherwise the one that came here follows the one that was here
        // (the lower id when neither moved much), so the place keeps the NPCs it had.
        loop {
            let hosts: Vec<u8> = self.source.iter().filter(|(p, s)| p == s).map(|(p, _)| *p).collect();
            let mut merged = None;
            'pairs: for (i, a) in hosts.iter().enumerate() {
                for b in &hosts[i + 1..] {
                    let (Some(pa), Some(pb)) = (self.pos(*a), self.pos(*b)) else { continue };
                    if dist(pa, pb) < AREA_JOIN_M {
                        let (wa, wb) = (self.wanted_level(*a) != 0, self.wanted_level(*b) != 0);
                        let loser = if wa != wb {
                            if wa { *b } else { *a }
                        } else if self.moved(*a) > self.moved(*b) + AREA_MOVED_MARGIN_M {
                            *a
                        } else {
                            *b
                        };
                        if self.settling(loser) {
                            continue; // c93-109: it only just became a host; it joins once it has settled
                        }
                        merged = Some((loser, if loser == *a { *b } else { *a }));
                        break 'pairs;
                    }
                }
            }
            let Some((loser, winner)) = merged else { break };
            self.source.insert(loser, winner);
        }
        // Followers: the host still hosts and is still in reach.
        let keep: Vec<(u8, bool)> = self
            .source
            .iter()
            .filter(|(p, s)| p != s)
            .map(|(p, s)| {
                let ok = self.source.get(s) == Some(s)
                    && match (self.pos(*p), self.pos(*s)) {
                        (Some(a), Some(b)) => dist(a, b) <= AREA_LEAVE_M || (self.settling(*p) && dist(a, b) <= AREA_FAR_M),
                        _ => true,
                    };
                (*p, ok)
            })
            .collect();
        for (p, ok) in keep {
            if !ok {
                self.source.remove(&p);
            }
        }
        // The rest: a host in reach, else host an area themselves (those who offered first, lowest id first).
        let ids: Vec<u8> = self.track.keys().copied().collect();
        for can_host in [true, false] {
            for p in ids.iter().filter(|p| self.offers.contains(p) == can_host) {
                if self.source.contains_key(p) {
                    continue;
                }
                let hosts = self.source.iter().filter(|(q, s)| q == s).map(|(q, _)| *q);
                let nearest = match self.pos(*p) {
                    Some(at) => hosts
                        .map(|h| (self.pos(h).map_or(0.0, |b| dist(at, b)), h))
                        .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1))),
                    // No place yet: the first host, as before areas.
                    None => hosts.map(|h| (0.0, h)).min_by_key(|(_, h)| (*h != self.host, *h)),
                };
                match nearest {
                    Some((d, h)) if d < AREA_JOIN_M => {
                        self.source.insert(*p, h);
                    }
                    _ if can_host => {
                        self.source.insert(*p, *p);
                    }
                    Some((_, h)) => {
                        self.source.insert(*p, h);
                    }
                    None => {}
                }
            }
        }
        // Each host has a store; a player that stopped hosting loses its (its keys were its own).
        let source = &self.source;
        self.areas.retain(|h, _| source.get(h) == Some(h));
        for (p, s) in &self.source {
            if p == s {
                self.areas.entry(*p).or_default();
            }
        }
        if !self.is_host(self.host) {
            self.host = self.areas.keys().next().copied().unwrap_or(0);
        }
        let mut changed = Vec::new();
        for id in before.keys().chain(self.source.keys()) {
            let now = self.source_of(*id);
            if before.get(id).copied().unwrap_or(0) != now && !changed.contains(&(*id, now)) && self.track.contains_key(id) {
                changed.push((*id, now));
            }
        }
        for (id, src) in &changed {
            self.changed_us.insert(*id, (self.now_us, *src));
        }
        let track = &self.track;
        self.changed_us.retain(|id, _| track.contains_key(id));
        self.stats.host_changes += changed.len() as u64;
        changed
    }

    /// An Ambient message from player `from` at server time `now_us`, stamped `host_time_us` by its sender.
    /// Only a host's are kept, in its own area. B118: per entity, a sample from a report older than the stored
    /// one (reports cross on the way) is dropped, while the other entities in that report still count.
    pub fn report(&mut self, from: u8, entities: &[AmbientEntity], host_time_us: u64, now_us: u64) -> bool {
        self.report_at(from, entities, host_time_us, now_us, now_us)
    }

    /// [`report`](Self::report) with the server time the host sampled it.
    pub fn report_at(&mut self, from: u8, entities: &[AmbientEntity], host_time_us: u64, sample_us: u64, now_us: u64) -> bool {
        let Some(area) = self.areas.get_mut(&from).filter(|_| from != 0) else {
            self.stats.not_host += 1;
            return false;
        };
        self.stats.reports += 1;
        for e in entities {
            self.stats.entities_in += 1;
            let id = (e.kind as u8, e.key);
            if !e.is_finite() || (area.entities.len() >= MAX_STORED && !area.entities.contains_key(&id)) {
                self.stats.bad_entities += 1;
                continue;
            }
            if let Some((arrived, known, t, _)) = area.entities.get(&id) {
                // Said a second time, as the link loses packets: no news to pass on.
                if host_time_us == *t && known == e {
                    continue;
                }
                if host_time_us < *t && now_us.saturating_sub(*arrived) <= REORDER_WINDOW_US {
                    self.stats.stale_entities += 1;
                    continue;
                }
            }
            area.entities.insert(id, (now_us, *e, host_time_us, sample_us));
            self.heard += 1;
            area.order.insert(id, self.heard);
        }
        true
    }

    /// What follower `from` says of its host's vehicles that it runs (`ambient_flags::LOAN`). Returns the host and what
    /// to pass on to it. The first to say so has it, until they give it back or fall silent for [`LOAN_TTL_US`]. Only
    /// vehicles the host has reported, near that player, and no car a mission is moving.
    pub fn lend(&mut self, from: u8, entities: &[AmbientEntity], now_us: u64) -> Option<(u8, Vec<AmbientEntity>)> {
        let host = self.source_of(from);
        let lent = entities.iter().any(|e| e.flags & ambient_flags::LOAN != 0);
        let (Some(at), Some(area), true) = (self.pos(from), self.areas.get(&host).filter(|_| host != from), lent) else {
            self.stats.not_host += 1;
            return None;
        };
        let mut out = Vec::new();
        for e in entities.iter().take(MAX_LOANS) {
            let id = (host, e.key);
            let mine = match self.loans.get(&id) {
                Some((who, t)) if now_us.saturating_sub(*t) <= LOAN_TTL_US => {
                    if *who != from {
                        continue;
                    }
                    true
                }
                _ => false,
            };
            let known = area.entities.get(&(AmbientKind::Vehicle as u8, e.key)).is_some_and(|(_, h, _, _)| h.flags & ambient_flags::MISSION == 0 || is_parked(h));
            if e.kind != AmbientKind::Vehicle || e.flags & ambient_flags::LOAN == 0 || !e.is_finite() || !(mine || known) || dist(e.pos, at) > LOAN_RANGE_M {
                self.stats.bad_entities += 1;
                continue;
            }
            if e.flags & ambient_flags::GONE != 0 {
                self.loans.remove(&id);
            } else {
                self.loans.insert(id, (from, now_us));
            }
            out.push(AmbientEntity { rot: [f32::from(from), 0.0, e.rot[2], e.rot[3]], ..*e });
        }
        (!out.is_empty()).then_some((host, out))
    }

    /// True once per [`RELAY_EVERY_US`]; also drops entities older than [`ENTITY_TTL_US`] ([`PARKED_TTL_US`]
    /// for parked cars).
    pub fn relay_due(&mut self, now_us: u64) -> bool {
        if self.areas.is_empty() || self.last_relay_us.is_some_and(|t| now_us.saturating_sub(t) < RELAY_EVERY_US) {
            return false;
        }
        self.last_relay_us = Some(now_us);
        let source = &self.source;
        self.loans.retain(|(host, _), (who, t)| now_us.saturating_sub(*t) <= LOAN_TTL_US && source.get(who) == Some(host));
        for area in self.areas.values_mut() {
            area.entities.retain(|_, (t, e, _, _)| now_us.saturating_sub(*t) <= if is_parked(e) { PARKED_TTL_US } else { ENTITY_TTL_US });
            let held = &area.entities;
            area.order.retain(|id, _| held.contains_key(id));
        }
        true
    }

    /// The entities player `id` at `pos` should get from its host: within [`AMBIENT_RADIUS_M`], nearest first,
    /// at most [`MAX_PER_PLAYER`] moving ones, then at most [`MAX_PARKED_PER_PLAYER`] parked cars. Nothing for
    /// a host (it has its own world) or a player without one.
    pub fn near(&mut self, id: u8, pos: [f64; 3]) -> Vec<AmbientEntity> {
        self.around(id, pos, pos).into_iter().map(|(_, _, e)| e).collect()
    }

    /// Reports taken in so far, for the `since` of the next [`Self::relay`].
    pub fn heard(&self) -> u64 {
        self.heard
    }

    /// What player `id` at `pos`, moving at `vel`, has not been sent since [`Self::heard`] was `since` (0:
    /// everything), by the time the host sampled it: each group is one message's `time_us`. The receiver draws it at that moment of the
    /// host's world, so the same thing is never sent twice with a new time.
    pub fn relay(&mut self, id: u8, pos: [f64; 3], vel: [f32; 3], since: u64) -> BTreeMap<u64, Vec<AmbientEntity>> {
        let v = vel.map(f64::from);
        let lead = AHEAD_S.min(AHEAD_MAX_M / dist(v, [0.0; 3]).max(0.1));
        let ahead = [pos[0] + v[0] * lead, pos[1] + v[1] * lead, pos[2]];
        let mut out: BTreeMap<u64, Vec<AmbientEntity>> = BTreeMap::new();
        for (order, sample, e) in self.around(id, pos, ahead) {
            if order > since {
                out.entry(sample).or_default().push(e);
            }
        }
        out
    }

    /// (its place in the order of reports, when it was sampled, entity) within range of either place.
    fn around(&mut self, id: u8, pos: [f64; 3], ahead: [f64; 3]) -> Vec<(u64, u64, AmbientEntity)> {
        let source = self.source_of(id);
        let Some(area) = self.areas.get(&source).filter(|_| source != id) else { return Vec::new() };
        let r2 = AMBIENT_RADIUS_M * AMBIENT_RADIUS_M;
        let mission_r2 = 350.0 * 350.0;
        let is_mission = |e: &AmbientEntity| e.flags & ambient_flags::MISSION != 0;
        let gone = |e: &AmbientEntity| e.flags & ambient_flags::GONE != 0;
        // Who runs a car doesn't hear of it: the host's follows theirs, a moment late.
        let loans = &self.loans;
        let theirs = |e: &AmbientEntity| e.kind == AmbientKind::Vehicle && !gone(e) && loans.get(&(source, e.key)).is_some_and(|(who, _)| *who == id);
        let mut v: Vec<(bool, f64, (u64, u64, AmbientEntity))> = area
            .entities
            .iter()
            .filter(|(_, (_, e, _, _))| !theirs(e))
            .map(|(k, (_, e, _, sample))| {
                let d = dist(e.pos, pos).min(dist(e.pos, ahead));
                (is_mission(e), d * d, (area.order.get(k).copied().unwrap_or(0), *sample, *e))
            })
            // What is gone is told wherever it was last: the receiver may still show it.
            .filter(|(m, d2, (_, _, e))| *d2 <= if *m || gone(e) { mission_r2 } else { r2 })
            .collect();
        // Mission entities always sort first so they are never evicted by civilian traffic.
        v.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then(a.1.total_cmp(&b.1))
                .then(a.2 .2.key.cmp(&b.2 .2.key))
                .then((a.2 .2.kind as u8).cmp(&(b.2 .2.kind as u8)))
        });
        let (parked, moving): (Vec<_>, Vec<_>) = v.into_iter().map(|(_, _, e)| e).partition(|(_, _, e)| is_parked(e));
        let out: Vec<(u64, u64, AmbientEntity)> =
            moving.into_iter().take(MAX_PER_PLAYER).chain(parked.into_iter().take(MAX_PARKED_PER_PLAYER)).collect();
        self.stats.entities_out += out.len() as u64;
        out
    }

    /// Entities held, over all areas.
    pub fn stored(&self) -> usize {
        self.areas.values().map(|a| a.entities.len()).sum()
    }

    /// A118: how many players host an area.
    pub fn hosts(&self) -> usize {
        self.areas.len()
    }

    /// B111: a host's outfit for its ped `key`. Returns true if it's from a host (relay it to its followers).
    pub fn outfit(&mut self, from: u8, key: u16, items: &[[u32; 2]]) -> bool {
        let Some(area) = self.areas.get_mut(&from).filter(|_| from != 0) else {
            self.stats.outfits_not_host += 1;
            return false;
        };
        self.stats.outfits_in += 1;
        self.outfit_seq += 1;
        area.outfits.insert(key, (self.outfit_seq, items.to_vec()));
        if area.outfits.len() > MAX_OUTFITS_STORED {
            if let Some(oldest) = area.outfits.iter().min_by_key(|(_, (n, _))| *n).map(|(k, _)| *k) {
                area.outfits.remove(&oldest);
            }
        }
        true
    }

    /// B111: host `host`'s outfits for a player who starts following it: only of entities still held, newest
    /// first, at most [`MAX_OUTFITS_ON_JOIN`].
    pub fn outfits_for_joiner(&self, host: u8) -> Vec<(u16, Vec<[u32; 2]>)> {
        let Some(area) = self.areas.get(&host) else { return Vec::new() };
        // Held under either kind: the outfit event carries no kind, and a stale one does no harm (the host
        // sends a new ped's outfit again).
        let held = |k: u16| [AmbientKind::Ped, AmbientKind::Vehicle].into_iter().any(|kind| area.entities.contains_key(&(kind as u8, k)));
        let mut v: Vec<_> = area.outfits.iter().filter(|(k, _)| held(**k)).collect();
        v.sort_by_key(|(_, (n, _))| std::cmp::Reverse(*n));
        v.into_iter().take(MAX_OUTFITS_ON_JOIN).map(|(k, (_, items))| (*k, items.clone())).collect()
    }

    /// A114: a host's list of the parts fitted to its vehicle `key`. Returns true if it's from a host (relay it
    /// to its followers); kept for players who follow it later, the oldest going first past
    /// [`MAX_LOOKS_STORED`].
    pub fn look(&mut self, from: u8, key: u16, items: &[u32]) -> bool {
        let Some(area) = self.areas.get_mut(&from).filter(|_| from != 0 && key != 0) else { return false };
        self.outfit_seq += 1;
        area.looks.insert(key, (self.outfit_seq, items.to_vec()));
        if area.looks.len() > MAX_LOOKS_STORED {
            if let Some(oldest) = area.looks.iter().min_by_key(|(_, (n, _))| *n).map(|(k, _)| *k) {
                area.looks.remove(&oldest);
            }
        }
        true
    }

    /// A114: host `host`'s vehicle looks for a player who starts following it: only of vehicles still held,
    /// newest first, at most [`MAX_LOOKS_ON_JOIN`].
    pub fn looks_for_joiner(&self, host: u8) -> Vec<(u16, Vec<u32>)> {
        let Some(area) = self.areas.get(&host) else { return Vec::new() };
        let mut v: Vec<_> = area.looks.iter().filter(|(k, _)| area.entities.contains_key(&(AmbientKind::Vehicle as u8, **k))).collect();
        v.sort_by_key(|(_, (n, _))| std::cmp::Reverse(*n));
        v.into_iter().take(MAX_LOOKS_ON_JOIN).map(|(k, (_, items))| (*k, items.clone())).collect()
    }

    pub fn outfits_stored(&self) -> usize {
        self.areas.values().map(|a| a.outfits.len()).sum()
    }

    /// B119/A110: an AmbientKill from player `from` about its host's ped `key`. Returns the host to pass it to,
    /// or None to drop it: `from` has no host or is one itself, `how` not 1 (died) or 2 (went down), a key the
    /// server doesn't hold as a ped of that host (a kill aimed at the previous host's keys after a handover,
    /// or made up), or more than [`MAX_KILLS_PER_SEC`] deaths/downs (or [`MAX_HITS_PER_SEC`] hits) from that player.
    pub fn kill(&mut self, from: u8, key: u16, how: u8, now_us: u64) -> Option<u8> {
        let host = self.source_of(from);
        let ok = host != 0
            && from != 0
            && from != host
            // 1 died, 2 went down, 3 (0.0.87) threatened at gunpoint; from 0x80 a hit (A119: the low 7 bits are the
            // damage in steps of 2).
            && matches!(how, 1..=3 | 0x80..=0xFF)
            && self.areas.get(&host).is_some_and(|a| a.entities.contains_key(&(AmbientKind::Ped as u8, key)));
        // B123: hits and deaths have separate budgets: a burst of hits must not drop the one death report.
        // 0.0.87: threats (3) come once a second per ped while a gun points at it: on the hits' budget too.
        let (rates, max) = if how >= 0x80 || how == 3 { (&mut self.hit_rate, MAX_HITS_PER_SEC) } else { (&mut self.kill_rate, MAX_KILLS_PER_SEC) };
        let rate = rates.entry(from).or_insert((now_us, 0));
        if now_us.saturating_sub(rate.0) >= 1_000_000 {
            *rate = (now_us, 0);
        }
        if !ok || rate.1 >= max {
            self.stats.kills_dropped += 1;
            return None;
        }
        rate.1 += 1;
        self.stats.kills_in += 1;
        Some(host)
    }
}

fn is_parked(e: &AmbientEntity) -> bool {
    e.flags & ambient_flags::PARKED != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn car(key: u16, x: f64) -> AmbientEntity {
        AmbientEntity { key, model: 1, pos: [x, 0.0, 0.0], rot: [0.0, 0.0, 0.0, 1.0], ..Default::default() }
    }

    fn ped(key: u16, x: f64) -> AmbientEntity {
        AmbientEntity { kind: AmbientKind::Ped, ..car(key, x) }
    }

    #[test]
    fn kills_go_to_the_host_only_for_its_peds() {
        let mut a = Ambient::default();
        assert_eq!(a.kill(2, 7, 1, 0), None, "no host yet");
        a.offer(1, true);
        a.offer(2, true);
        a.report(1, &[ped(7, 0.0), car(8, 5.0)], 0, 0);
        assert_eq!(a.kill(2, 7, 1, 0), Some(1));
        assert_eq!(a.kill(2, 7, 2, 0), Some(1), "went down");
        assert_eq!(a.kill(1, 7, 1, 0), None, "the host doesn't tell itself");
        assert_eq!(a.kill(2, 8, 1, 0), None, "a car isn't killed this way");
        assert_eq!(a.kill(2, 9, 1, 0), None, "key not held");
        assert_eq!(a.kill(2, 7, 0, 0), None, "bad how");
        assert_eq!(a.kill(2, 7, 3, 0), Some(1), "threatened (0.0.87)");
        assert_eq!(a.kill(2, 7, 4, 0), None, "bad how");
        assert_eq!((a.stats.kills_in, a.stats.kills_dropped), (3, 6));
        // Handover: the old host's keys mean nothing to the new one.
        a.remove(1);
        assert_eq!(a.host(), 2);
        a.offer(3, true);
        assert_eq!(a.kill(3, 7, 1, 0), None, "key 7 was the old host's");
    }

    #[test]
    fn a_ped_and_a_vehicle_with_the_same_key_are_both_kept() {
        let mut a = Ambient::default();
        a.offer(1, true);
        a.offer(2, true);
        a.report(1, &[ped(0x18, 1.0), car(0x18, 2.0)], 0, 0);
        a.report(1, &[car(0x18, 3.0)], 1, 100);
        assert_eq!(a.stored(), 2);
        let near = a.near(2, [0.0, 0.0, 0.0]);
        assert_eq!(near.iter().map(|e| (e.kind, e.pos[0])).collect::<Vec<_>>(), vec![(AmbientKind::Ped, 1.0), (AmbientKind::Vehicle, 3.0)]);
        assert_eq!(a.kill(2, 0x18, 1, 0), Some(1), "the ped with that key, not the car");
    }

    #[test]
    fn a_wanted_follower_takes_the_area_over_and_keeps_it() {
        let mut a = Ambient::default();
        a.offer(1, true);
        a.offer(2, true);
        a.join(3);
        a.place(&[(1, HOME), (2, [10.0, 0.0, 0.0]), (3, [20.0, 0.0, 0.0])], 0);
        assert_eq!((a.source_of(1), a.source_of(2), a.source_of(3)), (1, 1, 1));
        // 3 can't host: its wanted level changes nothing.
        assert_eq!(a.set_wanted(3, 2), vec![]);
        // 2 becomes wanted: it hosts, 1 and 3 follow it.
        assert_eq!(a.set_wanted(2, 1), vec![(1, 2), (2, 2), (3, 2)]);
        assert_eq!((a.hosts(), a.host()), (1, 2));
        // No longer wanted: it stays the host (no second swap).
        assert_eq!(a.set_wanted(2, 0), vec![]);
        // Now 1 is wanted and 2 is not: back to 1.
        assert_eq!(a.set_wanted(1, 3), vec![(1, 1), (2, 1), (3, 1)]);
        // Both wanted: no swap.
        assert_eq!(a.set_wanted(2, 5), vec![]);
        // Two hosts meet, one wanted: the wanted one stays although it is the one that moved.
        let mut b = Ambient::default();
        b.offer(1, true);
        b.offer(2, true);
        b.place(&[(1, HOME), (2, FAR)], 0);
        b.set_wanted(2, 2);
        b.place(&[(1, HOME), (2, FAR)], 6_000_000);
        b.place(&[(1, HOME), (2, FAR)], 12_000_000);
        assert_eq!(b.place(&[(1, HOME), (2, [5.0, 0.0, 0.0])], 12_100_000), vec![(1, 2)]);
    }

    /// P4.7 (0.0.90): a follower who threatens store staff takes its area over; a host or a player that can't
    /// host can't; a second ask within 2 s changes nothing; it holds like wanted level 1 for ROB_HOLD_US.
    #[test]
    fn a_robbing_follower_takes_the_area_over() {
        let mut a = Ambient::default();
        a.offer(1, true);
        a.offer(2, true);
        a.join(3);
        a.place(&[(1, HOME), (2, [10.0, 0.0, 0.0]), (3, [20.0, 0.0, 0.0])], 0);
        assert_eq!(a.rob(1, 1_000_000), vec![]);
        assert_eq!(a.rob(3, 1_000_000), vec![]);
        assert_eq!(a.rob(2, 1_000_000), vec![(1, 2), (2, 2), (3, 2)]);
        assert_eq!(a.rob(2, 2_000_000), vec![]);
        // 1 robs back from 2 (now a follower): the area moves to 1 again.
        assert_eq!(a.rob(1, 4_000_000), vec![(1, 1), (2, 1), (3, 1)]);
        // The newest robber hosts: 2 again.
        assert_eq!(a.rob(2, 7_000_000), vec![(1, 2), (2, 2), (3, 2)]);
        // A wanted host keeps the area against a robber.
        assert_eq!(a.set_wanted(2, 2), vec![]);
        assert_eq!(a.rob(1, 10_000_000), vec![]);
        // A wanted follower takes it from a robbing host that is not wanted.
        let mut b = Ambient::default();
        b.offer(1, true);
        b.offer(2, true);
        b.place(&[(1, HOME), (2, [10.0, 0.0, 0.0])], 0);
        assert_eq!(b.rob(2, 1_000_000), vec![(1, 2), (2, 2)]);
        assert_eq!(b.set_wanted(1, 1), vec![(1, 1), (2, 1)]);
    }

    /// B122 review: two wanted followers. The most wanted takes over; when the host's own level ends while
    /// another follower is still wanted, the area moves on to that one (one more hand-over per such change).
    #[test]
    fn wanted_hand_over_goes_to_the_most_wanted_and_moves_on_when_the_host_is_clear() {
        let mut a = Ambient::default();
        for id in 1..=3 {
            a.offer(id, true);
        }
        a.place(&[(1, HOME), (2, [10.0, 0.0, 0.0]), (3, [20.0, 0.0, 0.0])], 0);
        assert_eq!((a.source_of(1), a.source_of(2), a.source_of(3)), (1, 1, 1));
        // Same moment, two wanted followers: the higher level hosts (here 3 over 2).
        a.wanted.insert(2, 1);
        assert_eq!(a.set_wanted(3, 4), vec![(1, 3), (2, 3), (3, 3)]);
        // Tie on level: the lower id. Rebuild from 1 hosting.
        let mut t = Ambient::default();
        for id in 1..=3 {
            t.offer(id, true);
        }
        t.place(&[(1, HOME), (2, [10.0, 0.0, 0.0]), (3, [20.0, 0.0, 0.0])], 0);
        t.wanted.insert(3, 2);
        assert_eq!(t.set_wanted(2, 2), vec![(1, 2), (2, 2), (3, 2)]);
        // 2's level ends while 3 is still wanted: 3 hosts now.
        assert_eq!(t.set_wanted(2, 0), vec![(1, 3), (2, 3), (3, 3)]);
        // 3's ends too: nobody wanted, no further hand-over.
        assert_eq!(t.set_wanted(3, 0), vec![]);
        assert_eq!(t.hosts(), 1);
    }

    /// B122 review: a wanted follower at the edge of its host's area takes it over; a follower on the far side of
    /// the old host is now out of reach of the new one and hosts its own area.
    #[test]
    fn wanted_take_over_at_the_area_edge_splits_off_a_far_follower() {
        let mut a = Ambient::default();
        for id in 1..=3 {
            a.offer(id, true);
        }
        // 2 and 3 join 1's area within 100 m, then walk out to 150 m on opposite sides (still within 160 m).
        a.place(&[(1, HOME), (2, [50.0, 0.0, 0.0]), (3, [-50.0, 0.0, 0.0])], 0);
        a.place(&[(1, HOME), (2, [150.0, 0.0, 0.0]), (3, [-150.0, 0.0, 0.0])], 1_000_000);
        assert_eq!((a.source_of(1), a.source_of(2), a.source_of(3)), (1, 1, 1));
        // 2 becomes wanted: 1 (150 m away) follows it, 3 (300 m away) hosts on its own.
        assert_eq!(a.set_wanted(2, 1), vec![(1, 2), (2, 2), (3, 3)]);
        assert_eq!(a.hosts(), 2);
    }

    /// B122 review: a wanted level does not outlive the player: after leaving and joining again it is clear
    /// until the client says otherwise (the client resends its level every 10 s).
    #[test]
    fn a_wanted_level_is_forgotten_when_the_player_leaves() {
        let mut a = Ambient::default();
        a.offer(1, true);
        a.offer(2, true);
        a.place(&[(1, HOME), (2, [10.0, 0.0, 0.0])], 0);
        assert_eq!(a.set_wanted(2, 3), vec![(1, 2), (2, 2)]);
        assert_eq!(a.remove(2), vec![(1, 1)]);
        a.offer(2, true);
        a.place(&[(1, HOME), (2, [10.0, 0.0, 0.0])], 1_000_000);
        assert_eq!((a.source_of(1), a.source_of(2)), (1, 1), "2 comes back as a follower, not as the wanted host");
    }

    #[test]
    fn vehicle_looks_are_kept_per_host_for_later_followers() {
        let mut a = Ambient::default();
        a.offer(1, true);
        a.offer(2, true);
        assert!(!a.look(2, 5, &[1, 2]), "not a host");
        assert!(!a.look(1, 0, &[1, 2]), "key 0 is a player's own car, not kept");
        a.report(1, &[car(5, 1.0), ped(6, 1.0)], 0, 0);
        assert!(a.look(1, 5, &[10, 11, 12]));
        assert!(a.look(1, 6, &[7]), "taken, but 6 is held as a ped only");
        assert!(a.look(1, 9, &[8]), "taken, but not held");
        assert_eq!(a.looks_for_joiner(1), vec![(5, vec![10, 11, 12])]);
        assert!(a.looks_for_joiner(2).is_empty());
    }

    #[test]
    fn kills_are_rate_limited_per_player() {
        let mut a = Ambient::default();
        a.offer(1, true);
        a.offer(2, true);
        a.offer(3, true);
        let peds: Vec<_> = (0..40).map(|k| ped(k, 0.0)).collect();
        a.report(1, &peds, 0, 0);
        let passed = (0..40).filter(|&k| a.kill(2, k, 1, 500_000).is_some()).count();
        assert_eq!(passed, MAX_KILLS_PER_SEC as usize);
        assert!(a.kill(3, 0, 1, 500_000).is_some(), "another player has its own budget");
        assert!(a.kill(2, 39, 1, 1_600_000).is_some(), "a new second");
        a.remove(2);
        assert_eq!(a.kill_rate.len(), 1, "a leaver's budget goes with it");
    }

    #[test]
    fn a_burst_of_hits_never_drops_the_death_that_follows() {
        let mut a = Ambient::default();
        a.offer(1, true);
        a.offer(2, true);
        let peds: Vec<_> = (0..40).map(|k| ped(k, 0.0)).collect();
        a.report(1, &peds, 0, 0);
        // A follower sprays 40 peds: one hit each, several times within the second.
        let hits = (0..3).flat_map(|_| 0..40u16).filter(|&k| a.kill(2, k, 0x80 | 10, 100_000).is_some()).count();
        assert_eq!(hits, MAX_HITS_PER_SEC as usize, "hits have their own cap");
        // Every one of them dies in the same second: all deaths still reach the host, up to the death cap.
        let deaths = (0..40u16).filter(|&k| a.kill(2, k, 1, 200_000) == Some(1)).count();
        assert_eq!(deaths, MAX_KILLS_PER_SEC as usize);
        assert!(a.kill(2, 0, 2, 300_000).is_none(), "downs share the death budget");
        assert!(a.kill(2, 0, 0x81, 1_200_000).is_some(), "a new second for hits");
        assert!(a.kill(2, 0, 0x7f, 1_200_000).is_none(), "0x03..=0x7f stay refused");
        assert!(a.kill(1, 0, 0x90, 1_200_000).is_none(), "the host doesn't report hits on its own peds");
        a.remove(2);
        assert!(!a.hit_rate.contains_key(&2) && !a.kill_rate.contains_key(&2), "a leaver's budgets go with it");
    }

    const FAR: [f64; 3] = [2000.0, 0.0, 0.0];
    const HOME: [f64; 3] = [0.0, 0.0, 0.0];

    /// c93-109: a joiner jumping back and forth across the area edges (warps, loading screens) is no longer
    /// switched between hosting and following every half second.
    #[test]
    fn jumping_across_the_edges_does_not_flap() {
        let mut a = Ambient::default();
        a.offer(1, true);
        a.offer(3, true);
        a.place(&[(1, HOME), (3, [10.0, 0.0, 0.0])], 0);
        assert_eq!(a.source_of(3), 1);
        // The c93-109 pattern: 310 m (spawn after a loading screen), 6 m (warped back), 164 m, 50 m, 170 m...
        let jumps = [310.0, 6.0, 164.0, 50.0, 170.0, 30.0, 200.0, 6.0];
        let mut changes = 0;
        for (k, d) in jumps.iter().enumerate() {
            changes += a.place(&[(1, HOME), (3, [*d, 0.0, 0.0])], 1_000_000 + k as u64 * 500_000).len();
        }
        assert_eq!(changes, 0, "within the dwell and within {AREA_FAR_M} m: it keeps following");
        // Really far for good: it hosts its own area (at once, dwell or not).
        assert_eq!(a.place(&[(1, HOME), (3, [AREA_FAR_M + 50.0, 0.0, 0.0])], 6_000_000), vec![(3, 3)]);
        // Back near at once: it stays the host of its area for the dwell, then joins.
        assert_eq!(a.place(&[(1, HOME), (3, [20.0, 0.0, 0.0])], 6_500_000), vec![]);
        assert_eq!(a.place(&[(1, HOME), (3, [20.0, 0.0, 0.0])], 6_000_000 + AREA_DWELL_US + 1), vec![(3, 1)]);
    }

    #[test]
    fn a_player_left_behind_hosts_its_area_and_the_one_who_comes_back_follows() {
        let mut a = Ambient::default();
        a.offer(1, true);
        a.offer(2, true);
        assert_eq!(a.place(&[(1, HOME), (2, [10.0, 0.0, 0.0])], 0), vec![], "together: 2 follows 1");
        a.report(1, &[ped(7, 5.0)], 0, 0);
        assert_eq!(a.near(2, [10.0, 0.0, 0.0]).len(), 1);
        // 1 walks off; inside AREA_LEAVE_M nothing changes.
        assert_eq!(a.place(&[(1, [AREA_LEAVE_M + 9.0, 0.0, 0.0]), (2, [10.0, 0.0, 0.0])], 1_000_000), vec![]);
        // Past it, 2 hosts the place it stands in; 1 goes on hosting where it is.
        assert_eq!(a.place(&[(1, FAR), (2, [10.0, 0.0, 0.0])], 2_000_000), vec![(2, 2)]);
        assert!(a.is_host(1) && a.is_host(2) && a.hosts() == 2);
        assert!(a.near(2, [10.0, 0.0, 0.0]).is_empty(), "a host gets no relay");
        assert!(a.report(2, &[ped(40, 12.0)], 0, 2_000_000), "2's reports count now");
        assert_eq!(a.kill(1, 40, 1, 2_000_000), None, "1 doesn't follow 2: its kills don't reach 2's peds");
        // 1 comes back much later (2 has stood still): 1 follows 2, the place keeps 2's NPCs.
        a.place(&[(1, FAR), (2, [10.0, 0.0, 0.0])], 20_000_000);
        a.place(&[(1, FAR), (2, [10.0, 0.0, 0.0])], 26_000_000);
        assert_eq!(a.place(&[(1, [AREA_JOIN_M + 20.0, 0.0, 0.0]), (2, [10.0, 0.0, 0.0])], 27_000_000), vec![], "not near enough yet");
        assert_eq!(a.place(&[(1, [50.0, 0.0, 0.0]), (2, [10.0, 0.0, 0.0])], 28_000_000), vec![(1, 2)]);
        assert_eq!((a.hosts(), a.host()), (1, 2));
        a.report(2, &[ped(40, 12.0)], 1, 28_000_000);
        assert_eq!(a.near(1, [50.0, 0.0, 0.0]).len(), 1, "1 gets 2's world");
        assert_eq!(a.kill(1, 40, 1, 28_000_000), Some(2));
        assert_eq!(a.kill(1, 7, 1, 28_000_000), None, "1's own old key went with its area");
    }

    #[test]
    fn players_who_start_far_apart_each_host_and_the_lower_id_wins_a_tie() {
        let mut a = Ambient::default();
        a.offer(1, true);
        assert_eq!(a.offer(2, true), vec![(2, 1)], "no place yet: follows the first host");
        assert_eq!(a.place(&[(1, HOME), (2, FAR)], 0), vec![(2, 2)], "its first State says it is elsewhere");
        // A third player who can't host (never offered): the nearest host, however far.
        assert_eq!(a.join(3), vec![(3, 1)], "no place yet: the first host");
        assert_eq!(a.place(&[(1, HOME), (2, FAR), (3, [1500.0, 0.0, 0.0])], 100_000), vec![(3, 2)]);
        assert_eq!(a.dependents(2), vec![3]);
        assert_eq!(a.place(&[(1, HOME), (2, FAR), (3, [900.0, 0.0, 0.0])], 200_000), vec![(3, 1)]);
        // Both hosts placed next to each other without either having moved (a teleport): the lower id hosts.
        let mut b = Ambient::default();
        b.offer(1, true);
        b.offer(2, true);
        b.place(&[(1, HOME), (2, FAR)], 0);
        assert!(b.is_host(2));
        b.place(&[(1, HOME), (2, FAR)], 6_000_000);
        b.place(&[(1, HOME), (2, FAR)], 12_000_000);
        // 2 jumps to 1: it moved, 1 didn't.
        assert_eq!(b.place(&[(1, HOME), (2, [5.0, 0.0, 0.0])], 12_100_000), vec![(2, 1)]);
        // A host that leaves hands its followers on: the one left hosts.
        assert_eq!(b.remove(1), vec![(2, 2)]);
    }

    #[test]
    fn host_is_sticky_then_lowest_offer_takes_over() {
        let mut a = Ambient::default();
        assert_eq!(a.host(), 0);
        // No places known: the first to offer hosts, the rest follow it (as before areas).
        assert_eq!(a.offer(3, true), vec![(3, 3)]);
        assert_eq!(a.offer(2, true), vec![(2, 3)], "3 stays host although 2 is lower");
        assert_eq!(a.offer(5, true), vec![(5, 3)]);
        assert_eq!(a.remove(3), vec![(2, 2), (5, 2)], "host left: lowest offer");
        assert_eq!(a.offer(2, false), vec![(2, 5), (5, 5)], "host switched off");
        assert_eq!(a.host(), 5);
        assert_eq!(a.remove(5), vec![(2, 0)], "nobody left");
        assert_eq!((a.host(), a.stats.host_changes), (0, 8));
    }

    #[test]
    fn only_the_host_reports_and_a_new_host_starts_empty() {
        let mut a = Ambient::default();
        a.offer(1, true);
        a.offer(2, true);
        assert!(!a.report(2, &[car(1, 0.0)], 0, 0));
        assert!(a.report(1, &[car(1, 0.0), car(2, 5.0)], 0, 0));
        let mut nan = car(3, 0.0);
        nan.vel[0] = f32::NAN;
        a.report(1, &[nan], 0, 0);
        assert_eq!((a.stored(), a.stats.not_host, a.stats.bad_entities), (2, 1, 1));
        a.remove(1);
        assert_eq!((a.host(), a.stored()), (2, 0));
    }

    #[test]
    fn relays_every_tick_drops_stale_and_picks_the_nearest_in_range() {
        let mut a = Ambient::default();
        a.offer(1, true);
        a.offer(2, true);
        // 50 cars 10 m apart along x, plus one far away.
        let cars: Vec<_> = (0..50).map(|i| car(i, i as f64 * 10.0)).chain([car(999, 5000.0)]).collect();
        a.report(1, &cars, 1_000_000, 1_000_000);
        assert!(a.relay_due(1_000_000));
        assert!(!a.relay_due(1_020_000), "20 ms later: not yet");
        let near = a.near(2, [0.0, 0.0, 0.0]);
        assert_eq!(near.len(), 16, "0..150 m: 16 cars, under the cap");
        assert_eq!(near[0].key, 0);
        let mid = a.near(2, [250.0, 0.0, 0.0]);
        assert_eq!(mid.len(), 31, "100..400 m");
        assert_eq!(mid[0].key, 25, "nearest first");
        // The host keeps reporting only car 0; the rest go stale after 1 s.
        a.report(1, &[car(0, 0.0)], 2_100_000, 2_100_000);
        assert!(a.relay_due(2_200_000));
        assert_eq!(a.stored(), 1);
        // The cap.
        let crowd: Vec<_> = (0..100).map(|i| car(1000 + i, 1.0)).collect();
        a.report(1, &crowd, 2_300_000, 2_300_000);
        assert_eq!(a.near(2, [0.0, 0.0, 0.0]).len(), MAX_PER_PLAYER);
    }

    #[test]
    fn parked_cars_have_their_own_cap_and_live_longer() {
        let mut a = Ambient::default();
        a.offer(1, true);
        a.offer(2, true);
        let parked = |key: u16, x: f64| AmbientEntity { flags: ambient_flags::PARKED, ..car(key, x) };
        // 70 moving cars and 60 parked ones, the parked ones nearer.
        let mut all: Vec<_> = (0..99).map(|i| car(i, 50.0 + i as f64)).collect();
        all.extend((0..60).map(|i| parked(100 + i, i as f64 * 0.5)));
        assert!(all.len() > MAX_PER_PLAYER + MAX_PARKED_PER_PLAYER);
        a.report(1, &all, 1_000_000, 1_000_000);
        assert!(a.relay_due(1_000_000));
        let near = a.near(2, [0.0, 0.0, 0.0]);
        assert_eq!(near.len(), MAX_PER_PLAYER + MAX_PARKED_PER_PLAYER);
        assert_eq!(near.iter().filter(|e| is_parked(e)).count(), MAX_PARKED_PER_PLAYER);
        assert_eq!(near[0].key, 0, "moving traffic first, not pushed out by nearer parked cars");
        assert_eq!(near[MAX_PER_PLAYER].key, 100, "then the nearest parked car");
        // 3 s without a report: traffic is gone, parked cars stay; after 5 s they go too.
        assert!(a.relay_due(4_000_000));
        assert_eq!(a.stored(), 60);
        assert!(a.relay_due(6_100_000));
        assert_eq!(a.stored(), 0);
    }

    #[test]
    fn a_late_older_report_loses_per_entity_but_its_other_entities_count() {
        let mut a = Ambient::default();
        a.offer(1, true);
        a.offer(2, true);
        // Report 2 (host time 2) arrives first, then report 1 (host time 1).
        a.report(1, &[car(1, 20.0)], 2, 1_000_000);
        a.report(1, &[car(1, 10.0), car(2, 50.0)], 1, 1_000_100);
        let x = |a: &mut Ambient, k: u16| a.near(2, [0.0, 0.0, 0.0]).iter().find(|e| e.key == k).map(|e| e.pos[0]);
        assert_eq!(x(&mut a, 1), Some(20.0));
        assert_eq!(x(&mut a, 2), Some(50.0));
        assert_eq!(a.stats.stale_entities, 1);
        // Same host time (one scan split into messages): the later one counts.
        a.report(1, &[car(1, 21.0)], 2, 1_000_200);
        assert_eq!(x(&mut a, 1), Some(21.0));
        // The host restarted its clock: after the reorder window its reports count again.
        a.report(1, &[car(1, 30.0)], 0, 1_000_200 + REORDER_WINDOW_US + 1);
        assert_eq!(x(&mut a, 1), Some(30.0));
    }
}
