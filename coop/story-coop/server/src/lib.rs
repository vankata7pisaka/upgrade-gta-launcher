//! revived-server: UDP relay and session owner (docs/protocol.md "Server rules"). Owner: Agent B (B91).
//!
//! [`Server`] does no I/O and reads no clock: `handle` takes one packet, `tick` runs the 20 Hz
//! relay, and both return the packets to send. `main.rs` wires it to a socket.

pub mod ambient;
pub mod combat;
pub mod config;
pub mod pvp;
pub mod record;
pub mod save_sync;
pub mod stamp;
pub mod story;

/// Oldest 0.0.x client this server accepts (0.0.33: Outfit event; 0.0.35: shooter id in Shot/Hit, B98;
/// 0.0.47: vehicle colours in PlayerState, B102; 0.0.50: aim direction in PlayerState, B117; 0.0.62: VehicleStatus health on the title's 0..1 scale, a 0.0.61
/// client sets every car copy to health 0; 0.0.63: vehicle presets in the ambient rot slots, AmbientCombat, Wanted;
/// 0.0.64: outfit lists end with outfit asset references and NPC copies are dressed from those alone, a wanted
/// player hosts its area: a 0.0.63 client next to 0.0.64 ones would dress and host differently;
/// 0.0.68: AmbientKill carries hits (how >= 0x80), which a host before 0.0.68 would take for a death).
/// Applies once the
/// server itself is at least this version.
pub const MIN_PATCH_0_0: u16 = 69;
/// A123: most world object states kept for joiners (B124: the least recently reported goes first).
pub const MAX_OBJECTS: usize = 2000;
/// A123: object states a joiner (or a restarted client) gets: the newest this many, through its paced backlog (B124).
pub const JOIN_OBJECTS: usize = 300;

use std::collections::hash_map::RandomState;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::hash::{BuildHasher, Hasher};
use std::net::SocketAddr;

use revived_net::proto::{coop_flags, coop_role, mission_flags, password_hash, Event, Header, Message, MAX_AMBIENT_PER_MSG, Packet, PlayerState, RefuseReason, SnapshotEntry, Story, MAX_NAME};
use revived_net::{raw, Connection, BYE_UNKNOWN};

pub use config::Config;

/// Relay rate (docs/protocol.md: Welcome tick rate 20).
pub const TICK_RATE: u8 = 20;
pub const TICK_US: u64 = 1_000_000 / TICK_RATE as u64;
/// A player silent this long is dropped with Leave.
pub const PLAYER_TIMEOUT_US: u64 = 10_000_000;
/// B106: a Hello under a joined player's name, from that player's IP, replaces that player once it has
/// been silent this long (a restarted client); a live player's name stays taken.
pub const TAKEOVER_SILENT_US: u64 = 1_000_000;
/// Clock is sent this often.
pub const CLOCK_EVERY_US: u64 = 30_000_000;
/// Most addresses holding a Challenge at once; the oldest is forgotten past this.
const MAX_PENDING: usize = 64;

/// Bye reasons sent by the server.
pub mod bye {
    pub const SHUTDOWN: u8 = 1;
}

struct Player {
    id: u8,
    name: String,
    addr: SocketAddr,
    conn: Connection,
    /// The salt this player answered, so a resent Hello (lost Welcome) is accepted without a
    /// new Challenge.
    salt: [u8; 16],
    last_heard_us: u64,
    /// Newest state and when it was true, on the server's clock (see [`stamp::StampClock`]).
    state: Option<(u64, PlayerState)>,
    stamps: stamp::StampClock,
    /// [`ambient::Ambient::heard`] when this player last got the host's traffic (0: all of it is due).
    ambient_sent: u64,
    shots: combat::Bucket,
    hits: combat::Bucket,
    /// B102: their last outfit (A77), handed to players who join later.
    outfit: Option<Vec<[u32; 2]>>,
    /// B106: who else was in when this session started. A resent Welcome (the first was lost) lists
    /// these, not today's roster: Join/Leave since then are already queued on the same session, so the
    /// current roster plus those events would announce some players twice.
    roster: Vec<(u8, String)>,
    /// B121: the ambient host's ped outfits and vehicle looks for a player who starts following it (up to
    /// 64 + 200 events of up to ~800 bytes). Fed into `conn` a few at a time (see [`BACKLOG_BYTES_PER_S`]), so
    /// a chat, shot or hit queued after them doesn't wait for all of them. A live outfit or look for the same key drops the pending one.
    backlog: VecDeque<Event>,
    /// When the next of it may go.
    backlog_due_us: u64,
    /// B121: AmbientCombat and Wanted from this player, rate-limited (see `combat`).
    ambient_combat: combat::Bucket,
    wanted: combat::Bucket,
    /// A123: world object states (broken, looted) this player may report.
    objects: combat::Bucket,
    /// Story Co-op: doors and car radio this player may report.
    story: combat::Bucket,
    /// A137: the ReVIved version this player's Hello gave (events newer than it are not sent to it).
    version: [u16; 3],
    /// A137: the PvP state of each player as last sent to this one (id -> (flags, team)).
    pvp_known: BTreeMap<u8, (u8, u8)>,
}

/// A137: the first version that decodes [`Event::PvpState`].
const PVP_STATE_SINCE: [u16; 3] = [0, 0, 79];
/// Story Co-op: first version that decodes `CoopRole`, `MissionState`, `SaveSynced`.
const COOP_EVENTS_SINCE: [u16; 3] = [0, 1, 0];
/// A137: how often PvP states are checked for changes (countdowns end on their own).
const PVP_STATE_EVERY_US: u64 = 500_000;

/// A player's join backlog goes out this fast, while the connection has room for it (`Connection::has_room`). A street's
/// clothes and car parts are 50 to 100 KB. It was four events per round trip: 5 s at 30 ms each way, and nothing at all
/// for as long as four others were on their way, as they always are in a shootout.
pub const BACKLOG_BYTES_PER_S: u64 = 160_000;

/// With up to this many players, what one of them says goes on to the others at once (see [`Server::flush`]). With
/// more, the packets would multiply, and it waits for the tick.
const PASS_ON_PLAYERS: usize = 4;
/// Most states waiting to be passed on (a tick's worth of a full server's, or what a link held back for a while).
const MAX_FRESH_STATES: usize = 64;
/// Entries that fit in a Snapshot, whatever they hold.
const SNAPSHOT_ENTRIES: usize = 7;

/// B121: the backlog event `ev` is about the same thing as `live` (an ambient ped outfit or vehicle look by key).
fn same_subject(ev: &Event, live: &Event) -> bool {
    match (ev, live) {
        (Event::AmbientOutfit { key: a, .. }, Event::AmbientOutfit { key: b, .. }) => a == b,
        (Event::VehicleLook { key: a, .. }, Event::VehicleLook { key: b, .. }) => a == b,
        _ => false,
    }
}

impl Player {
    /// B121: the join backlog, a few events at a time.
    fn feed_backlog(&mut self, now_us: u64) {
        // What wasn't used of the last tick is made up for, not more.
        self.backlog_due_us = self.backlog_due_us.max(now_us.saturating_sub(TICK_US));
        while self.backlog_due_us <= now_us && self.conn.has_room() {
            let Some(ev) = self.backlog.pop_front() else { break };
            self.backlog_due_us += ev.wire_len() as u64 * 1_000_000 / BACKLOG_BYTES_PER_S;
            self.conn.send_event(ev);
        }
    }

    /// B121: a live ambient outfit or look: drop a pending backlog copy for the same key (it is older), then send.
    fn send_live(&mut self, ev: Event) {
        self.backlog.retain(|b| !same_subject(b, &ev));
        self.conn.send_event(ev);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum LogLine {
    Joined { id: u8, name: String, addr: SocketAddr },
    Left { id: u8, name: String, why: &'static str },
    Refused { addr: SocketAddr, reason: RefuseReason, text: String },
    Chat { id: u8, text: String },
    /// A118: player `id` now gets the ambient world from `source` (its own id: it hosts its area; 0: nobody).
    AmbientSource { id: u8, source: u8 },
}

pub struct Server {
    cfg: Config,
    version: [u16; 3],
    players: BTreeMap<u8, Player>,
    by_addr: HashMap<SocketAddr, u8>,
    pending: Vec<(SocketAddr, [u8; 16])>,
    last_clock_us: u64,
    /// Story Co-op: the Story Host's time of day, and when they said it (server time). Theirs is the one everyone has: a
    /// clock of the server's own took the place of the save's on both screens.
    host_clock: Option<(u16, u64)>,
    /// A137: when PvP states were last checked.
    last_pvp_us: u64,
    /// A139: the first time the server saw (its first tick or packet), for the uptime in status answers.
    started_us: u64,
    /// Things worth a log line, drained by the caller.
    pub log: Vec<LogLine>,
    /// Events the server doesn't relay (Enter/ExitVehicle, and anything only the server sends).
    pub dropped_events: u64,
    /// A113: the weather authority's last report (prev type, next type, blend), for relays and joiners.
    pub weather_now: Option<(u32, u32, f32)>,
    /// A123: world objects reported broken / looted: (model, the place's bits) -> (place, state bits, B124: the
    /// report's number, for dropping the oldest and sending joiners the newest).
    pub objects: std::collections::BTreeMap<(u32, [u32; 3]), ([f32; 3], u8, u64)>,
    objects_seq: u64,
    /// States not passed on yet (whose, when it was true), in the order they came, and whether a host has reported
    /// since the last relay.
    fresh_states: Vec<(u8, u64, PlayerState)>,
    fresh_ambient: bool,
    ticks: u64,
    /// Shots and hits relayed or refused (B98).
    pub combat: combat::CombatStats,
    /// B99: ambient sync (host choice, the host's entities, relay).
    pub ambient: ambient::Ambient,
    /// B129: the PvP rule and each player's passive mode (pvp.rs).
    pub pvp: pvp::Pvp,
    /// Story Co-op: id of the Story Host (authoritative for missions, world, and shared save).
    pub story_host_id: Option<u8>,
    /// Story Co-op: who was made Story Host with `/passhost`, and the protagonist the host before them played. Until they
    /// give it back nobody takes it from them by joining.
    passed: Option<(String, u8)>,
    /// Story Co-op: assigned protagonist per player (`coop_role::JASON` / `LUCIA`).
    pub coop_roles: BTreeMap<u8, u8>,
    /// Story Co-op: players currently using Stealth Wingman mode during solo stealth missions.
    pub stealth_players: std::collections::BTreeSet<u8>,
    /// Story Co-op: last mission state broadcast by the Story Host.
    pub mission_state: Option<(u8, u8, f32, f32, String)>,
    /// Story Co-op: the Story Host's markers, objective and cutscene.
    told: story::Told,
    /// Story Co-op: latest shared save revision `(revision, sync_port, title)`.
    pub save_state: Option<(u32, u16, String)>,
}

fn random_u64() -> u64 {
    // RandomState is seeded from the OS RNG; good enough for salts and session ids.
    let mut h = RandomState::new().build_hasher();
    h.write_u64(0);
    h.finish()
}

impl Server {
    /// `version` is this server's ReVIved version; clients must match its first two numbers.
    pub fn new(cfg: Config, version: [u16; 3]) -> Self {
        let rule = cfg.pvp;
        Self {
            cfg,
            version,
            players: BTreeMap::new(),
            by_addr: HashMap::new(),
            pending: Vec::new(),
            last_clock_us: 0,
            host_clock: None,
            last_pvp_us: 0,
            started_us: 0,
            log: Vec::new(),
            dropped_events: 0,
            weather_now: None,
            objects: std::collections::BTreeMap::new(),
            objects_seq: 0,
            fresh_states: Default::default(),
            fresh_ambient: false,
            ticks: 0,
            combat: combat::CombatStats::default(),
            ambient: ambient::Ambient::default(),
            pvp: pvp::Pvp::new(rule),
            story_host_id: None,
            passed: None,
            coop_roles: BTreeMap::new(),
            stealth_players: std::collections::BTreeSet::new(),
            mission_state: None,
            told: Default::default(),
            save_state: None,
        }
    }

    /// Story Co-op: sets initial or updated shared save revision and broadcasts `Event::SaveSynced`.
    pub fn set_save_state(&mut self, revision: u32, sync_port: u16, title: String) {
        self.save_state = Some((revision, sync_port, title.clone()));
        let ev = Event::SaveSynced { revision, sync_port, title };
        for p in self.players.values_mut().filter(|p| p.version >= COOP_EVENTS_SINCE) {
            p.conn.send_event(ev.clone());
        }
    }

    fn coop_flags_for(&self, id: u8) -> u8 {
        let mut f = coop_flags::LOCKED;
        if self.story_host_id == Some(id) {
            f |= coop_flags::STORY_HOST;
        }
        if self.stealth_players.contains(&id) {
            f |= coop_flags::STEALTH_WINGMAN;
        }
        f
    }

    fn resend_coop_state_to(&mut self, id: u8, now_us: u64) {
        if !self.cfg.story_coop {
            return;
        }
        let pairs: Vec<(u8, u8, u8)> = self
            .coop_roles
            .iter()
            .map(|(&pid, &role)| (pid, role, self.coop_flags_for(pid)))
            .collect();
        let clock = self.host_clock_for(id, now_us);
        if let Some(pl) = self.players.get_mut(&id).filter(|p| p.version >= COOP_EVENTS_SINCE) {
            for (pid, role, flags) in pairs {
                pl.conn.send_event(Event::CoopRole { id: pid, role, flags });
            }
            if let Some(minutes) = clock {
                pl.conn.send_event(Event::Clock { minutes });
            }
            if let Some((host_id, flags, wx, wy, title)) = &self.mission_state {
                pl.conn.send_event(Event::MissionState {
                    host_id: *host_id,
                    flags: *flags,
                    waypoint_x: *wx,
                    waypoint_y: *wy,
                    title: title.clone(),
                });
            }
            for what in self.told.all() {
                pl.conn.send_event(Event::Story { id: self.story_host_id.unwrap_or(0), what });
            }
            if let Some((revision, sync_port, title)) = &self.save_state {
                pl.conn.send_event(Event::SaveSynced {
                    revision: *revision,
                    sync_port: *sync_port,
                    title: title.clone(),
                });
            }
        }
    }

    /// How much player `id` belongs to this server's campaign: 2 the host named in the settings, 1 a game on this PC,
    /// 0 somebody else.
    fn at_home(&self, id: u8) -> u8 {
        self.players.get(&id).map_or(0, |p| {
            if self.cfg.roles.role_of(&p.name) == config::perms::Role::Host { 2 } else { u8::from(p.addr.ip().is_loopback()) }
        })
    }

    fn assign_coop_role_on_join(&mut self, id: u8, name: &str, now_us: u64) {
        if !self.cfg.story_coop {
            return;
        }
        // The campaign is on the PC this server runs on. After a restart the friend's game is often back first (it
        // tries by itself, while the host's is still loading): taken for the host, it was given the host's role and
        // mission world, and its saves went over the host's.
        let at_home = self.at_home(id);
        let passed_to_them = self.passed.as_ref().is_some_and(|(n, _)| n.eq_ignore_ascii_case(name));
        let is_host = match self.story_host_id {
            Some(cur) if cur == id => true,
            Some(cur) => self.passed.is_none() && at_home > self.at_home(cur),
            None => at_home > 0 || passed_to_them,
        };
        if is_host && !passed_to_them {
            if let Some((_, before)) = self.passed.take() {
                self.cfg.host_character = before;
            }
        }
        if is_host {
            let old_host = self.story_host_id.replace(id);
            if old_host.is_some_and(|o| o != id) {
                self.mission_state = None;
                self.take_back_story();
            }
            let partner = self.partner_role(self.cfg.host_character);
            for role in self.coop_roles.values_mut() {
                *role = partner;
            }
            self.coop_roles.insert(id, self.cfg.host_character);
            let changed = self.ambient.set_pinned_host(Some(id));
            self.tell_sources(&changed);
        } else {
            let host_role = self.story_host_id.and_then(|h| self.coop_roles.get(&h).copied()).unwrap_or(self.cfg.host_character);
            self.coop_roles.insert(id, self.partner_role(host_role));
        }
        self.broadcast_all_coop_roles();
        let no_host = self.story_host_id.is_none();
        let clock = self.host_clock_for(id, now_us);
        if let Some(pl) = self.players.get_mut(&id).filter(|p| p.version >= COOP_EVENTS_SINCE) {
            if no_host {
                pl.conn.send_event(Event::Chat { id: 0, text: "The Story Host is not in yet.".into() });
            }
            if let Some(minutes) = clock {
                pl.conn.send_event(Event::Clock { minutes });
            }
            if let Some((host_id, flags, wx, wy, title)) = &self.mission_state {
                pl.conn.send_event(Event::MissionState {
                    host_id: *host_id,
                    flags: *flags,
                    waypoint_x: *wx,
                    waypoint_y: *wy,
                    title: title.clone(),
                });
            }
            for what in self.told.all() {
                pl.conn.send_event(Event::Story { id: self.story_host_id.unwrap_or(0), what });
            }
            if let Some((revision, sync_port, title)) = &self.save_state {
                pl.conn.send_event(Event::SaveSynced {
                    revision: *revision,
                    sync_port: *sync_port,
                    title: title.clone(),
                });
            }
        }
    }

    fn broadcast_all_coop_roles(&mut self) {
        let pairs: Vec<(u8, u8, u8)> = self
            .coop_roles
            .iter()
            .map(|(&pid, &role)| (pid, role, self.coop_flags_for(pid)))
            .collect();
        for p in self.players.values_mut().filter(|p| p.version >= COOP_EVENTS_SINCE) {
            for &(pid, role, flags) in &pairs {
                p.conn.send_event(Event::CoopRole { id: pid, role, flags });
            }
        }
    }

    fn in_mission(&self) -> bool {
        self.mission_state.as_ref().is_some_and(|(_, f, ..)| f & mission_flags::ACTIVE != 0)
    }

    /// The protagonist a partner of a `role` player plays: the other one, or with `same_character` the same one.
    fn partner_role(&self, role: u8) -> u8 {
        if self.cfg.same_character {
            role
        } else {
            coop_role::partner(role)
        }
    }

    /// Story Co-op: swaps Jason <-> Lucia roles between connected players. The Story Host's to ask for: it changes who
    /// they play.
    pub fn swap_coop_roles(&mut self, requester: u8) -> String {
        if self.story_host_id != Some(requester) {
            return "Only the Story Host can swap Jason and Lucia.".into();
        }
        if self.in_mission() {
            return "Finish or exit the active mission before using /swap!".into();
        }
        for role in self.coop_roles.values_mut() {
            *role = coop_role::partner(*role);
        }
        self.cfg.host_character = coop_role::partner(self.cfg.host_character);
        self.broadcast_all_coop_roles();
        let summary: Vec<String> = self
            .players
            .values()
            .filter_map(|p| self.coop_roles.get(&p.id).map(|&r| format!("{}={}", p.name, coop_role::name(r))))
            .collect();
        format!("Swapped roles: {}", summary.join(", "))
    }

    /// Story Co-op ("Pass the Torch"): transfers Story Host authority (world + mission + save upload)
    /// to the other connected player while keeping everyone's Jason / Lucia roles intact! Only the Story Host gives it
    /// away: their game saves and uploads first, so the next host goes on from there. Taken by the other player, that
    /// save was lost under theirs.
    pub fn pass_story_host(&mut self, requester: u8) -> String {
        if self.story_host_id != Some(requester) {
            return "Only the Story Host can pass it on (/passhost on their side).".into();
        }
        if self.in_mission() {
            return "Finish or exit the active mission before using /passhost!".into();
        }
        let next = self.players.keys().copied().find(|&pid| pid != requester);
        let Some(new_host) = next else {
            return "Need a connected partner to pass Story Host.".into();
        };
        self.story_host_id = Some(new_host);
        // Given back: as it was to begin with.
        self.passed = match self.players.get(&new_host) {
            Some(p) if self.at_home(new_host) == 0 => Some((p.name.clone(), self.cfg.host_character)),
            _ => None,
        };
        if let Some(&role) = self.coop_roles.get(&new_host) {
            self.cfg.host_character = role;
        }
        self.mission_state = None;
        self.take_back_story();
        let changed = self.ambient.set_pinned_host(Some(new_host));
        self.tell_sources(&changed);
        self.broadcast_all_coop_roles();
        let name = self.players.get(&new_host).map(|p| p.name.as_str()).unwrap_or("Partner");
        let role = self.coop_roles.get(&new_host).copied().unwrap_or(coop_role::NONE);
        format!("Story Host transferred to {name} ({})! Reload shared save if needed.", coop_role::name(role))
    }

    pub fn config(&self) -> &Config {
        &self.cfg
    }

    pub fn player_count(&self) -> usize {
        self.players.len()
    }

    pub fn player_names(&self) -> Vec<(u8, String)> {
        self.players.values().map(|p| (p.id, p.name.clone())).collect()
    }

    /// Story Co-op: IP address of the currently active Story Host (used to authorize HTTP `/save/upload`).
    pub fn story_host_ip(&self) -> Option<std::net::IpAddr> {
        self.story_host_id
            .and_then(|id| self.players.get(&id))
            .map(|p| p.addr.ip())
    }

    /// The connected players' addresses (who may send logs).
    pub fn player_ips(&self) -> Vec<std::net::IpAddr> {
        self.players.values().map(|p| p.addr.ip()).collect()
    }

    /// B107: everyone with a state: (id, name, server time it arrived, newest state), for recording.
    pub fn states(&self) -> Vec<(u8, &str, u64, PlayerState)> {
        self.players.values().filter_map(|p| p.state.map(|(t, s)| (p.id, p.name.as_str(), t, s))).collect()
    }

    /// The Story Host's time of day as it has gone on since they said it, for player `id` if that isn't them.
    fn host_clock_for(&self, id: u8, now_us: u64) -> Option<u16> {
        let (minutes, at) = self.host_clock.filter(|_| self.story_host_id != Some(id))?;
        let gone = now_us.saturating_sub(at) as f64 / 1e6 / self.cfg.seconds_per_minute.max(0.001);
        Some(((u64::from(minutes) + gone as u64) % 1440) as u16)
    }

    /// Game-clock minutes since midnight at server time `now_us`.
    pub fn clock_minutes(&self, now_us: u64) -> u16 {
        let mins = self.cfg.clock_start as f64 + now_us as f64 / 1e6 / self.cfg.seconds_per_minute.max(0.001);
        (mins as u64 % 1440) as u16
    }

    fn refuse(&mut self, from: SocketAddr, reason: RefuseReason, text: String) -> (Packet, SocketAddr) {
        self.log.push(LogLine::Refused { addr: from, reason, text: text.clone() });
        (raw(Message::Refuse { reason, text }), from)
    }

    /// Takes in one packet from `from` at server time `now_us`.
    pub fn handle(&mut self, p: Packet, from: SocketAddr, now_us: u64) -> Vec<(Packet, SocketAddr)> {
        let mut out = Vec::new();
        let session = p.header.session;
        if let Message::Hello { name, password_hash: hash, version, exe_sha256 } = &p.msg {
            self.hello(from, name, hash, *version, exe_sha256, now_us, &mut out);
            return out;
        }
        let known = self.by_addr.get(&from).copied();
        // A router that gives a player's packets another port in mid-session: their session id tells who it is. Not
        // known again, they played on alone for 10 s and then had to start over.
        let moved = |p: &&Player| p.conn.session == session && p.addr.ip() == from.ip();
        let Some(id) = known.or_else(|| self.players.values().find(moved).map(|p| p.id)) else {
            // Not joined: only Hello is answered, and who thinks they are in is told, with a packet smaller than theirs.
            // Left to find out by the silence, they played on alone for 10 s after the server was started again.
            if session != 0 && !matches!(p.msg, Message::Bye { .. }) {
                let header = Header { session, ..p.header };
                out.push((Packet { header, events: Vec::new(), msg: Message::Bye { reason: BYE_UNKNOWN } }, from));
            }
            return out;
        };
        let Some(pl) = self.players.get_mut(&id) else { return out };
        if session != pl.conn.session {
            return out;
        }
        pl.conn.set_now(now_us);
        let Some(r) = pl.conn.receive(p) else { return out };
        pl.last_heard_us = now_us;
        if pl.addr != from && r.newest {
            let old = std::mem::replace(&mut pl.addr, from);
            self.by_addr.remove(&old);
            self.by_addr.insert(from, id);
        }
        match r.msg {
            // Also when a packet sent after it (the traffic's, mostly) got here first.
            // A place that isn't one would count as far from everybody, and split the world in two.
            Message::State { state, .. } if !state.is_finite() => {}
            // Said a second time, as the link loses packets.
            Message::State { client_time_us, state } if pl.stamps.is_last(client_time_us) && pl.state.is_some_and(|(_, s)| s == state) => {}
            Message::State { client_time_us, state } if pl.stamps.is_news(client_time_us, r.newest) => {
                let at = pl.stamps.stamp(client_time_us, now_us);
                pl.state = Some((at, state));
                if self.fresh_states.len() < MAX_FRESH_STATES {
                    self.fresh_states.push((id, at, state));
                }
            }
            Message::Ping { t0 } => {
                let pong = pl.conn.build(Message::Pong { t0, t1: now_us });
                out.push((pong, from));
            }
            Message::Bye { .. } => {
                self.remove(id, "bye", now_us);
                return out;
            }
            Message::Ambient { time_us, entities } => {
                if self.cfg.ambient {
                    let sample_us = pl.stamps.convert(time_us, now_us);
                    if self.ambient.is_host(id) {
                        self.fresh_ambient |= self.ambient.report_at(id, &entities, time_us, sample_us, now_us);
                    } else if let Some((host, entities)) = self.ambient.lend(id, &entities, now_us) {
                        // At once: the host's car has to be hit when the host sees it hit.
                        if let Some(h) = self.players.get_mut(&host) {
                            h.conn.set_now(now_us);
                            for chunk in entities.chunks(MAX_AMBIENT_PER_MSG) {
                                out.push((h.conn.build(Message::Ambient { time_us: sample_us, entities: chunk.to_vec() }), h.addr));
                            }
                        }
                    }
                } else {
                    self.ambient.stats.not_host += 1;
                }
            }
            _ => {}
        }
        for ev in r.events {
            match ev {
                Event::Chat { text, .. } => {
                    // B129: /passive, /pvp, /team are for the server, not the chat.
                    if text.starts_with('/') {
                        let cmd = text.trim().to_ascii_lowercase();
                        if self.cfg.story_coop && matches!(cmd.as_str(), "/swap" | "/roles" | "/passhost" | "/stealth") {
                            let msg = match cmd.as_str() {
                                "/swap" => self.swap_coop_roles(id),
                                "/passhost" => self.pass_story_host(id),
                                "/stealth" => {
                                    let on = if self.stealth_players.contains(&id) {
                                        self.stealth_players.remove(&id);
                                        false
                                    } else {
                                        self.stealth_players.insert(id);
                                        true
                                    };
                                    self.broadcast_all_coop_roles();
                                    let name = self.players.get(&id).map(|p| p.name.as_str()).unwrap_or("Player");
                                    format!("{name} Stealth Wingman {}", if on { "ON" } else { "OFF" })
                                }
                                _ => {
                                    let summary: Vec<String> = self
                                        .players
                                        .values()
                                        .filter_map(|p| {
                                            self.coop_roles.get(&p.id).map(|&r| {
                                                let h = if self.story_host_id == Some(p.id) { " [Host]" } else { "" };
                                                format!("{}={}{h}", p.name, coop_role::name(r))
                                            })
                                        })
                                        .collect();
                                    format!("Story Co-op roles: {}", summary.join(", "))
                                }
                            };
                            self.broadcast(Event::Chat { id: 0, text: msg }, None);
                            continue;
                        }
                        let name = self.players.get(&id).map(|p| p.name.clone()).unwrap_or_default();
                        if let Some(r) = self.pvp.command(&name, &text, now_us) {
                            if let Some(p) = self.players.get_mut(&id) {
                                p.conn.send_event(Event::Chat { id: 0, text: r.to_sender });
                            }
                            if let Some(o) = r.to_others {
                                self.broadcast(Event::Chat { id: 0, text: o }, Some(id));
                            }
                            continue;
                        }
                    }
                    self.log.push(LogLine::Chat { id, text: text.clone() });
                    self.broadcast(Event::Chat { id, text }, Some(id));
                }
                // A77: relayed as is, with the sender's id.
                // B102: and kept for players who join later.
                Event::Outfit { items, .. } => {
                    if let Some(pl) = self.players.get_mut(&id) {
                        pl.outfit = Some(items.clone());
                    }
                    self.broadcast(Event::Outfit { id, items }, Some(id));
                }
                Event::Shot { origin, dir, weapon, .. } => self.shot(id, origin, dir, weapon, now_us),
                Event::Hit { target, damage, .. } => self.hit(id, target, damage, now_us),
                // B99: ignored (host stays 0) while ambient sync is off on this server.
                Event::AmbientOffer { on } if self.cfg.ambient => {
                    let changed = self.ambient.offer(id, on);
                    self.tell_sources(&changed);
                }
                // B111: the host's ped outfits, kept per key and relayed to everyone else.
                Event::AmbientOutfit { key, items } if self.cfg.ambient => {
                    if self.ambient.outfit(id, key, &items) {
                        for to in self.ambient.dependents(id) {
                            if let Some(p) = self.players.get_mut(&to) {
                                p.send_live(Event::AmbientOutfit { key, items: items.clone() });
                            }
                        }
                    }
                }
                // A114: a vehicle's parts. A player's own car (key 0) goes to everyone else under their id;
                // an ambient vehicle (key != 0) only from the ambient host, under id 0.
                Event::VehicleStatus { key, doors_open, doors_broken, tyres, windows, body, engine, .. } => {
                    if key == 0 {
                        self.broadcast(Event::VehicleStatus { id, key, doors_open, doors_broken, tyres, windows, body, engine }, Some(id));
                    } else if self.cfg.ambient && self.ambient.is_host(id) {
                        // A118: an ambient vehicle's key means something only to the players following this host.
                        for to in self.ambient.dependents(id) {
                            if let Some(p) = self.players.get_mut(&to) {
                                p.conn.send_event(Event::VehicleStatus { id: 0, key, doors_open, doors_broken, tyres, windows, body, engine });
                            }
                        }
                    }
                }
                // A114: the parts fitted to a vehicle. A player's own car (key 0) goes to everyone else under
                // their id; a host's ambient vehicle goes to its followers under id 0 and is kept for later ones.
                Event::VehicleLook { key, items, .. } => {
                    if key == 0 {
                        self.broadcast(Event::VehicleLook { id, key, items }, Some(id));
                    } else if self.cfg.ambient && self.ambient.look(id, key, &items) {
                        for to in self.ambient.dependents(id) {
                            if let Some(p) = self.players.get_mut(&to) {
                                p.send_live(Event::VehicleLook { id: 0, key, items: items.clone() });
                            }
                        }
                    }
                }
                // A116: a host's armed ped, to the players following that host.
                Event::AmbientCombat { key, weapon, target, flags, shots } if self.cfg.ambient => {
                    use combat::{AMBIENT_COMBAT_BURST, AMBIENT_COMBAT_RATE};
                    // B121: per host, AMBIENT_COMBAT_RATE on average (see combat.rs).
                    let ok = self.ambient.is_host(id)
                        && self.players.get_mut(&id).is_some_and(|p| p.ambient_combat.take(now_us, AMBIENT_COMBAT_RATE, AMBIENT_COMBAT_BURST));
                    if !ok {
                        self.combat.ambient_combat_dropped += 1;
                    } else {
                        for to in self.ambient.dependents(id) {
                            if let Some(p) = self.players.get_mut(&to) {
                                p.conn.send_event(Event::AmbientCombat { key, weapon, target, flags, shots });
                            }
                        }
                    }
                }
                // A116: a player's wanted level, to everyone else under their id.
                Event::Wanted { level, .. } => {
                    use combat::{WANTED_BURST, WANTED_RATE};
                    // B121: a player's wanted level changes a few times a minute; WANTED_RATE caps a looping client.
                    // That it is over always gets through: it is said once, and dropped it would never end here.
                    let over = level == 0 && self.ambient.is_wanted(id);
                    if self.players.get_mut(&id).is_some_and(|p| p.wanted.take(now_us, WANTED_RATE, WANTED_BURST)) || over {
                        self.broadcast(Event::Wanted { id, level: level.min(6) }, Some(id));
                        // A116: a wanted player hosts its area (see Ambient::set_wanted).
                        if self.cfg.ambient {
                            let changed = self.ambient.set_wanted(id, level.min(6));
                            self.tell_sources(&changed);
                        }
                    } else {
                        self.combat.wanted_dropped += 1;
                    }
                }
                // A123: a world object broke or was looted on a player's game: to everyone else, and kept.
                Event::WorldObject { model, pos, state, .. } => {
                    if pos.iter().all(|c| c.is_finite()) && self.players.get_mut(&id).is_some_and(|p| p.objects.take(now_us, combat::OBJECT_RATE, combat::OBJECT_BURST)) {
                        let key = (model, [pos[0].to_bits(), pos[1].to_bits(), pos[2].to_bits()]);
                        self.objects_seq += 1;
                        let s = self.objects.entry(key).or_insert((pos, 0, 0));
                        s.1 |= state & 3;
                        s.2 = self.objects_seq;
                        // B124: drop the least recently reported (the map's own order is by model hash, so its
                        // first entry could be the one just added).
                        if self.objects.len() > MAX_OBJECTS {
                            if let Some(old) = self.objects.iter().min_by_key(|(_, v)| v.2).map(|(k, _)| *k) {
                                self.objects.remove(&old);
                            }
                        }
                        self.broadcast(Event::WorldObject { id, model, pos, state: state & 3 }, Some(id));
                    } else {
                        self.dropped_events += 1;
                    }
                }
                // A113: the weather. Every client reports its own; only the authority's counts (the ambient
                // host, else the lowest player id) and goes to everyone else.
                Event::WorldWeather { prev, next, blend } => {
                    let host = self.ambient.host();
                    let authority = if host != 0 { host } else { self.players.keys().copied().min().unwrap_or(0) };
                    if id == authority && blend.is_finite() {
                        let blend = blend.clamp(0.0, 1.0);
                        self.weather_now = Some((prev, next, blend));
                        self.broadcast(Event::WorldWeather { prev, next, blend }, Some(id));
                    }
                }
                // A110: a player's copy of the host's ped died there: tell the host (only), who kills the ped.
                // P4.7 (0.0.90): how 4, "I threaten store staff": the sender takes its area over (Ambient::rob);
                // nothing goes to the host.
                Event::AmbientKill { how: 4, .. } if self.cfg.ambient => {
                    let changed = self.ambient.rob(id, now_us);
                    self.tell_sources(&changed);
                }
                Event::AmbientKill { key, how } if self.cfg.ambient => {
                    // B119/B120: only for a ped the sender's host holds, rate-limited per player.
                    if let Some(host) = self.ambient.kill(id, key, how, now_us) {
                        if let Some(h) = self.players.get_mut(&host) {
                            // 0.0.87: "threatened" (3) only to a host that knows it; an older one would kill the ped.
                            if how != 3 || h.version >= [0, 0, 87] {
                                h.conn.send_event(Event::AmbientKill { key, how });
                            }
                        }
                    }
                }
                Event::Clock { minutes } if self.cfg.story_coop && self.story_host_id == Some(id) => {
                    self.host_clock = Some((minutes % 1440, now_us));
                    self.broadcast(Event::Clock { minutes: minutes % 1440 }, Some(id));
                }
                Event::CoopRole { role, flags, .. } if self.cfg.story_coop => {
                    let mut changed = false;
                    // Any player can update their Stealth Wingman flag.
                    let want_stealth = flags & coop_flags::STEALTH_WINGMAN != 0;
                    if want_stealth != self.stealth_players.contains(&id) {
                        if want_stealth {
                            self.stealth_players.insert(id);
                        } else {
                            self.stealth_players.remove(&id);
                        }
                        changed = true;
                    }
                    // Story Host reporting a native character-wheel or mission-script protagonist switch:
                    // follow the Host naturally and flip Partner to the other protagonist!
                    if self.story_host_id == Some(id) && matches!(role, coop_role::JASON | coop_role::LUCIA) {
                        if self.coop_roles.get(&id).copied() != Some(role) {
                            self.coop_roles.insert(id, role);
                            self.cfg.host_character = role;
                            let partner = self.partner_role(role);
                            for (&pid, r) in self.coop_roles.iter_mut() {
                                if pid != id {
                                    *r = partner;
                                }
                            }
                            changed = true;
                        }
                    }
                    if changed {
                        self.broadcast_all_coop_roles();
                    }
                }
                Event::MissionState { flags, waypoint_x, waypoint_y, title, .. } if self.cfg.story_coop => {
                    if self.story_host_id == Some(id) && waypoint_x.is_finite() && waypoint_y.is_finite() {
                        self.mission_state = Some((id, flags, waypoint_x, waypoint_y, title.clone()));
                        let ev = Event::MissionState { host_id: id, flags, waypoint_x, waypoint_y, title };
                        for p in self.players.values_mut().filter(|p| p.id != id && p.version >= COOP_EVENTS_SINCE) {
                            p.conn.send_event(ev.clone());
                        }
                    }
                }
                Event::Story { what, .. } if self.cfg.story_coop && what.is_sane() => {
                    let allowed = if what.from_host_only() {
                        self.story_host_id == Some(id)
                    } else if matches!(what, Story::SkipVote { .. }) {
                        true
                    } else if matches!(&what, Story::CarHit(h) if h.car != id && !self.players.contains_key(&h.car)) {
                        false
                    } else {
                        self.players.get_mut(&id).is_some_and(|p| p.story.take(now_us, combat::STORY_RATE, combat::STORY_BURST))
                    };
                    if allowed {
                        self.told.keep(&what);
                        self.broadcast(Event::Story { id, what }, Some(id));
                    } else {
                        self.dropped_events += 1;
                    }
                }
                _ => self.dropped_events += 1,
            }
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn hello(
        &mut self,
        from: SocketAddr,
        name: &str,
        hash: &[u8; 32],
        version: [u16; 3],
        exe: &[u8; 32],
        now_us: u64,
        out: &mut Vec<(Packet, SocketAddr)>,
    ) {
        // Checks that need no password first, so a wrong build hears why straight away.
        // 0.0.33 added the Outfit event: older clients can't read it, so they're told to update.
        if version[0] == 0 && version[1] == 0 && version[2] < MIN_PATCH_0_0 && self.version == [0, 0, self.version[2]] && self.version[2] >= MIN_PATCH_0_0 {
            let text = format!(
                "this server needs ReVIved 0.0.{MIN_PATCH_0_0} or newer, you have {}.{}.{}: please update",
                version[0], version[1], version[2]
            );
            out.push(self.refuse(from, RefuseReason::WrongVersion, text));
            return;
        }
        if version[0] != self.version[0] || version[1] != self.version[1] {
            let text = format!(
                "server runs ReVIved {}.{}.x, you have {}.{}.{}",
                self.version[0], self.version[1], version[0], version[1], version[2]
            );
            out.push(self.refuse(from, RefuseReason::WrongVersion, text));
            return;
        }
        if let Some(want) = self.cfg.exe_sha256 {
            if *exe != want {
                let text = "your larp.exe differs from the server's (SHA-256)".to_string();
                out.push(self.refuse(from, RefuseReason::WrongBuild, text));
                return;
            }
        }
        let mut joined_salt = [0u8; 16];
        if !self.cfg.password.is_empty() {
            let pending = self.pending.iter().find(|(a, _)| *a == from).map(|(_, s)| *s);
            let salt = pending.or_else(|| self.by_addr.get(&from).map(|id| self.players[id].salt));
            let no_hash = *hash == [0; 32];
            match salt {
                Some(salt) if password_hash(&self.cfg.password, &salt) == *hash => {
                    self.pending.retain(|(a, _)| *a != from);
                    joined_salt = salt;
                }
                // No hash yet and a Challenge is out (it was lost): send the same one again.
                Some(salt) if no_hash && pending.is_some() => {
                    out.push((raw(Message::Challenge { salt }), from));
                    return;
                }
                Some(_) if !no_hash => {
                    self.pending.retain(|(a, _)| *a != from);
                    out.push(self.refuse(from, RefuseReason::Password, "wrong password".into()));
                    return;
                }
                // A new address, or a restarted client at a joined one: new Challenge.
                _ => {
                    let mut salt = [0u8; 16];
                    salt[..8].copy_from_slice(&random_u64().to_le_bytes());
                    salt[8..].copy_from_slice(&random_u64().to_le_bytes());
                    if self.pending.len() >= MAX_PENDING {
                        self.pending.remove(0);
                    }
                    self.pending.push((from, salt));
                    out.push((raw(Message::Challenge { salt }), from));
                    return;
                }
            }
        }

        let name = clean_name(name);
        // Hello from an address already in. If we've heard nothing from it since Welcome, the
        // Welcome was lost: send it again on the same connection. Otherwise the client restarted
        // (or a late copy of its Hello arrived): start a new session, so both ends begin fresh.
        if let Some(&id) = self.by_addr.get(&from) {
            if self.players[&id].name == name || name.is_empty() {
                if self.players[&id].conn.heard_from_peer() {
                    let session = self.new_session();
                    let mut conn = Connection::new(session);
                    self.queue_world(&mut conn, now_us);
                    let mut backlog = self.queue_outfits(&mut conn, id);
                    // B124: a restarted game is a fresh world: its broken and looted objects again.
                    self.prepend_objects(&mut backlog);
                    let roster = self.roster_for(id);
                    let pl = self.players.get_mut(&id).unwrap();
                    pl.conn = conn;
                    pl.roster = roster;
                    pl.backlog = backlog;
                    pl.ambient_sent = 0;
                    pl.pvp_known.clear();
                    pl.version = version;
                    self.resend_coop_state_to(id, now_us);
                    // It says so again within 10 s if it still has one; that it is over it may have said to nobody.
                    let changed = self.ambient.set_wanted(id, 0);
                    self.tell_sources(&changed);
                }
                let pl = self.players.get_mut(&id).unwrap();
                pl.salt = joined_salt;
                pl.last_heard_us = now_us;
                out.push(self.welcome(id, now_us));
                return;
            }
            self.remove(id, "rejoined under a new name", now_us);
        }
        // B106: a client that crashed (larp killed, no Bye) and restarted comes back from a new port under
        // the same name while its old self is still waiting out PLAYER_TIMEOUT_US. Same IP and the old one
        // silent for TAKEOVER_SILENT_US: that's the same player, so the new Hello replaces the old one
        // instead of hearing NameTaken (or Full) for up to 10 s.
        if !name.is_empty() {
            let stale = self.players.values().find(|p| {
                p.name.eq_ignore_ascii_case(&name)
                    && p.addr.ip() == from.ip()
                    && now_us.saturating_sub(p.last_heard_us) >= TAKEOVER_SILENT_US
            });
            if let Some(id) = stale.map(|p| p.id) {
                self.remove(id, "restarted (same name, same IP)", now_us);
            }
        }
        if self.players.len() >= self.cfg.max_players as usize {
            let text = format!("server is full ({} players)", self.cfg.max_players);
            out.push(self.refuse(from, RefuseReason::Full, text));
            return;
        }
        let Some(id) = (1..=u8::MAX).find(|i| !self.players.contains_key(i)) else { return };
        let name = if name.is_empty() { format!("player{id}") } else { name };
        if self.players.values().any(|p| p.name.eq_ignore_ascii_case(&name)) {
            out.push(self.refuse(from, RefuseReason::NameTaken, format!("the name {name:?} is taken")));
            return;
        }
        let session = self.new_session();
        let mut conn = Connection::new(session);
        // What a new player should know, reliably: motd, clock, weather.
        if !self.cfg.motd.is_empty() {
            conn.send_event(Event::Chat { id: 0, text: self.cfg.motd.clone() });
        }
        self.queue_world(&mut conn, now_us);
        // A118: known to ambient sync from now on (it follows the first host until its first State says where
        // it is); queue_outfits tells it.
        if self.cfg.ambient {
            for (p, source) in self.ambient.join(id) {
                self.log.push(LogLine::AmbientSource { id: p, source });
            }
        }
        let mut backlog = self.queue_outfits(&mut conn, id);
        self.prepend_objects(&mut backlog);
        self.broadcast(Event::Join { id, name: name.clone() }, None);
        let roster = self.roster_for(id);
        self.players.insert(id, Player { id, name: name.clone(), addr: from, conn, salt: joined_salt, last_heard_us: now_us, state: None, stamps: Default::default(), ambient_sent: 0, shots: combat::Bucket::new(combat::SHOT_BURST), hits: combat::Bucket::new(combat::HIT_BURST), outfit: None, roster, backlog, backlog_due_us: 0, ambient_combat: combat::Bucket::new(combat::AMBIENT_COMBAT_BURST), wanted: combat::Bucket::new(combat::WANTED_BURST), objects: combat::Bucket::new(combat::OBJECT_BURST), story: combat::Bucket::new(combat::STORY_BURST), version, pvp_known: BTreeMap::new() });
        self.by_addr.insert(from, id);
        self.pvp.join(&name, now_us);
        self.log.push(LogLine::Joined { id, name: name.clone(), addr: from });
        out.push(self.welcome(id, now_us));
        self.assign_coop_role_on_join(id, &name, now_us);
    }

    /// The time of day and the weather, for a new or restarted session.
    fn queue_world(&self, conn: &mut Connection, now_us: u64) {
        // (In story co-op it is the Story Host's, sent once their role is known.)
        if !self.cfg.story_coop {
            conn.send_event(Event::Clock { minutes: self.clock_minutes(now_us) });
        }
        if self.cfg.weather != 0 {
            conn.send_event(Event::Weather { hash: self.cfg.weather, blend: 1.0 });
        }
        if let Some((prev, next, blend)) = self.weather_now {
            conn.send_event(Event::WorldWeather { prev, next, blend });
        }
    }

    /// B102: the outfits everyone else has sent so far, queued (reliable) on a new or restarted
    /// session of player `id`, so they don't wait for the next 10 s resend. B111: then the ambient host
    /// (restarted sessions too) and, if `id` isn't it, the host's ped outfits for peds still held.
    /// B121: returns the host's outfits and looks as the player's backlog instead of queuing them.
    fn queue_outfits(&self, conn: &mut Connection, id: u8) -> VecDeque<Event> {
        let mut backlog = VecDeque::new();
        for p in self.players.values().filter(|p| p.id != id) {
            if let Some(items) = &p.outfit {
                conn.send_event(Event::Outfit { id: p.id, items: items.clone() });
            }
        }
        let host = self.ambient.source_of(id);
        if host != 0 {
            conn.send_event(Event::AmbientHost { id: host });
            if host != id {
                for (key, items) in self.ambient.outfits_for_joiner(host) {
                    backlog.push_back(Event::AmbientOutfit { key, items });
                }
                for (key, items) in self.ambient.looks_for_joiner(host) {
                    backlog.push_back(Event::VehicleLook { id: 0, key, items });
                }
            }
        }
        backlog
    }

    /// A123/B124: what was broken or looted before a player came (the newest [`JOIN_OBJECTS`], oldest first),
    /// ahead of its backlog. Sent through the paced backlog, not straight into the connection: WorldObject is
    /// an urgent event (it jumps queued bulk), so 300 of them queued at once would hold up every other player's
    /// outfit, chat, shot and hit to this player until they drained.
    fn prepend_objects(&self, backlog: &mut VecDeque<Event>) {
        let mut newest: Vec<_> = self.objects.iter().collect();
        newest.sort_by_key(|(_, v)| std::cmp::Reverse(v.2));
        for ((model, _), (pos, state, _)) in newest.into_iter().take(JOIN_OBJECTS) {
            backlog.push_front(Event::WorldObject { id: 0, model: *model, pos: *pos, state: *state });
        }
    }

    /// A118: tell each player in `changed` (player, its new ambient source) who it gets the world from now
    /// (its own id: it hosts its area), with that host's ped outfits when it starts following one.
    fn tell_sources(&mut self, changed: &[(u8, u8)]) {
        for (id, source) in changed {
            let following = *source != 0 && source != id;
            let outfits = if following { self.ambient.outfits_for_joiner(*source) } else { Vec::new() };
            let looks = if following { self.ambient.looks_for_joiner(*source) } else { Vec::new() };
            if let Some(p) = self.players.get_mut(id) {
                p.conn.send_event(Event::AmbientHost { id: *source });
                // All of the new host's world, not what it says from now on: parked cars are said in turns.
                p.ambient_sent = 0;
                // B121: a new source makes the old one's keys meaningless, pending ones too. B124: object
                // states name their object by model and place, so they stay.
                p.backlog.retain(|e| matches!(e, Event::WorldObject { .. }));
                p.backlog.extend(outfits.into_iter().map(|(key, items)| Event::AmbientOutfit { key, items }));
                p.backlog.extend(looks.into_iter().map(|(key, items)| Event::VehicleLook { id: 0, key, items }));
            }
            self.log.push(LogLine::AmbientSource { id: *id, source: *source });
        }
    }

    fn new_session(&self) -> u32 {
        loop {
            let s = random_u64() as u32;
            if s != 0 && self.players.values().all(|p| p.conn.session != s) {
                return s;
            }
        }
    }

    fn roster_for(&self, id: u8) -> Vec<(u8, String)> {
        self.players.values().filter(|p| p.id != id).map(|p| (p.id, p.name.clone())).collect()
    }

    fn welcome(&mut self, id: u8, now_us: u64) -> (Packet, SocketAddr) {
        let pl = self.players.get_mut(&id).unwrap();
        let players = pl.roster.clone();
        let p = pl.conn.build(Message::Welcome { player_id: id, tick_rate: TICK_RATE, server_time_us: now_us, players });
        (p, pl.addr)
    }

    /// Queues a reliable event for every player but `except`.
    fn pos(&self, id: u8) -> Option<[f64; 3]> {
        self.players.get(&id)?.state.map(|(_, s)| s.pos)
    }

    /// B98: relay a shot to the players in range (see `combat`).
    fn shot(&mut self, id: u8, origin: [f64; 3], dir: [f32; 3], weapon: u32, now_us: u64) {
        use combat::*;
        let near_shooter = self.pos(id).is_none_or(|p| dist(p, origin) <= SHOT_ORIGIN_SLACK_M);
        let ok = shot_ok(origin, dir)
            && near_shooter
            && self.players.get_mut(&id).is_some_and(|p| p.shots.take(now_us, SHOT_RATE, SHOT_BURST));
        if !ok {
            self.combat.shots_dropped += 1;
            return;
        }
        self.combat.shots_relayed += 1;
        let ev = Event::Shot { id, origin, dir, weapon };
        for p in self.players.values_mut().filter(|p| p.id != id) {
            if p.state.is_none_or(|(_, s)| dist(s.pos, origin) <= SHOT_RANGE_M) {
                p.conn.send_event(ev.clone());
            }
        }
    }

    /// B98: deliver a shooter-reported hit to its target only (see `combat`).
    fn hit(&mut self, id: u8, target: u8, damage: u16, now_us: u64) {
        use combat::*;
        let in_range = match (self.pos(id), self.pos(target)) {
            (Some(a), Some(b)) => dist(a, b) <= HIT_RANGE_M,
            _ => true,
        };
        let ok = target != id
            && self.players.contains_key(&target)
            && in_range
            && self.players.get_mut(&id).is_some_and(|p| p.hits.take(now_us, HIT_RATE, HIT_BURST));
        if !ok {
            self.combat.hits_dropped += 1;
            return;
        }
        // B129: both players must be PvP-active (rule, passive mode, teams).
        let (shooter, victim) = (self.players[&id].name.clone(), self.players[&target].name.clone());
        if self.pvp.may_damage(&shooter, &victim, now_us).is_err() {
            self.combat.hits_dropped += 1;
            return;
        }
        self.pvp.hurt_someone(&shooter, now_us);
        if damage > DAMAGE_CAP {
            self.combat.damage_capped += 1;
        }
        self.combat.hits_delivered += 1;
        if let Some(t) = self.players.get_mut(&target) {
            t.conn.send_event(Event::Hit { id, target, damage: damage.min(DAMAGE_CAP) });
        }
    }

    /// A137: every player's PvP state, to each player (0.0.79+) that doesn't have it yet or has an older one.
    fn send_pvp_states(&mut self, now_us: u64) {
        let names: Vec<(u8, String)> = self.players.values().map(|p| (p.id, p.name.clone())).collect();
        let states: Vec<(u8, (u8, u8))> = names.iter().map(|(id, name)| (*id, self.pvp.flags(name, now_us))).collect();
        for p in self.players.values_mut().filter(|p| p.version >= PVP_STATE_SINCE) {
            p.pvp_known.retain(|id, _| states.iter().any(|(s, _)| s == id));
            for &(id, st) in &states {
                if p.pvp_known.get(&id) != Some(&st) {
                    p.pvp_known.insert(id, st);
                    p.conn.send_event(Event::PvpState { id, flags: st.0, team: st.1 });
                }
            }
        }
    }

    /// Whoever told the story is the Story Host no more: their markers, objective and cutscene go.
    fn take_back_story(&mut self) {
        for what in self.told.take_back() {
            self.broadcast(Event::Story { id: 0, what }, None);
        }
    }

    fn broadcast(&mut self, ev: Event, except: Option<u8>) {
        for p in self.players.values_mut().filter(|p| Some(p.id) != except) {
            p.conn.send_event(ev.clone());
        }
    }

    fn remove(&mut self, id: u8, why: &'static str, now_us: u64) {
        if let Some(p) = self.players.remove(&id) {
            self.by_addr.remove(&p.addr);
            // Passed on after the word that they left, it made them a new body.
            self.fresh_states.retain(|(who, _, _)| *who != id);
            self.pvp.leave(&p.name, now_us);
            self.log.push(LogLine::Left { id, name: p.name, why });
            self.broadcast(Event::Leave { id }, None);
            self.coop_roles.remove(&id);
            self.stealth_players.remove(&id);
            if self.story_host_id == Some(id) {
                self.story_host_id = None;
                self.mission_state = None;
                self.take_back_story();
                let changed = self.ambient.set_pinned_host(None);
                self.tell_sources(&changed);
            }
            let changed = self.ambient.remove(id);
            self.tell_sources(&changed);
        }
    }

    /// The 20 Hz relay: drops silent players, sends Clock every 30 s, and one or more Snapshots to every
    /// player with the newest state of everyone else.
    /// A139: what a status query is answered with (the launcher's server list).
    pub fn info(&mut self, now_us: u64) -> revived_net::proto::info::ServerInfo {
        if self.started_us == 0 {
            self.started_us = now_us;
        }
        let rule = match self.pvp.rule {
            pvp::Rule::Off => 0,
            pvp::Rule::OptIn => 1,
            pvp::Rule::On => 2,
            pvp::Rule::Teams => 3,
        };
        revived_net::proto::info::ServerInfo {
            name: if self.cfg.name.is_empty() { "ReVIvedMP server".into() } else { self.cfg.name.clone() },
            description: self.cfg.description.clone(),
            tags: self.cfg.tags.clone(),
            players: self.players.len().min(255) as u8,
            max_players: self.cfg.max_players,
            uptime_s: (now_us.saturating_sub(self.started_us) / 1_000_000).min(u32::MAX as u64) as u32,
            version: self.version,
            lobby: self.cfg.lobby,
            password: !self.cfg.password.is_empty(),
            pvp: rule,
            ambient: self.cfg.ambient,
            player_names: self.players.values().map(|p| p.name.clone()).collect(),
        }
    }

    pub fn tick(&mut self, now_us: u64) -> Vec<(Packet, SocketAddr)> {
        if self.started_us == 0 {
            self.started_us = now_us;
        }
        let silent: Vec<u8> = self
            .players
            .values()
            .filter(|p| now_us.saturating_sub(p.last_heard_us) > PLAYER_TIMEOUT_US)
            .map(|p| p.id)
            .collect();
        for id in silent {
            self.remove(id, "timed out", now_us);
        }
        if now_us.saturating_sub(self.last_pvp_us) >= PVP_STATE_EVERY_US {
            self.last_pvp_us = now_us;
            self.send_pvp_states(now_us);
        }
        if !self.cfg.story_coop && now_us.saturating_sub(self.last_clock_us) >= CLOCK_EVERY_US {
            self.last_clock_us = now_us;
            let minutes = self.clock_minutes(now_us);
            self.broadcast(Event::Clock { minutes }, None);
        }
        let states: Vec<(u8, u64, PlayerState)> =
            self.players.values().filter_map(|p| p.state.map(|(t, s)| (p.id, t, s))).collect();
        let mut out = Vec::with_capacity(self.players.len());
        self.players.values_mut().for_each(|p| p.conn.set_now(now_us));
        // A118: who hosts where follows the players' places.
        if self.cfg.ambient {
            let places: Vec<(u8, [f64; 3])> = states.iter().map(|(id, _, s)| (*id, s.pos)).collect();
            let changed = self.ambient.place(&places, now_us);
            self.tell_sources(&changed);
        }
        if self.cfg.ambient && self.ambient.relay_due(now_us) {
            self.relay_ambient(&mut out);
        }
        // The newest states, also the ones `flush` has passed on already: a lost one is made good here, and the
        // receiver knows them by their time.
        // Those only every other tick: the player's next state is mostly there sooner.
        let waiting = std::mem::take(&mut self.fresh_states);
        self.ticks += 1;
        let again = self.ticks % 2 == 0;
        let due: Vec<_> = states.iter().filter(|(id, _, _)| again || waiting.iter().any(|(w, _, _)| w == id)).collect();
        for p in self.players.values_mut() {
            p.feed_backlog(now_us);
            let players: Vec<_> = due.iter().filter(|(id, _, _)| *id != p.id).map(|(id, t, s)| entry(*id, *t, *s, now_us)).collect();
            // Seven entries always fit, even with vehicle state. Preserve a heartbeat
            // when no peer has published state yet.
            if players.is_empty() {
                if states.iter().all(|(id, _, _)| *id == p.id) {
                    out.push((p.conn.build(Message::Snapshot { server_time_us: now_us, players }), p.addr));
                }
            } else {
                for batch in players.chunks(SNAPSHOT_ENTRIES) {
                    let msg = Message::Snapshot { server_time_us: now_us, players: batch.to_vec() };
                    out.push((p.conn.build(msg), p.addr));
                }
            }
            // Reliable events still waiting (e.g. a 515-byte Outfit that doesn't fit beside a full
            // in-vehicle batch): give them a packet of their own (B100).
            if p.conn.events_due() {
                out.push((p.conn.build(Message::Events), p.addr));
            }
        }
        out
    }

    /// What has just come in, passed on at once instead of at the next tick: call it after the waiting packets have
    /// been taken in. Waiting for the tick made everything up to 50 ms later, by a different time for each update, and
    /// when two states of a player came between two ticks the first was never sent.
    pub fn flush(&mut self, now_us: u64) -> Vec<(Packet, SocketAddr)> {
        let mut out = Vec::new();
        if self.players.len() > PASS_ON_PLAYERS {
            return out;
        }
        self.players.values_mut().for_each(|p| p.conn.set_now(now_us));
        // All of them, not each player's newest: after a moment in which the link held everything back, the ones before
        // it are the way that player went, and the others are still to be shown it.
        let fresh = std::mem::take(&mut self.fresh_states);
        for p in self.players.values_mut() {
            let players: Vec<_> = fresh.iter().filter(|(id, _, _)| *id != p.id).map(|(id, t, s)| entry(*id, *t, *s, now_us)).collect();
            for batch in players.chunks(SNAPSHOT_ENTRIES) {
                let msg = Message::Snapshot { server_time_us: now_us, players: batch.to_vec() };
                p.conn.say_twice(&msg);
                out.push((p.conn.build(msg), p.addr));
            }
        }
        if std::mem::take(&mut self.fresh_ambient) {
            self.relay_ambient(&mut out);
        }
        for p in self.players.values_mut().filter(|p| p.conn.heard_from_peer()) {
            p.feed_backlog(now_us);
            while let Some(again) = p.conn.build_again() {
                out.push((again, p.addr));
            }
            if p.conn.events_unsent() || p.conn.ack_due() {
                out.push((p.conn.build(Message::Events), p.addr));
            }
        }
        out
    }

    /// The hosts' entities near each other player that the player has not been sent yet.
    fn relay_ambient(&mut self, out: &mut Vec<(Packet, SocketAddr)>) {
        for p in self.players.values_mut() {
            let Some((_, s)) = p.state else { continue };
            let since = std::mem::replace(&mut p.ambient_sent, self.ambient.heard());
            for (time_us, entities) in self.ambient.relay(p.id, s.pos, s.vel, since) {
                for chunk in entities.chunks(MAX_AMBIENT_PER_MSG) {
                    let msg = Message::Ambient { time_us, entities: chunk.to_vec() };
                    p.conn.say_twice(&msg);
                    out.push((p.conn.build(msg), p.addr));
                }
            }
        }
    }

    /// Bye to everyone, for a clean shutdown.
    pub fn shutdown(&mut self) -> Vec<(Packet, SocketAddr)> {
        let out = self.players.values_mut().map(|p| (p.conn.build(Message::Bye { reason: bye::SHUTDOWN }), p.addr)).collect();
        self.players.clear();
        self.by_addr.clear();
        out
    }
}

/// Player `id`'s state from server time `t`, as it goes out at `now_us`.
fn entry(id: u8, t: u64, state: PlayerState, now_us: u64) -> SnapshotEntry {
    SnapshotEntry { id, age_us: now_us.saturating_sub(t).min(u64::from(u32::MAX)) as u32, state }
}

/// Trims, drops control characters and cuts to `MAX_NAME` bytes on a char boundary.
fn clean_name(name: &str) -> String {
    let mut s: String = name.trim().chars().filter(|c| !c.is_control()).collect();
    while s.len() > MAX_NAME {
        s.pop();
    }
    s
}
