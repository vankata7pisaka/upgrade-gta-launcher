//! The tick side of the client (A71 overflow for B92): everything that happens once a frame,
//! against any `GameApi` (the real game or `MockGame`). No I/O: it takes messages from the net
//! thread, returns messages for it, and keeps what the overlay (A67) and the status file need.
//!
//! M1 (ghosts) only reads the game: local state goes out at 20 Hz, remote players are
//! interpolated (revived-net `InterpBuffer`) and projected with the game camera. Puppets (M2) will
//! call `puppet_*` from here.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use revived_net::proto::{ambient_flags, coop_flags, coop_role, AmbientEntity, Event, PlayerState, RefuseReason, Story};
use revived_net::{InterpBuffer, LinkDelay, SampleKind, AHEAD_DRIVING_US};

use crate::game::{Camera, GameApi, PuppetId};

/// A failed `puppet_create` is retried this often per player.
pub const PUPPET_RETRY_US: u64 = 1_000_000;

/// Local state goes out this often (the server passes it on as it comes): every second tick of 60. How late the
/// other player is drawn is this plus the way here.
pub const SEND_EVERY_US: u64 = 33_333;
/// From a game that tells its frames, every one goes out that comes at least this long after the last one sent: all of
/// them up to 50 a second, every other one at 60.
pub const MIN_FRAME_GAP_US: u64 = 20_000;
/// The most a regular send goes out early (see [`Session::due`]).
const MAX_EARLY_US: u64 = 17_000;
/// What a player did is shown when their body gets there (see [`Session::shown_at`]), at most this much later.
const MAX_HOLD_US: u64 = 400_000;

/// Net thread → tick.
#[derive(Clone, Debug, PartialEq)]
pub enum FromNet {
    Joined { player_id: u8, players: Vec<(u8, String)> },
    Refused { reason: RefuseReason, text: String },
    /// Other players' states, each with the server time it was taken at.
    Snapshot(Vec<(u8, u64, PlayerState)>),
    Event(Event),
    /// Server clock minus our clock (µs) and the round trip, from the net thread's ClockSync.
    Clock { offset_us: i64, rtt_us: u64 },
    /// B99: one relay message of the ambient host's entities near us.
    Ambient { server_time_us: u64, entities: Vec<AmbientEntity> },
    Closed,
}

/// Tick → net thread.
#[derive(Clone, Debug, PartialEq)]
pub enum ToNet {
    /// Our player, and when the game had it so (µs, the client clock).
    State(PlayerState, u64),
    Chat(String),
    /// The local outfit (A77).
    Outfit(Vec<[u32; 2]>),
    /// A shot the local player fired (B103/A78).
    Shot { origin: [f64; 3], dir: [f32; 3], weapon: u32 },
    /// B108/A79: the local player's shot hit `target`'s body for `damage` (shooter decides).
    Hit { target: u8, damage: u16 },
    /// B99: we can host ambient sync (sent once per join when the `ambient` switch is on).
    AmbientOffer(bool),
    /// B99: our ambient entities, as the host, and when the game had them there (as for [`ToNet::State`]).
    Ambient(Vec<AmbientEntity>, u64),
    /// B111: the outfit of our ambient ped `key`, as the host (once per ped, from game::AMBIENT_OUTFITS_OUT).
    AmbientOutfit { key: u16, items: Vec<[u32; 2]> },
    /// A110: our copy of the host's ambient ped `key` died here (from game::AMBIENT_KILLS_OUT).
    AmbientKill { key: u16, how: u8 },
    /// A114: a vehicle's parts changed: key 0 = the car we sit in, else our ambient vehicle `key` (host).
    VehicleStatus { key: u16, bits: [u8; 6] },
    /// A116: what our ambient ped `key` does with a gun (host; from game::AMBIENT_COMBAT_OUT).
    AmbientCombat { key: u16, weapon: u32, target: u8, flags: u8, shots: u8 },
    /// A116: our wanted level (from game::WANTED_OUT).
    Wanted(u8),
    /// A123: an object of the world broke / was looted here (from game::OBJECTS_OUT).
    WorldObject { model: u32, pos: [f32; 3], state: u8 },
    /// A114: the parts fitted to the car we sit in (key 0) or to our ambient vehicle `key` (host).
    VehicleLook { key: u16, items: Vec<u32> },
    /// A113: the title's weather here (every 5 s; the server uses the authority's).
    WorldWeather { prev: u32, next: u32, blend: f32 },
    /// Story Co-op: Story Host's active mission / cutscene / waypoint state.
    MissionState { flags: u8, waypoint_x: f32, waypoint_y: f32, title: String },
    /// Story Co-op: our game's time of day, as the Story Host (minutes since midnight).
    Clock(u16),
    /// Story Co-op 0.9.0: markers, objective, radio, doors and cutscenes (from game::STORY_OUT).
    Story(Story),
    /// Story Co-op: client protagonist role / Stealth Wingman update to server.
    CoopRole { role: u8, flags: u8 },
}

/// Queues the newest word on something for a game that may not look for a while (it is loading). When the queue is full
/// the older word on the same thing goes, else the oldest of all: thrown away itself, the cars the host drove past last
/// stayed bare and a level that was over went on.
fn keep_newest<T>(q: &mut Vec<T>, most: usize, new: T, same: impl Fn(&T) -> bool) {
    if q.len() >= most {
        q.remove(q.iter().position(same).unwrap_or(0));
    }
    q.push(new);
}

/// Said again this often (the others run it on in between, and learn its pace from two words 30 s apart).
const CLOCK_SAY_EVERY_US: u64 = 30_000_000;

/// Whether the host's time of day `minutes`, read at `now_us`, is to be said after `said`: it is time again, or it is
/// not where the others have let it run to at the usual 2 s a minute (slept, another save, or a mission holds it still).
fn clock_is_news(said: Option<(u64, u16)>, now_us: u64, minutes: u16) -> bool {
    let Some((at, was)) = said else { return true };
    let since = now_us.saturating_sub(at);
    let theirs = i64::from(was) + (since / 2_000_000) as i64;
    let off = (i64::from(minutes) - theirs).rem_euclid(1440);
    since >= CLOCK_SAY_EVERY_US || off.min(1440 - off) > 3
}

/// Further off than this the clock was wrong, not a little early or late: it is set at once.
const CLOCK_JUMP_US: i64 = 250_000;
const CLOCK_SLEW_DIV: u64 = 20;
/// Between two full reports the host says once more where the moving things near a player are; and how often a player
/// reports the host's cars they run. As often as the player's own state: both are drawn on one timeline, as late as the
/// slower of the two needs.
const NEAR_EVERY_US: u64 = SEND_EVERY_US;
/// B99: how often the host reports its ambient entities, and the most per report.
pub const AMBIENT_REPORT_EVERY_US: u64 = 100_000;
pub const MAX_AMBIENT_REPORT: usize = 168;
/// B99: relay messages kept for the game between two ticks. A relay is up to a dozen messages, and several can be
/// waiting after a hitch; with room for 12 the older half of the world was thrown away each time.
const MAX_AMBIENT_INBOX: usize = 128;
/// B111: ped outfits kept for the game between two ticks, and most taken from the game per tick as host.
const MAX_AMBIENT_OUTFIT_INBOX: usize = 128;
const MAX_AMBIENT_OUTFITS_PER_TICK: usize = 8;
/// B99: ambient sync as the session sees it.
#[derive(Debug, Default)]
pub struct AmbientSync {
    /// The `ambient` switch (revived.toml / REVIVED_AMBIENT).
    pub on: bool,
    /// The host's player id, 0 = nobody.
    pub host: u8,
    offered: bool,
    /// The game hasn't heard about the newest host yet.
    host_dirty: bool,
    inbox: Vec<(u64, Vec<AmbientEntity>)>,
    /// How late the host's world is drawn, and the newest time heard from it.
    link: LinkDelay,
    newest_us: Option<u64>,
    /// B111: the host's ped outfits, handed to game::AMBIENT_OUTFITS_IN after the game heard of the host.
    outfit_inbox: Vec<(u16, Vec<[u32; 2]>)>,
    last_report_us: Option<u64>,
    last_near_us: Option<u64>,
    pub reports_sent: u64,
    pub entities_sent: u64,
    pub entities_received: u64,
    pub outfits_sent: u64,
    pub outfits_received: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Connecting,
    Joined,
    Refused,
    Closed,
}

impl Phase {
    pub fn name(self) -> &'static str {
        match self {
            Phase::Connecting => "connecting",
            Phase::Joined => "joined",
            Phase::Refused => "refused",
            Phase::Closed => "closed",
        }
    }
}

/// A remote player as the overlay draws it this frame.
#[derive(Clone, Debug, PartialEq)]
pub struct GhostView {
    pub id: u8,
    pub name: String,
    pub state: PlayerState,
    pub kind: SampleKind,
    /// Metres from the camera.
    pub dist: f64,
    /// 0..1 screen coordinates (outside 0..1 = off screen); `None` behind the camera or no camera.
    pub screen: Option<[f32; 2]>,
    /// Where the name tag goes: [`TAG_HEIGHT`] above `state.pos`, same convention as `screen`.
    pub tag: Option<[f32; 2]>,
    /// Which side the player is on, 0 = far left .. 1 = far right, also when behind the camera
    /// (for edge arrows). 0.5 without a camera.
    pub side: f32,
}

/// Name tags sit this far above a player's position (the ped's position is about hip height; the
/// head is ~0.9 m above it, A66).
pub const TAG_HEIGHT: f64 = 1.25;

/// 0..1 left-to-right side of `world` as seen from `cam`, valid behind the camera too: clip x over |w|.
fn side_of(cam: &Camera, world: [f64; 3]) -> f32 {
    let rel = [(world[0] - cam.pos[0]) as f32, (world[1] - cam.pos[1]) as f32, (world[2] - cam.pos[2]) as f32, 1.0];
    let m = &cam.view_proj;
    let x: f32 = (0..4).map(|r| rel[r] * m[r][0]).sum();
    let w: f32 = (0..4).map(|r| rel[r] * m[r][3]).sum();
    if w.abs() < 1e-6 {
        return if x < 0.0 { 0.0 } else { 1.0 };
    }
    (0.5 + 0.5 * x / w.abs()).clamp(0.0, 1.0)
}

pub struct Session {
    /// B105: local shots thrown away (not joined, out of the world, or over the per-tick cap).
    pub shots_dropped: u64,
    /// B108: hits we reported, hits reported on us (and their damage), local hits thrown away.
    pub hits_sent: u64,
    pub hits_taken: u64,
    pub damage_taken: u64,
    pub hits_dropped: u64,
    /// Story Co-op: when the host's time of day was last said, and what it was.
    clock_said: Option<(u64, u16)>,
    outfit_sent: Vec<[u32; 2]>,
    outfit_sent_us: Option<u64>,
    pub phase: Phase,
    /// A113: when our weather was last sent.
    weather_sent_us: Option<u64>,
    pub player_id: Option<u8>,
    pub refused: Option<String>,
    names: BTreeMap<u8, String>,
    pub join_alerts: Vec<String>,
    buffers: BTreeMap<u8, InterpBuffer>,
    /// Who has left, until somebody joins under that number: a snapshot from before may still be on its way.
    left: std::collections::BTreeSet<u8>,
    /// The server's clock minus ours, as used, and as last measured: the one follows the other (see [`Self::slew_clock`]).
    offset_us: Option<i64>,
    offset_want_us: Option<i64>,
    pub rtt_us: Option<u64>,
    last_send_us: Option<u64>,
    /// When the game had the state sent last.
    last_sample_us: Option<u64>,
    pub views: Vec<GhostView>,
    /// The server time `views` were sampled at.
    pub views_at_us: u64,
    pub local: Option<PlayerState>,
    pub camera: Option<Camera>,
    pub in_world: bool,
    /// Out of the world only because a menu is up (see [`GameApi::in_menu`]).
    pub in_menu: bool,
    pub states_sent: u64,
    pub snapshots: u64,
    pub chat: Vec<(u8, String)>,
    /// A68: give remote players bodies through `puppet_*` (the `puppets` switch).
    pub puppets_on: bool,
    puppets: BTreeMap<u8, PuppetId>,
    puppet_retry_us: BTreeMap<u8, u64>,
    last_tick_us: Option<u64>,
    /// The client clock now (see [`Session::set_now`]).
    now_us: Option<u64>,
    /// What other players did, until the moment it is shown (server time), in the order it came.
    held: std::collections::VecDeque<(u64, u8, Event)>,
    /// Set by the entry from the game's own report (log + status file).
    pub puppet_lines: Vec<String>,
    /// B99: ambient sync (off unless `ambient.on`).
    pub ambient: AmbientSync,
}

impl Default for Session {
    fn default() -> Self {
        Self::new()
    }
}

impl Session {
    pub fn new() -> Self {
        Self {
            shots_dropped: 0,
            hits_sent: 0,
            hits_taken: 0,
            damage_taken: 0,
            hits_dropped: 0,
            phase: Phase::Connecting,
            weather_sent_us: None,
            player_id: None,
            refused: None,
            names: BTreeMap::new(),
            join_alerts: Vec::new(),
            buffers: BTreeMap::new(),
            left: Default::default(),
            offset_us: None,
            offset_want_us: None,
            rtt_us: None,
            last_send_us: None,
            last_sample_us: None,
            outfit_sent: Vec::new(),
            outfit_sent_us: None,
            views: Vec::new(),
            views_at_us: 0,
            local: None,
            camera: None,
            in_world: false,
            in_menu: false,
            states_sent: 0,
            snapshots: 0,
            chat: Vec::new(),
            puppets_on: false,
            puppets: BTreeMap::new(),
            puppet_retry_us: BTreeMap::new(),
            last_tick_us: None,
            now_us: None,
            held: Default::default(),
            clock_said: None,
            puppet_lines: Vec::new(),
            ambient: AmbientSync::default(),
        }
    }

    /// The client clock now, before taking in what has arrived: how late that is tells how late the others have to be
    /// drawn. (Told only by the tick, it was a frame old by then.)
    pub fn set_now(&mut self, now_us: u64) {
        self.now_us = Some(now_us);
    }

    /// When (server time) something another player did is to be shown: when that player's body, or the world it is
    /// about, is drawn at the moment it was done. Shown on arrival, a shot left the gun before it was raised, 4 m ahead
    /// of a moving car, and windows broke before the crash. `None`: now.
    fn shown_at(&self, ev: &Event) -> Option<(u64, u8)> {
        let host = self.ambient.host;
        let by = match ev {
            Event::Shot { id, .. } | Event::VehicleStatus { id, key: 0, .. } | Event::WorldObject { id, .. } => *id,
            Event::VehicleStatus { .. } | Event::AmbientCombat { .. } => host,
            _ => return None,
        };
        // It was done when a state of this very moment would have been sent: half a round trip ago.
        let delay = self.buffers.get(&by)?.link.delay_us.saturating_sub(self.rtt_us? / 2);
        Some((self.server_now()? + delay.min(MAX_HOLD_US), by))
    }

    /// Takes in one message from the net thread. Returns a line for the log, if it's worth one.
    pub fn on_net(&mut self, m: FromNet) -> Option<String> {
        match m {
            FromNet::Event(ev) => match self.shown_at(&ev) {
                Some((at, by)) => {
                    self.hold(at, by, ev);
                    None
                }
                None => self.take_in(FromNet::Event(ev)),
            },
            m => self.take_in(m),
        }
    }

    /// Keeps `ev`, done by player `by`, until `at`. What is due first goes first, whoever did it (in the order it came,
    /// a shot waited behind what a player on a slower link did before); one player's own things stay in their order.
    fn hold(&mut self, at: u64, by: u8, ev: Event) {
        let at = self.held.iter().rev().find(|h| h.1 == by).map_or(at, |h| at.max(h.0));
        let i = self.held.partition_point(|h| h.0 <= at);
        self.held.insert(i, (at, by, ev));
    }

    /// When (our clock) the next thing held is to be shown. Looked at only by the next beat of our loop, it was up to
    /// 17 ms late, and mostly missed the game's frame that showed the body doing it.
    pub fn next_held_us(&self) -> Option<u64> {
        let (at, ..) = self.held.front()?;
        Some((*at as i64).saturating_sub(self.offset_us?).max(0) as u64)
    }

    /// What was held until now, in the order it came.
    fn release_held(&mut self) {
        while let Some(now) = self.server_now() {
            if self.held.front().is_none_or(|(at, ..)| *at > now) {
                return;
            }
            if let Some((.., ev)) = self.held.pop_front() {
                self.take_in(FromNet::Event(ev));
            }
        }
    }

    fn take_in(&mut self, m: FromNet) -> Option<String> {
        match m {
            FromNet::Joined { player_id, players } => {
                self.phase = Phase::Joined;
                self.refused = None;
                self.player_id = Some(player_id);
                crate::game::LOCAL_ID.store(player_id, std::sync::atomic::Ordering::Relaxed);
                // A137: a new session: PvP states come again from this server.
                if let Ok(mut m) = crate::game::PVP_IN.lock() {
                    m.clear();
                }
                self.names = players.iter().cloned().collect();
                self.buffers.clear();
                self.left.clear();
                self.held.clear();
                // Told again by this server, perhaps under other numbers.
                if let Ok(mut m) = crate::game::COOP_ROLES.lock() {
                    m.clear();
                }
                if let Ok(mut m) = crate::game::REMOTE_OUTFITS.lock() {
                    m.clear();
                }
                self.clock_said = None;
                crate::game::HOST_CLOCK.store(0, std::sync::atomic::Ordering::Relaxed);
                crate::game::SESSION_NO.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                // Its clock has nothing to do with that of the one before: the first answer to a ping sets it.
                self.offset_us = None;
                self.offset_want_us = None;
                self.join_alerts.clear();
                self.join_alerts.push(format!("Connected  |  {}/16 players", self.names.len() + 1));
                // A server that was started again knows neither what we wear nor our weather.
                self.outfit_sent_us = None;
                self.weather_sent_us = None;
                // B99: a new session: offer again; the server says who hosts (nobody until it does).
                self.ambient.offered = false;
                self.set_ambient_host(0);
                Some(format!("joined as #{player_id}; already in: {players:?}"))
            }
            FromNet::Refused { reason, text } => {
                self.phase = Phase::Refused;
                self.refused = Some(format!("{reason:?}: {text}"));
                Some(format!("refused by the server: {reason:?}: {text}"))
            }
            FromNet::Snapshot(players) => {
                self.snapshots += 1;
                let server_now = self.server_now();
                for (id, t, state) in players {
                    if Some(id) != self.player_id && !self.left.contains(&id) {
                        let buf = self.buffers.entry(id).or_default();
                        match server_now {
                            Some(now) => buf.push_at(t, state, now),
                            None => buf.push(t, state),
                        }
                    }
                }
                None
            }
            FromNet::Event(Event::Join { id, name }) => {
                let line = format!("#{id} {name:?} joined");
                self.left.remove(&id);
                if Some(id) != self.player_id && self.names.insert(id, name.clone()).is_none() {
                    if self.join_alerts.len() == 16 { self.join_alerts.remove(0); }
                    self.join_alerts.push(format!("{name} connected  |  {}/16 players", self.names.len() + 1));
                    crate::game::notice(format!("Player: {name} joined"));
                }
                Some(line)
            }
            FromNet::Event(Event::Outfit { id, items }) => {
                let n = items.len();
                if let Ok(mut m) = crate::game::REMOTE_OUTFITS.lock() {
                    m.insert(id, items);
                }
                Some(format!("#{id} outfit: {n} items"))
            }
            FromNet::Event(Event::Shot { id, origin, dir, weapon }) => {
                if let Ok(mut q) = crate::game::REMOTE_SHOTS.lock() {
                    if q.len() < 64 {
                        q.push((id, origin, dir, weapon));
                    }
                }
                None
            }
            FromNet::Event(Event::Hit { id, damage, .. }) => {
                // B108: the server only delivers hits meant for us (target = us).
                self.hits_taken += 1;
                self.damage_taken += u64::from(damage);
                if let Ok(mut q) = crate::game::REMOTE_HITS.lock() {
                    if q.len() < MAX_REMOTE_HITS {
                        q.push((id, damage));
                    }
                }
                Some(format!("hit by #{id} for {damage}"))
            }
            FromNet::Event(Event::Leave { id }) => {
                self.buffers.remove(&id);
                self.left.insert(id);
                if let Ok(mut m) = crate::game::PVP_IN.lock() {
                    m.remove(&id);
                }
                if let Ok(mut m) = crate::game::REMOTE_OUTFITS.lock() {
                    m.remove(&id);
                }
                if let Ok(mut m) = crate::game::COOP_ROLES.lock() {
                    m.remove(&id);
                }
                // Their mission went with them: kept, it locked this player's own missions until they came back.
                if let Ok(mut m) = crate::game::MISSION_STATE_IN.lock() {
                    if m.as_ref().is_some_and(|(host, ..)| *host == id) {
                        *m = None;
                    }
                }
                let name = self.names.remove(&id).unwrap_or_default();
                if !name.is_empty() && Some(id) != self.player_id {
                    if self.join_alerts.len() == 16 { self.join_alerts.remove(0); }
                    self.join_alerts.push(format!("{name} left  |  {}/16 players", self.names.len() + 1));
                    crate::game::notice(format!("Player: {name} left"));
                }
                Some(format!("#{id} {name:?} left"))
            }
            FromNet::Event(Event::PvpState { id, flags, team }) => {
                if let Ok(mut m) = crate::game::PVP_IN.lock() {
                    m.insert(id, (flags, team));
                }
                Some(format!("pvp #{id}: flags={flags:#04x} team={team}"))
            }
            FromNet::Event(Event::CoopRole { id, role, flags }) => {
                let prev = crate::game::COOP_ROLES.lock().ok().and_then(|m| m.get(&id).copied());
                if let Ok(mut m) = crate::game::COOP_ROLES.lock() {
                    m.insert(id, (role, flags));
                }
                if Some(id) == self.player_id {
                    let was_host = prev.is_some_and(|(_, f)| f & coop_flags::STORY_HOST != 0);
                    let is_host = flags & coop_flags::STORY_HOST != 0;
                    if !was_host && is_host && prev.is_some() {
                        self.join_alerts.push(format!(
                            "You are now Story Host ({})! Load latest save or start your mission",
                            coop_role::name(role)
                        ));
                    } else if prev.is_none_or(|(r, _)| r != role) {
                        let host_tag = if is_host { " (Story Host)" } else { "" };
                        self.join_alerts.push(format!("Story Co-op: You are {}{host_tag}", coop_role::name(role)));
                    }
                    crate::game::COOP_STEALTH_WINGMAN.store(
                        flags & coop_flags::STEALTH_WINGMAN != 0,
                        std::sync::atomic::Ordering::Relaxed,
                    );
                }
                Some(format!("coop role #{id}: {} flags={flags:#04x}", coop_role::name(role)))
            }
            FromNet::Event(Event::MissionState { host_id, flags, waypoint_x, waypoint_y, title }) => {
                if let Ok(mut m) = crate::game::MISSION_STATE_IN.lock() {
                    *m = Some((host_id, flags, waypoint_x, waypoint_y, title.clone()));
                }
                Some(format!("coop mission host=#{host_id} flags={flags:#04x} wp=({waypoint_x:.0},{waypoint_y:.0}) title={title:?}"))
            }
            FromNet::Event(Event::SaveSynced { revision, sync_port, title }) => {
                if let Ok(mut s) = crate::game::SAVE_SYNC_IN.lock() {
                    *s = Some((revision, sync_port, title.clone()));
                }
                Some(format!("coop save rev #{revision} port={sync_port} title={title:?}"))
            }
            FromNet::Event(Event::Story { id, what }) => {
                crate::game::story_in(id, what);
                None
            }
            FromNet::Event(Event::Chat { id, text }) => {
                let line = format!("chat #{id}: {text}");
                if let Ok(mut q) = crate::game::CHAT_LINES.lock() {
                    q.push_back((id, text.clone()));
                    while q.len() > 8 {
                        q.pop_front();
                    }
                }
                self.chat.push((id, text));
                if self.chat.len() > 50 {
                    self.chat.remove(0);
                }
                Some(line)
            }
            FromNet::Event(Event::AmbientHost { id }) => {
                self.set_ambient_host(id);
                Some(match id {
                    0 => "ambient: no host (ambient sync off)".to_string(),
                    id if Some(id) == self.player_id => "ambient: we are the host".to_string(),
                    id => format!("ambient: host is #{id}"),
                })
            }
            FromNet::Event(Event::AmbientKill { key, how }) => {
                // A110: only the host acts on it (the server sends it to the host only).
                if self.ambient.on && self.ambient.host != 0 && Some(self.ambient.host) == self.player_id {
                    if let Ok(mut q) = crate::game::AMBIENT_KILLS_IN.lock() {
                        if q.len() < 64 {
                            q.push((key, how));
                        }
                    }
                }
                None
            }
            FromNet::Event(Event::AmbientOutfit { key, items }) => {
                // B111: same rule as relays. Kept until the tick, so a host change in the same batch (the game
                // clears its outfits on it) can't wipe them.
                if self.ambient.on && self.ambient.host != 0 && Some(self.ambient.host) != self.player_id {
                    self.ambient.outfits_received += 1;
                    if self.ambient.outfit_inbox.len() >= MAX_AMBIENT_OUTFIT_INBOX {
                        self.ambient.outfit_inbox.remove(0);
                    }
                    self.ambient.outfit_inbox.push((key, items));
                }
                None
            }
            // We host: only what another player says of a car of ours that they run.
            FromNet::Ambient { server_time_us, mut entities } if self.ambient.on && Some(self.ambient.host) == self.player_id => {
                entities.retain(|e| e.flags & ambient_flags::LOAN != 0);
                if !entities.is_empty() {
                    if self.ambient.inbox.len() >= MAX_AMBIENT_INBOX {
                        self.ambient.inbox.remove(0);
                    }
                    self.ambient.inbox.push((server_time_us, entities));
                }
                None
            }
            FromNet::Ambient { server_time_us, entities } => {
                // Only while someone else hosts; a late relay after a host change is dropped.
                if self.ambient.on && self.ambient.host != 0 && Some(self.ambient.host) != self.player_id {
                    self.ambient.entities_received += entities.len() as u64;
                    if self.ambient.inbox.len() >= MAX_AMBIENT_INBOX {
                        self.ambient.inbox.remove(0);
                    }
                    if let Some(now) = self.server_now() {
                        if let Some(newest) = self.ambient.newest_us.filter(|n| server_time_us > *n) {
                            self.ambient.link.ahead_us = AHEAD_DRIVING_US;
                            self.ambient.link.arrived(newest, now);
                        }
                    }
                    self.ambient.newest_us = Some(self.ambient.newest_us.map_or(server_time_us, |n| n.max(server_time_us)));
                    self.ambient.inbox.push((server_time_us, entities));
                }
                None
            }
            FromNet::Event(Event::AmbientCombat { key, weapon, target, flags, shots }) => {
                // A116: only while someone else hosts (keys are that host's).
                if self.ambient.on && self.ambient.host != 0 && Some(self.ambient.host) != self.player_id {
                    if let Ok(mut q) = crate::game::AMBIENT_COMBAT_IN.lock() {
                        keep_newest(&mut q, 256, (key, weapon, target, flags, shots), |o| o.0 == key);
                    }
                }
                None
            }
            FromNet::Event(Event::VehicleLook { id, key, items }) => {
                if let Ok(mut q) = crate::game::VEHICLE_LOOK_IN.lock() {
                    keep_newest(&mut q, 256, (id, key, items), |o| (o.0, o.1) == (id, key));
                }
                None
            }
            FromNet::Event(Event::WorldObject { model, pos, state, .. }) => {
                if let Ok(mut q) = crate::game::OBJECTS_IN.lock() {
                    if q.len() < 2048 {
                        q.push((model, pos, state));
                    }
                }
                None
            }
            FromNet::Event(Event::Wanted { id, level }) => {
                if let Ok(mut q) = crate::game::WANTED_IN.lock() {
                    keep_newest(&mut q, 64, (id, level), |o| o.0 == id);
                }
                None
            }
            FromNet::Event(Event::VehicleStatus { id, key, doors_open, doors_broken, tyres, windows, body, engine }) => {
                // A114: for the game side to apply to that player's car or to the host's vehicle copy.
                if let Ok(mut q) = crate::game::VEHICLE_STATUS_IN.lock() {
                    let bits = [doors_open, doors_broken, tyres, windows, body, engine];
                    keep_newest(&mut q, 256, (id, key, bits), |o| (o.0, o.1) == (id, key));
                }
                None
            }
            FromNet::Event(Event::WorldWeather { prev, next, blend }) => {
                // A113: the authority's weather, for the game side to set.
                if let Ok(mut w) = crate::game::WEATHER_IN.lock() {
                    *w = Some((prev, next, blend));
                }
                None
            }
            FromNet::Event(Event::Clock { minutes }) => {
                // A100 (Agent A, see B115): hand the server's game clock to the game side, which sets the title's clock.
                use std::sync::atomic::Ordering::Relaxed;
                let n = (crate::game::SERVER_CLOCK.load(Relaxed) >> 16) + 1;
                crate::game::SERVER_CLOCK_AT_US.store(self.now_us.unwrap_or(0), Relaxed);
                crate::game::SERVER_CLOCK.store(n << 16 | u64::from(minutes % 1440), Relaxed);
                None
            }
            FromNet::Event(e) => Some(format!("event: {e:?}")),
            FromNet::Clock { offset_us, rtt_us } => {
                self.offset_want_us = Some(offset_us);
                if self.offset_us.is_none_or(|o| (o - offset_us).abs() > CLOCK_JUMP_US) {
                    self.offset_us = Some(offset_us);
                    super::worldlog::set_clock(offset_us);
                }
                self.rtt_us = Some(rtt_us);
                None
            }
            FromNet::Closed => {
                self.phase = Phase::Closed;
                self.player_id = None;
                crate::game::LOCAL_ID.store(0, std::sync::atomic::Ordering::Relaxed);
                crate::game::COOP_STEALTH_WINGMAN.store(false, std::sync::atomic::Ordering::Relaxed);
                if let Ok(mut m) = crate::game::COOP_ROLES.lock() {
                    m.clear();
                }
                if let Ok(mut m) = crate::game::MISSION_STATE_IN.lock() {
                    *m = None;
                }
                if let Ok(mut m) = crate::game::MISSION_STATE_OUT.lock() {
                    *m = None;
                }
                if let Ok(mut m) = crate::game::COOP_ROLE_OUT.lock() {
                    *m = None;
                }
                crate::game::story_over();
                if let Ok(mut s) = crate::game::SAVE_SYNC_IN.lock() {
                    *s = None;
                }
                self.set_ambient_host(0);
                self.join_alerts.clear();
                self.join_alerts.push("Connection lost. Trying to get back in...".into());
                self.held.clear();
                self.buffers.clear();
                self.views.clear();
                // A server that was started again has another clock.
                self.offset_us = None;
                self.offset_want_us = None;
                Some("server closed the session or went silent".into())
            }
        }
    }

    /// Each better measurement of the server's clock moved it at once, by up to half the link's jitter: at 25 m/s
    /// 15 ms is 37 cm, and everything on screen hopped by that much. It is followed at 5 % instead, which can't be
    /// seen.
    fn slew_clock(&mut self, now_us: u64) {
        if let (Some(o), Some(want), Some(last)) = (self.offset_us, self.offset_want_us, self.last_tick_us) {
            let most = (now_us.saturating_sub(last) / CLOCK_SLEW_DIV) as i64;
            let o = o + (want - o).clamp(-most, most);
            self.offset_us = Some(o);
            super::worldlog::set_clock(o);
        }
    }

    /// Something sent every `every` µs and last at `last` goes out in the tick at `now_us`: this tick is nearer to its
    /// moment than the next one will be. The intervals are whole numbers of 60 Hz ticks, and a tick comes a fraction of
    /// a millisecond early as often as late: waiting for the full interval, every other send was a tick late, and
    /// everything was drawn that much later.
    fn due(&self, last: Option<u64>, every: u64, now_us: u64) -> bool {
        let tick = self.last_tick_us.map_or(0, |t| now_us.saturating_sub(t));
        last.is_none_or(|t| now_us.saturating_sub(t) + (tick / 2).min(MAX_EARLY_US) >= every)
    }

    /// The next tick asks the game for a full report of its traffic (as the host).
    pub fn ambient_report_due(&self, now_us: u64) -> bool {
        self.due(self.ambient.last_report_us, AMBIENT_REPORT_EVERY_US, now_us)
    }

    /// The server's clock at the last tick (or [`Self::set_now`]), once it is known.
    pub fn server_now(&self) -> Option<u64> {
        let now = self.now_us? as i64;
        Some(now.saturating_add(self.offset_us?).max(0) as u64)
    }

    fn set_ambient_host(&mut self, id: u8) {
        if self.ambient.host != id {
            self.ambient.host = id;
            self.ambient.host_dirty = true;
            self.ambient.inbox.clear();
            self.ambient.outfit_inbox.clear();
            // Said of the old host's things, by their keys there.
            self.held.retain(|(.., ev)| !matches!(ev, Event::AmbientCombat { .. } | Event::VehicleStatus { key: 1.., .. }));
            self.ambient.link = LinkDelay::default();
            self.ambient.newest_us = None;
        }
    }

    /// B99: offer once per join, tell the game about host changes, hand it the relays, and report
    /// our entities when we host.
    fn ambient_tick<G: GameApi>(&mut self, game: &mut G, now_us: u64, out: &mut Vec<ToNet>) {
        let report_due = self.ambient_report_due(now_us);
        let near_due = self.due(self.ambient.last_near_us, NEAR_EVERY_US, now_us);
        let a = &mut self.ambient;
        if !a.on {
            return;
        }
        if self.phase == Phase::Joined && !a.offered {
            a.offered = true;
            out.push(ToNet::AmbientOffer(true));
        }
        let me = self.player_id.is_some_and(|p| p == a.host);
        if a.host_dirty {
            a.host_dirty = false;
            game.ambient_host(a.host, me);
        }
        if !a.outfit_inbox.is_empty() {
            if let Ok(mut m) = crate::game::AMBIENT_OUTFITS_IN.lock() {
                m.extend(a.outfit_inbox.drain(..));
            }
        }
        for (t, entities) in a.inbox.drain(..) {
            game.ambient_apply(t, &entities);
        }
        // A110: not the host: report copies of the host's peds that died here (a few per tick).
        if !me && a.host != 0 && self.phase == Phase::Joined {
            if let Ok(mut q) = crate::game::AMBIENT_KILLS_OUT.lock() {
                let n = q.len().min(4);
                for (key, how) in q.drain(..n) {
                    out.push(ToNet::AmbientKill { key, how });
                }
            }
        }
        // B111: as host, send the game's captured ped outfits (a few per tick; the rest wait in the queue).
        if me && self.phase == Phase::Joined {
            if let Ok(mut q) = crate::game::AMBIENT_OUTFITS_OUT.lock() {
                let n = q.len().min(MAX_AMBIENT_OUTFITS_PER_TICK);
                for (key, items) in q.drain(..n) {
                    a.outfits_sent += 1;
                    out.push(ToNet::AmbientOutfit { key, items });
                }
            }
        }
        if a.host != 0 && self.phase == Phase::Joined {
            let full = me && report_due;
            let near = !full && near_due;
            if full {
                a.last_report_us = Some(now_us);
                a.reports_sent += 1;
            }
            if full || near {
                a.last_near_us = Some(now_us);
            }
            for (at, mut v) in game.ambient_out(full, near, now_us) {
                v.truncate(MAX_AMBIENT_REPORT);
                a.entities_sent += v.len() as u64;
                out.push(ToNet::Ambient(v, at));
            }
        }
    }

    /// The once-a-frame work. `now_us` is the shared client clock (the one the net thread uses).
    /// Returns messages for the net thread.
    pub fn tick<G: GameApi>(&mut self, game: &mut G, now_us: u64) -> Vec<ToNet> {
        let mut out = Vec::new();
        self.now_us = Some(now_us);
        let state_due = self.due(self.last_send_us, SEND_EVERY_US, now_us);
        self.slew_clock(now_us);
        self.release_held();
        self.ambient_tick(game, now_us, &mut out);
        // A114: vehicle part changes the game side found (a few per tick).
        if self.phase == Phase::Joined {
            if let Ok(mut q) = crate::game::VEHICLE_STATUS_OUT.lock() {
                let n = q.len().min(6);
                for (key, bits) in q.drain(..n) {
                    out.push(ToNet::VehicleStatus { key, bits });
                }
            }
        }
        // A116: our armed NPCs (as a host) and our own wanted level.
        if self.phase == Phase::Joined {
            if let Ok(mut q) = crate::game::AMBIENT_COMBAT_OUT.lock() {
                let n = q.len().min(12);
                for (key, weapon, target, flags, shots) in q.drain(..n) {
                    out.push(ToNet::AmbientCombat { key, weapon, target, flags, shots });
                }
            }
            // Story Co-op: the host's time of day, every half a minute and when it has jumped (sleep, a mission).
            let read = crate::game::HOST_CLOCK.swap(0, std::sync::atomic::Ordering::Relaxed);
            if let Some(minutes) = read.checked_sub(1).map(|m| m as u16) {
                if clock_is_news(self.clock_said, now_us, minutes) {
                    self.clock_said = Some((now_us, minutes));
                    out.push(ToNet::Clock(minutes));
                }
            }
            // A137: chat and server commands from the F8 menu (a few per tick).
            if let Ok(mut q) = crate::game::CHAT_OUT.lock() {
                let n = q.len().min(4);
                for text in q.drain(..n) {
                    out.push(ToNet::Chat(text));
                }
            }
            if let Some(level) = crate::game::WANTED_OUT.lock().ok().and_then(|mut w| w.take()) {
                out.push(ToNet::Wanted(level));
            }
            if let Ok(mut q) = crate::game::OBJECTS_OUT.lock() {
                let n = q.len().min(8);
                for (model, pos, state) in q.drain(..n) {
                    out.push(ToNet::WorldObject { model, pos, state });
                }
            }
            // A114: vehicle looks the game side read (a few per tick: each is up to 800 bytes).
            if let Ok(mut q) = crate::game::VEHICLE_LOOK_OUT.lock() {
                let n = q.len().min(3);
                for (key, items) in q.drain(..n) {
                    out.push(ToNet::VehicleLook { key, items });
                }
            }
            // Story Co-op: Host mission/cutscene/waypoint state.
            if let Some((flags, waypoint_x, waypoint_y, title)) = crate::game::MISSION_STATE_OUT.lock().ok().and_then(|mut g| g.take()) {
                out.push(ToNet::MissionState { flags, waypoint_x, waypoint_y, title });
            }
            if let Ok(mut q) = crate::game::STORY_OUT.lock() {
                let n = q.len().min(8);
                out.extend(q.drain(..n).map(ToNet::Story));
            }
            // Story Co-op: client protagonist role / Stealth Wingman update.
            if let Some((role, flags)) = crate::game::COOP_ROLE_OUT.lock().ok().and_then(|mut g| g.take()) {
                out.push(ToNet::CoopRole { role, flags });
            }
            // Story Co-op: background save sync toast alerts.
            if let Ok(mut q) = crate::game::COOP_ALERTS.lock() {
                self.join_alerts.extend(q.drain(..));
            }
        }
        // A113: our weather to the server every 5 s (it relays the authority's only).
        if self.phase == Phase::Joined && self.weather_sent_us.is_none_or(|t| now_us.saturating_sub(t) >= 5_000_000) {
            if let Some((prev, next, blend)) = crate::game::LOCAL_WEATHER.lock().ok().and_then(|w| *w) {
                self.weather_sent_us = Some(now_us);
                out.push(ToNet::WorldWeather { prev, next, blend });
            }
        }
        let dt = self.last_tick_us.map_or(0.0, |t| now_us.saturating_sub(t) as f32 / 1e6);
        self.last_tick_us = Some(now_us);
        // Players who left (or a closed session): hand their peds back.
        let gone: Vec<u8> = self.puppets.keys().filter(|id| !self.buffers.contains_key(id)).copied().collect();
        for id in gone {
            if let Some(p) = self.puppets.remove(&id) {
                game.puppet_remove(p);
            }
            self.puppet_retry_us.remove(&id);
        }
        self.in_world = game.in_world();
        self.in_menu = !self.in_world && game.in_menu();
        // B103/B105: take the game's shots every tick, so none pile up before the join or during loading
        // and go out later as a burst from old positions. Sent below only when joined.
        let shots: Vec<([f64; 3], [f32; 3], u32)> =
            crate::game::LOCAL_SHOTS.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default();
        // B108: hits too, for the same reason.
        let hits: Vec<(u8, u16)> = crate::game::LOCAL_HITS.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default();
        // The death camera isn't the gameplay camera, so in_world is false while the local player is
        // dead. Keep sending (others must see the death for as long as it lasts) and keep the
        // others' bodies (A74).
        let (local, sampled_us) = game.local_sample().map_or((None, None), |(s, at)| (Some(s), at));
        let dead = local.is_some_and(|s| s.has(revived_proto::flags::DEAD));
        if !self.in_world && !self.in_menu && !dead {
            self.shots_dropped += shots.len() as u64;
            self.hits_dropped += hits.len() as u64;
            self.views.clear();
            return out;
        }
        self.local = local;
        self.camera = game.camera();
        let joined = self.phase == Phase::Joined && self.local.is_some();
        self.shots_dropped += queue_shots(shots, joined, &mut out);
        let before = out.len();
        self.hits_dropped += queue_hits(hits, if joined { self.player_id } else { None }, &mut out);
        self.hits_sent += (out.len() - before) as u64;
        if self.phase == Phase::Joined {
            if let Some(s) = self.local {
                // A77: our outfit, when it changes and every 10 s (late joiners get it within 10 s).
                let outfit = crate::game::LOCAL_OUTFIT.lock().map(|o| o.clone()).unwrap_or_default();
                if !outfit.is_empty()
                    && (outfit != self.outfit_sent || self.outfit_sent_us.is_none_or(|t| now_us.saturating_sub(t) >= 10_000_000))
                {
                    self.outfit_sent_us = Some(now_us);
                    self.outfit_sent = outfit.clone();
                    out.push(ToNet::Outfit(outfit));
                }
                // Said to be so now, a place from a frame 30 ms old was 70 cm off at speed, and by another amount each time.
                let at = sampled_us.unwrap_or(now_us);
                let due = match sampled_us {
                    Some(_) => self.last_sample_us.is_none_or(|last| at >= last + MIN_FRAME_GAP_US),
                    None => state_due,
                };
                if due {
                    self.last_send_us = Some(now_us);
                    self.last_sample_us = Some(at);
                    self.states_sent += 1;
                    out.push(ToNet::State(s, at));
                }
            }
        }
        self.views.clear();
        let Some(offset) = self.offset_us else { return out };
        let server_now = (now_us as i64).saturating_add(offset).max(0) as u64;
        self.views_at_us = server_now;
        // The player whose world we are in and that world share one timeline, the later of the two.
        let world = self.ambient.link.follow(server_now);
        for (&id, buf) in self.buffers.iter_mut() {
            let host = self.ambient.on && id == self.ambient.host;
            buf.link.floor_us = if host && self.ambient.newest_us.is_some() { world } else { 0 };
            let Some((state, kind)) = buf.sample(server_now) else { continue };
            if host {
                crate::game::WORLD_DELAY_US.store(buf.link.delay_us, std::sync::atomic::Ordering::Relaxed);
            }
            {
                use std::sync::atomic::Ordering::Relaxed;
                let i = id as usize % super::worldlog::DELAY_MS.len();
                super::worldlog::DELAY_MS[i].store((buf.link.delay_us / 1000) as u32, Relaxed);
                if matches!(kind, SampleKind::Extrapolated | SampleKind::Frozen) {
                    super::worldlog::MISSED[i].fetch_add(1, Relaxed);
                }
            }
            let head = [state.pos[0], state.pos[1], state.pos[2] + TAG_HEIGHT];
            let (dist, screen, tag, side) = match &self.camera {
                Some(c) => (c.distance(state.pos), c.project(state.pos), c.project(head), side_of(c, state.pos)),
                None => (f64::NAN, None, None, 0.5),
            };
            let name = self.names.get(&id).cloned().unwrap_or_else(|| format!("#{id}"));
            self.views.push(GhostView { id, name, state, kind, dist, screen, tag, side });
        }
        if self.puppets_on {
            for v in &self.views {
                let id = match self.puppets.get(&v.id) {
                    Some(&p) => p,
                    None => {
                        if self.puppet_retry_us.get(&v.id).is_some_and(|&t| now_us < t) {
                            continue;
                        }
                        match game.puppet_create(v.state.model) {
                            Some(p) => {
                                self.puppets.insert(v.id, p);
                                p
                            }
                            None => {
                                self.puppet_retry_us.insert(v.id, now_us + PUPPET_RETRY_US);
                                continue;
                            }
                        }
                    }
                };
                game.puppet_apply(id, &v.state, dt);
            }
        }
        out
    }

    /// Remote players that have a puppet now.
    pub fn puppet_count(&self) -> usize {
        self.puppets.len()
    }

    /// Whether we are joined to a session with at least one other player connected.
    pub fn has_other_players(&self) -> bool {
        self.phase == Phase::Joined && self.player_id.is_some_and(|me| self.names.keys().any(|&id| id != me))
    }

    /// The local player's state as a revived-bot path line (`t x y z heading move`), for recording a
    /// real walk that follows the ground (`REVIVED_RECORD_PATH`). `None` outside the world.
    pub fn path_line(&self, t_s: f64) -> Option<String> {
        let l = self.local.filter(|_| self.in_world)?;
        Some(format!("{t_s:.2} {:.3} {:.3} {:.3} {:.4} {}", l.pos[0], l.pos[1], l.pos[2], l.heading, l.move_mode as u8))
    }

    /// The overlay's one-line HUD.
    pub fn hud(&self, version: &str) -> String {
        let mut s = format!("ReVIved {version} | {}", self.phase.name());
        if let Some(p) = self.player_id {
            let others = self.names.keys().filter(|&&id| id != p).count();
            let _ = write!(s, " as #{p} | {others} other{}", if others == 1 { "" } else { "s" });
        }
        if let Some(r) = self.rtt_us {
            let _ = write!(s, " | {:.0} ms", r as f64 / 1000.0);
        }
        s
    }

    /// One log line on where things stand.
    pub fn summary(&self) -> String {
        let mut s = format!(
            "{}{}, in world {}, sent {}, snapshots {}, rtt {}",
            self.phase.name(),
            self.player_id.map(|p| format!(" as #{p}")).unwrap_or_default(),
            self.in_world,
            self.states_sent,
            self.snapshots,
            self.rtt_us.map(|r| format!("{:.1} ms", r as f64 / 1000.0)).unwrap_or("-".into())
        );
        if let Some(l) = &self.local {
            let _ = write!(s, ", me at ({:.1}, {:.1}, {:.1}) heading {:.0} deg", l.pos[0], l.pos[1], l.pos[2], l.heading.to_degrees());
        }
        if self.shots_dropped > 0 {
            let _ = write!(s, ", local shots dropped {}", self.shots_dropped);
        }
        if self.hits_sent + self.hits_taken + self.hits_dropped > 0 {
            let _ = write!(
                s,
                ", hits sent {} taken {} (damage {}) dropped {}",
                self.hits_sent, self.hits_taken, self.damage_taken, self.hits_dropped
            );
        }
        if self.ambient.on {
            let a = &self.ambient;
            let _ = write!(s, ", ambient host #{} (sent {} in {} reports, received {})", a.host, a.entities_sent, a.reports_sent, a.entities_received);
            let _ = write!(s, ", ped outfits sent {} received {}", a.outfits_sent, a.outfits_received);
        }
        for v in &self.views {
            let _ = write!(
                s,
                "; {} at ({:.1}, {:.1}, {:.1}) {:.1} m {:?} screen {}",
                v.name,
                v.state.pos[0],
                v.state.pos[1],
                v.state.pos[2],
                v.dist,
                v.kind,
                v.screen.map(|p| format!("({:.3}, {:.3})", p[0], p[1])).unwrap_or("behind".into())
            );
        }
        s
    }

    /// The status file for the runner (JSON, written by the entry thread about once a second).
    pub fn status_json(&self, version: &str, budget: Option<&super::budget::BudgetReport>) -> String {
        let mut j = format!(
            "{{\"revived\":\"{version}\",\"phase\":\"{}\",\"player_id\":{},\"in_world\":{},\"states_sent\":{},\"snapshots\":{},\"rtt_ms\":{}",
            self.phase.name(),
            self.player_id.map_or("null".into(), |p| p.to_string()),
            self.in_world,
            self.states_sent,
            self.snapshots,
            self.rtt_us.map_or("null".into(), |r| format!("{:.2}", r as f64 / 1000.0)),
        );
        if let Some(r) = &self.refused {
            let _ = write!(j, ",\"refused\":\"{}\"", esc(r));
        }
        match &self.local {
            Some(l) => {
                let _ = write!(j, ",\"me\":[{:.2},{:.2},{:.2}]", l.pos[0], l.pos[1], l.pos[2]);
            }
            None => j.push_str(",\"me\":null"),
        }
        j.push_str(",\"ghosts\":[");
        for (i, v) in self.views.iter().enumerate() {
            if i > 0 {
                j.push(',');
            }
            let _ = write!(
                j,
                "{{\"id\":{},\"name\":\"{}\",\"pos\":[{:.2},{:.2},{:.2}],\"dist\":{},\"kind\":\"{:?}\",\"screen\":{}}}",
                v.id,
                esc(&v.name),
                v.state.pos[0],
                v.state.pos[1],
                v.state.pos[2],
                if v.dist.is_finite() { format!("{:.2}", v.dist) } else { "null".into() },
                v.kind,
                v.screen.map_or("null".into(), |p| format!("[{:.4},{:.4}]", p[0], p[1]))
            );
        }
        j.push(']');
        if self.puppets_on {
            j.push_str(",\"puppets\":[");
            for (i, l) in self.puppet_lines.iter().enumerate() {
                if i > 0 {
                    j.push(',');
                }
                let _ = write!(j, "\"{}\"", esc(l));
            }
            j.push(']');
        }
        if let Some(b) = budget {
            let _ = write!(j, ",\"budget\":{{\"ticks\":{},\"avg_us\":{:.1},\"max_us\":{:.1},\"over\":{}}}", b.ticks, b.avg_us, b.max_us, b.over);
        }
        j.push('}');
        j
    }
}

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 => {
                let _ = write!(o, "\\u{:04x}", c as u32);
            }
            c => o.push(c),
        }
    }
    o
}

/// Most local shots sent per tick (B103); a tick is 16-50 ms, so this only bites on a backlog.
pub const MAX_SHOTS_PER_TICK: usize = 16;

/// B105: queues `shots` as `ToNet::Shot` when `send`, at most [`MAX_SHOTS_PER_TICK`]. Returns how many
/// were dropped.
fn queue_shots(shots: Vec<([f64; 3], [f32; 3], u32)>, send: bool, out: &mut Vec<ToNet>) -> u64 {
    let n = shots.len();
    if !send {
        return n as u64;
    }
    let keep = n.min(MAX_SHOTS_PER_TICK);
    out.extend(shots.into_iter().take(keep).map(|(origin, dir, weapon)| ToNet::Shot { origin, dir, weapon }));
    (n - keep) as u64
}

/// B108: most hits sent per tick (the server allows 20/s, burst 30), and most kept for the game.
pub const MAX_HITS_PER_TICK: usize = 16;
const MAX_REMOTE_HITS: usize = 64;

/// B108: queues `hits` as `ToNet::Hit` when joined as `me`, at most [`MAX_HITS_PER_TICK`]; hits on
/// ourselves or with no damage are dropped. Returns how many were dropped.
fn queue_hits(hits: Vec<(u8, u16)>, me: Option<u8>, out: &mut Vec<ToNet>) -> u64 {
    let n = hits.len();
    let Some(me) = me else { return n as u64 };
    let before = out.len();
    out.extend(
        hits.into_iter()
            .filter(|&(target, damage)| target != me && target != 0 && damage > 0)
            .take(MAX_HITS_PER_TICK)
            .map(|(target, damage)| ToNet::Hit { target, damage }),
    );
    (n - (out.len() - before)) as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::mock::MockGame;

    fn at(x: f64, y: f64) -> PlayerState {
        PlayerState { pos: [x, y, 0.0], ..Default::default() }
    }

    #[test]
    fn join_alerts_count_the_local_player_and_ignore_duplicate_joins() {
        let mut session = Session::new();
        session.on_net(FromNet::Joined { player_id: 1, players: vec![(2, "already here".into())] });
        let join = Event::Join { id: 3, name: "bot1".into() };
        session.on_net(FromNet::Event(join.clone()));
        session.on_net(FromNet::Event(join));
        assert_eq!(session.join_alerts, [
            "Connected  |  2/16 players",
            "bot1 connected  |  3/16 players",
        ]);
    }

    /// The mod's own loop: a tick every 16.667 ms, waking up to 1 ms late.
    #[test]
    fn sends_keep_their_rhythm_on_a_60_hz_loop() {
        let _turn = AMBIENT_STATICS.lock().unwrap_or_else(|e| e.into_inner());
        let mut s = Session::new();
        s.ambient.on = true;
        let mut g = MockGame::new();
        g.ambient = vec![car(1)];
        g.near = vec![car(1)];
        s.on_net(FromNet::Joined { player_id: 1, players: vec![] });
        s.on_net(FromNet::Event(Event::AmbientHost { id: 1 }));
        let (mut states, mut worlds) = (Vec::new(), Vec::new());
        for i in 0..600u64 {
            let t = 1_000_000 + i * 1_000_000 / 60 + i * 7_919 % 1_000;
            for m in s.tick(&mut g, t) {
                match m {
                    ToNet::State(_, at) => states.push(at),
                    ToNet::Ambient(_, at) => worlds.push(at),
                    _ => {}
                }
            }
        }
        for (what, sent) in [("state", states), ("world", worlds)] {
            assert_eq!(sent.len(), 300, "{what}: every other tick");
            let longest = sent.windows(2).map(|w| w[1] - w[0]).max().unwrap();
            assert!(longest < 35_000, "{what}: {longest} us between two");
        }
    }

    #[test]
    fn a_host_that_leaves_takes_its_mission_along() {
        let mut s = Session::new();
        let mission = |host_id| FromNet::Event(Event::MissionState { host_id, flags: 1, waypoint_x: 0.0, waypoint_y: 0.0, title: String::new() });
        let there = || crate::game::MISSION_STATE_IN.lock().unwrap().is_some();
        s.on_net(mission(7));
        s.on_net(FromNet::Event(Event::Leave { id: 8 }));
        assert!(there(), "somebody else left");
        s.on_net(FromNet::Event(Event::Leave { id: 7 }));
        assert!(!there());
    }

    /// A snapshot from just before they left can come in after the word that they did. It made them a new body that
    /// stood there for the rest of the session.
    #[test]
    fn a_late_snapshot_does_not_bring_back_who_left() {
        let mut s = Session::new();
        let mut g = MockGame::new();
        s.on_net(FromNet::Joined { player_id: 1, players: vec![(2, "friend".into())] });
        s.on_net(FromNet::Clock { offset_us: 0, rtt_us: 10_000 });
        s.on_net(FromNet::Snapshot(vec![(2, 1_000_000, at(1.0, 0.0))]));
        s.tick(&mut g, 1_100_000);
        assert_eq!(s.views.len(), 1);
        s.on_net(FromNet::Event(Event::Leave { id: 2 }));
        s.on_net(FromNet::Snapshot(vec![(2, 1_030_000, at(2.0, 0.0))]));
        s.tick(&mut g, 1_200_000);
        assert!(s.views.is_empty());
        // Back, under the same number.
        s.on_net(FromNet::Event(Event::Join { id: 2, name: "friend".into() }));
        s.on_net(FromNet::Snapshot(vec![(2, 1_300_000, at(3.0, 0.0))]));
        s.tick(&mut g, 1_400_000);
        assert_eq!(s.views.len(), 1);
    }

    /// The server started over and took us in again without a break: its clock has nothing to do with the old one.
    #[test]
    fn a_new_session_does_not_keep_the_old_clock() {
        let mut s = Session::new();
        s.set_now(1_000_000);
        s.on_net(FromNet::Joined { player_id: 1, players: vec![] });
        s.on_net(FromNet::Clock { offset_us: 500_000_000, rtt_us: 10_000 });
        assert!(s.server_now().is_some());
        s.on_net(FromNet::Joined { player_id: 2, players: vec![] });
        assert_eq!(s.server_now(), None);
        s.on_net(FromNet::Clock { offset_us: 7, rtt_us: 10_000 });
        assert_eq!(s.server_now(), Some(1_000_007));
    }

    #[test]
    fn nothing_goes_out_before_joining_or_outside_the_world() {
        let mut s = Session::new();
        let mut g = MockGame::new();
        assert!(s.tick(&mut g, 0).is_empty());
        s.on_net(FromNet::Joined { player_id: 1, players: vec![] });
        let mut l = MockGame::loading();
        assert!(s.tick(&mut l, 1_000_000).is_empty());
        assert!(!s.in_world);
    }

    #[test]
    fn state_goes_out_at_30_hz() {
        let mut s = Session::new();
        let mut g = MockGame::new();
        s.on_net(FromNet::Joined { player_id: 1, players: vec![(2, "bot".into())] });
        let mut sent = 0;
        for f in 0..60u64 {
            g.advance(1.0 / 60.0);
            sent += s.tick(&mut g, f * 16_667).iter().filter(|m| matches!(m, ToNet::State(..))).count();
        }
        assert!((29..=31).contains(&sent), "{sent}");
    }

    #[test]
    fn server_clock_event_reaches_the_game_side_with_a_new_count() {
        // B115: Agent A's A100 hook. The only test that writes SERVER_CLOCK, so the count is ours.
        use std::sync::atomic::Ordering::Relaxed;
        let mut s = Session::new();
        let before = crate::game::SERVER_CLOCK.load(Relaxed) >> 16;
        assert_eq!(s.on_net(FromNet::Event(Event::Clock { minutes: 1439 })), None);
        let v = crate::game::SERVER_CLOCK.load(Relaxed);
        assert_eq!((v >> 16, v & 0xffff), (before + 1, 1439));
        // A bad value from a newer/buggy server stays a valid time of day.
        s.on_net(FromNet::Event(Event::Clock { minutes: 1440 + 5 }));
        let v = crate::game::SERVER_CLOCK.load(Relaxed);
        assert_eq!((v >> 16, v & 0xffff), (before + 2, 5));
    }

    /// The friend's first session: 4 s in a menu, and the host's body was taken down and made anew.
    #[test]
    fn with_a_menu_up_the_others_stay_and_go_on_seeing_us() {
        let mut s = Session::new();
        let mut g = MockGame::new();
        s.on_net(FromNet::Joined { player_id: 1, players: vec![(2, "host".into())] });
        s.on_net(FromNet::Clock { offset_us: 0, rtt_us: 10_000 });
        let tick = |s: &mut Session, g: &mut MockGame, f: u64| {
            let now = f * 16_667;
            s.set_now(now);
            s.on_net(FromNet::Snapshot(vec![(2, now - 5_000, PlayerState { pos: [f as f64 * 0.1, 9.0, 0.0], ..Default::default() })]));
            s.tick(g, now).iter().filter(|m| matches!(m, ToNet::State(..))).count()
        };
        for f in 1..60 {
            tick(&mut s, &mut g, f);
        }
        assert!(s.in_world && !s.in_menu && s.views.len() == 1);
        (g.in_world, g.in_menu) = (false, true);
        let before = s.views[0].state.pos[0];
        let sent: usize = (60..120).map(|f| tick(&mut s, &mut g, f)).sum();
        assert!(!s.in_world && s.in_menu);
        assert!((29..=31).contains(&sent), "still said where we are: {sent}");
        assert!(s.views[0].state.pos[0] > before + 5.0, "and still shown where they go");
        // A load takes everybody down, as before.
        g.in_menu = false;
        assert_eq!(tick(&mut s, &mut g, 120), 0);
        assert!(s.views.is_empty());
    }

    #[test]
    fn ghosts_are_interpolated_named_projected_and_leave() {
        let mut s = Session::new();
        let mut g = MockGame::new();
        s.on_net(FromNet::Joined { player_id: 1, players: vec![(2, "bot".into())] });
        // Server clock = ours + 1 s.
        s.on_net(FromNet::Clock { offset_us: 1_000_000, rtt_us: 2_000 });
        let me = g.local_state().unwrap().pos;
        // The bot 10 m in front of the mock's chase camera, moving +x; a snapshot of mine is ignored.
        let ahead = |dx: f64| at(me[0] + dx, me[1] + 10.0);
        s.on_net(FromNet::Snapshot(vec![(2, 1_000_000, ahead(0.0)), (1, 1_000_000, at(0.0, 0.0))]));
        s.on_net(FromNet::Snapshot(vec![(2, 1_050_000, ahead(1.0))]));
        // Local 150 ms → server 1.15 s, drawn 100 ms behind = 1.05 s: the second snapshot.
        s.tick(&mut g, 125_000);
        assert_eq!(s.views.len(), 1);
        let v = &s.views[0];
        assert_eq!((v.id, v.name.as_str()), (2, "bot"));
        assert!((v.state.pos[0] - (me[0] + 0.5)).abs() < 1e-6, "{:?}", v.state.pos);
        assert!(v.dist > 5.0 && v.screen.is_some());
        let tag = v.tag.unwrap();
        assert!(tag[1] < v.screen.unwrap()[1], "tag above the feet");
        assert!(v.side > 0.5, "a bit right of centre: {}", v.side);
        assert_eq!(s.hud("0.0.4"), "ReVIved 0.0.4 | joined as #1 | 1 other | 2 ms");
        let line = s.summary();
        assert!(line.contains("joined as #1") && line.contains("bot at"), "{line}");
        let json = s.status_json("0.0.2", None);
        assert!(json.contains("\"phase\":\"joined\"") && json.contains("\"name\":\"bot\""), "{json}");
        s.on_net(FromNet::Event(Event::Leave { id: 2 }));
        s.tick(&mut g, 200_000);
        assert!(s.views.is_empty());
    }

    #[test]
    fn side_works_behind_the_camera() {
        let g = MockGame::new();
        let cam = g.camera().unwrap();
        // The mock camera looks along +y from (0, -5, 2): +x is to the right.
        assert!(side_of(&cam, [3.0, 5.0, 0.0]) > 0.5);
        assert!(side_of(&cam, [-3.0, 5.0, 0.0]) < 0.5);
        assert!(cam.project([3.0, -20.0, 0.0]).is_none());
        assert!(side_of(&cam, [3.0, -20.0, 0.0]) > 0.5, "behind and to the right");
        assert!(side_of(&cam, [-3.0, -20.0, 0.0]) < 0.5);
    }

    #[test]
    fn puppets_follow_ghosts_only_when_on() {
        use crate::core::mock::Call;
        let mut s = Session::new();
        let mut g = MockGame::new();
        s.on_net(FromNet::Joined { player_id: 1, players: vec![(2, "bot".into())] });
        s.on_net(FromNet::Clock { offset_us: 0, rtt_us: 1 });
        s.on_net(FromNet::Snapshot(vec![(2, 0, at(0.0, 10.0))]));
        s.tick(&mut g, 200_000);
        assert_eq!(s.views.len(), 1);
        assert!(g.take_calls().iter().all(|c| !matches!(c, Call::PuppetCreate { .. })), "off by default");
        s.puppets_on = true;
        s.tick(&mut g, 216_000);
        s.tick(&mut g, 232_000);
        let calls = g.take_calls();
        assert_eq!(calls.iter().filter(|c| matches!(c, Call::PuppetCreate { .. })).count(), 1, "{calls:?}");
        assert_eq!(calls.iter().filter(|c| matches!(c, Call::PuppetApply { .. })).count(), 2, "{calls:?}");
        assert_eq!(s.puppet_count(), 1);
        s.on_net(FromNet::Event(Event::Leave { id: 2 }));
        s.tick(&mut g, 248_000);
        assert!(g.take_calls().iter().any(|c| matches!(c, Call::PuppetRemove { .. })));
        assert_eq!(s.puppet_count(), 0);
    }

    #[test]
    fn refused_and_closed() {
        let mut s = Session::new();
        s.on_net(FromNet::Joined { player_id: 2, players: vec![] });
        s.on_net(FromNet::Event(Event::CoopRole {
            id: 2,
            role: coop_role::LUCIA,
            flags: coop_flags::LOCKED | coop_flags::STEALTH_WINGMAN,
        }));
        s.on_net(FromNet::Event(Event::SaveSynced { revision: 4, sync_port: 7778, title: "Test".into() }));
        s.on_net(FromNet::Refused { reason: RefuseReason::Password, text: "no".into() });
        assert_eq!(s.phase, Phase::Refused);
        assert!(s.status_json("v", None).contains("\"refused\":\"Password: no\""));
        s.on_net(FromNet::Closed);
        assert_eq!(s.phase, Phase::Closed);
        assert_eq!(s.player_id, None);
        assert!(crate::game::COOP_ROLES.lock().unwrap().is_empty());
        assert!(crate::game::SAVE_SYNC_IN.lock().unwrap().is_none());
        assert!(!crate::game::COOP_STEALTH_WINGMAN.load(std::sync::atomic::Ordering::Relaxed));
    }

    #[test]
    fn json_escapes() {
        assert_eq!(esc("a\"b\\c\n"), "a\\\"b\\\\c\\u000a");
    }

    #[test]
    fn a_full_inbox_loses_the_oldest_word_not_the_newest() {
        let mut q = Vec::new();
        for (who, level) in [(1, 1), (2, 1), (3, 1)] {
            keep_newest(&mut q, 3, (who, level), |o: &(u8, u8)| o.0 == who);
        }
        keep_newest(&mut q, 3, (2, 0), |o| o.0 == 2);
        assert_eq!(q, [(1, 1), (3, 1), (2, 0)], "the older word on the same one goes");
        keep_newest(&mut q, 3, (4, 5), |o| o.0 == 4);
        assert_eq!(q, [(3, 1), (2, 0), (4, 5)], "else the oldest");
    }

    /// What is held tells our loop when to look again, on our own clock, and is let go in that very tick.
    #[test]
    fn what_is_held_is_let_go_on_time() {
        let mut s = Session::new();
        let mut g = MockGame::new();
        s.on_net(FromNet::Joined { player_id: 1, players: vec![] });
        s.on_net(FromNet::Clock { offset_us: 5_000_000, rtt_us: 20_000 });
        s.tick(&mut g, 1_000_000);
        assert_eq!(s.next_held_us(), None);
        s.on_net(FromNet::Snapshot(vec![(2, 5_990_000, at(0.0, 0.0))]));
        // (Of a car's parts, as no other test looks at those of player 2's car 7.)
        s.held.push_back((6_040_000, 2, Event::VehicleStatus { id: 2, key: 7, doors_open: 1, doors_broken: 0, tyres: 0, windows: 0, body: 250, engine: 250 }));
        assert_eq!(s.next_held_us(), Some(1_040_000));
        s.tick(&mut g, 1_039_999);
        assert!(s.next_held_us().is_some());
        s.tick(&mut g, 1_040_000);
        assert_eq!(s.next_held_us(), None);
    }

    /// A shot waited behind what another player, on a slower link, did before it.
    #[test]
    fn what_is_due_first_goes_first_but_one_players_own_things_keep_their_order() {
        let mut s = Session::new();
        let ev = |key| Event::VehicleStatus { id: 0, key, doors_open: 0, doors_broken: 0, tyres: 0, windows: 0, body: 0, engine: 0 };
        for (at, by, key) in [(300, 1, 1), (80, 2, 2), (200, 1, 3), (300, 2, 4)] {
            s.hold(at, by, ev(key));
        }
        let order: Vec<(u64, Event)> = s.held.iter().map(|h| (h.0, h.2.clone())).collect();
        assert_eq!(order, [(80, ev(2)), (300, ev(1)), (300, ev(3)), (300, ev(4))]);
    }

    #[test]
    fn the_hosts_clock_is_said_now_and_then_and_when_it_jumps() {
        const S: u64 = 1_000_000;
        assert!(clock_is_news(None, 0, 107));
        assert!(!clock_is_news(Some((0, 107)), 10 * S, 112), "running on");
        assert!(clock_is_news(Some((0, 107)), 30 * S, 122), "time again");
        assert!(clock_is_news(Some((0, 107)), 10 * S, 600), "slept");
        assert!(clock_is_news(Some((0, 600)), 10 * S, 107), "an older save was loaded");
        assert!(!clock_is_news(Some((0, 1438)), 10 * S, 3), "midnight");
        assert!(!clock_is_news(Some((0, 107)), 4 * S, 107));
        assert!(clock_is_news(Some((0, 107)), 10 * S, 107), "held still by a mission");
    }

    /// Others in this process' tests use the queue of object states: these are known by their model.
    #[test]
    fn what_a_player_did_is_shown_when_their_body_gets_there() {
        let broken = |id| Event::WorldObject { id, model: 0xB40C_E400 + u32::from(id), pos: [0.0; 3], state: 1 };
        let seen = |id: u8| crate::game::OBJECTS_IN.lock().unwrap().iter().filter(|o| o.0 == 0xB40C_E400 + u32::from(id)).count();
        let mut s = Session::new();
        let mut g = MockGame::new();
        s.on_net(FromNet::Joined { player_id: 1, players: vec![(2, "friend".into())] });
        s.on_net(FromNet::Clock { offset_us: 0, rtt_us: 40_000 });
        s.tick(&mut g, 1_000_000);
        s.on_net(FromNet::Snapshot(vec![(2, 980_000, at(0.0, 10.0))]));
        s.on_net(FromNet::Event(broken(2)));
        s.on_net(FromNet::Event(broken(0))); // what was broken before we came: nobody is seen doing it
        assert_eq!((seen(2), seen(0)), (0, 1));
        // Drawn 100 ms late, and it took 20 ms to get here.
        s.tick(&mut g, 1_070_000);
        assert_eq!(seen(2), 0);
        s.tick(&mut g, 1_085_000);
        assert_eq!(seen(2), 1);
        // Nothing of an old session turns up in the next one.
        s.on_net(FromNet::Event(broken(2)));
        s.on_net(FromNet::Closed);
        s.tick(&mut g, 2_000_000);
        assert_eq!(seen(2), 1);
    }

    #[test]
    fn local_shots_go_out_only_when_joined_and_capped() {
        let shot = ([1.0, 2.0, 3.0], [0.0, 1.0, 0.0], 7u32);
        let mut out = Vec::new();
        assert_eq!(queue_shots(vec![shot; 3], false, &mut out), 3, "not joined: all dropped");
        assert!(out.is_empty());
        assert_eq!(queue_shots(vec![shot; 2], true, &mut out), 0);
        assert_eq!(out.len(), 2);
        assert!(matches!(out[0], ToNet::Shot { weapon: 7, .. }));
        out.clear();
        assert_eq!(queue_shots(vec![shot; MAX_SHOTS_PER_TICK + 4], true, &mut out), 4, "backlog over the cap");
        assert_eq!(out.len(), MAX_SHOTS_PER_TICK);
    }

    #[test]
    fn local_hits_go_out_only_when_joined_skip_self_and_are_capped() {
        let mut out = Vec::new();
        assert_eq!(queue_hits(vec![(2, 30); 3], None, &mut out), 3, "not joined: all dropped");
        assert!(out.is_empty());
        assert_eq!(queue_hits(vec![(2, 30), (1, 30), (3, 0), (0, 5), (4, 12)], Some(1), &mut out), 3, "self, zero damage, id 0");
        assert_eq!(out, vec![ToNet::Hit { target: 2, damage: 30 }, ToNet::Hit { target: 4, damage: 12 }]);
        out.clear();
        assert_eq!(queue_hits(vec![(2, 1); MAX_HITS_PER_TICK + 5], Some(1), &mut out), 5, "backlog over the cap");
        assert_eq!(out.len(), MAX_HITS_PER_TICK);
    }

    #[test]
    fn hits_on_us_reach_the_game() {
        let mut s = Session::new();
        s.on_net(FromNet::Joined { player_id: 1, players: vec![(2, "shooter".into())] });
        crate::game::REMOTE_HITS.lock().unwrap().clear();
        s.on_net(FromNet::Event(Event::Hit { id: 2, target: 1, damage: 40 }));
        s.on_net(FromNet::Event(Event::Hit { id: 2, target: 1, damage: 25 }));
        assert_eq!((s.hits_taken, s.damage_taken), (2, 65));
        let q: Vec<(u8, u16)> = std::mem::take(&mut *crate::game::REMOTE_HITS.lock().unwrap());
        assert_eq!(q, vec![(2, 40), (2, 25)]);
        assert!(s.summary().contains("hits sent 0 taken 2 (damage 65) dropped 0"));
    }

    fn car(key: u16) -> AmbientEntity {
        AmbientEntity { key, rot: [0.0, 0.0, 0.0, 1.0], ..Default::default() }
    }

    /// B111: the ambient outfit queues are process-wide statics; tests that touch them take turns.
    static AMBIENT_STATICS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn ambient_outfits_go_out_as_host_and_reach_the_game_after_a_host_change() {
        let _turn = AMBIENT_STATICS.lock().unwrap_or_else(|e| e.into_inner());
        crate::game::AMBIENT_OUTFITS_IN.lock().unwrap().clear();
        let mut s = Session::new();
        s.ambient.on = true;
        let mut g = MockGame::new();
        s.on_net(FromNet::Joined { player_id: 1, players: vec![] });
        s.on_net(FromNet::Event(Event::AmbientHost { id: 1 }));
        crate::game::AMBIENT_OUTFITS_OUT.lock().unwrap().extend((0..10u16).map(|k| (k, vec![[k as u32, 0]])));
        let sent = |out: &[ToNet]| out.iter().filter(|m| matches!(m, ToNet::AmbientOutfit { .. })).count();
        assert_eq!(sent(&s.tick(&mut g, 10_000)), MAX_AMBIENT_OUTFITS_PER_TICK, "a few per tick");
        assert_eq!(sent(&s.tick(&mut g, 20_000)), 2, "then the rest");
        // #2 takes over, and its first outfits arrive in the same batch as the AmbientHost event.
        s.on_net(FromNet::Event(Event::AmbientHost { id: 2 }));
        s.on_net(FromNet::Event(Event::AmbientOutfit { key: 7, items: vec![[1, 2]] }));
        crate::game::AMBIENT_OUTFITS_IN.lock().unwrap().insert(99, vec![]); // stale, from host #1's time
        s.tick(&mut g, 30_000);
        let inn = crate::game::AMBIENT_OUTFITS_IN.lock().unwrap().clone();
        assert_eq!(inn.get(&7), Some(&vec![[1, 2]]), "{inn:?}");
        assert!(s.summary().contains("ped outfits sent 10 received 1"), "{}", s.summary());
        // Not the host: our game's captures aren't sent.
        crate::game::AMBIENT_OUTFITS_OUT.lock().unwrap().push((3, vec![]));
        assert_eq!(sent(&s.tick(&mut g, 40_000)), 0);
        crate::game::AMBIENT_OUTFITS_OUT.lock().unwrap().clear();
        crate::game::AMBIENT_OUTFITS_IN.lock().unwrap().clear();
    }

    #[test]
    fn ambient_host_offers_once_reports_at_10_hz_and_hears_handover() {
        let _turn = AMBIENT_STATICS.lock().unwrap_or_else(|e| e.into_inner());
        use crate::core::mock::Call;
        let mut s = Session::new();
        s.ambient.on = true;
        let mut g = MockGame::new();
        g.ambient = (0..MAX_AMBIENT_REPORT as u16 + 24).map(car).collect();
        assert!(!s.tick(&mut g, 0).iter().any(|m| matches!(m, ToNet::AmbientOffer(_))), "not joined yet");
        s.on_net(FromNet::Joined { player_id: 1, players: vec![] });
        let out = s.tick(&mut g, 10_000);
        assert_eq!(out.iter().filter(|m| matches!(m, ToNet::AmbientOffer(true))).count(), 1);
        assert!(!s.tick(&mut g, 20_000).iter().any(|m| matches!(m, ToNet::AmbientOffer(_))), "once per join");
        // The server picks us.
        s.on_net(FromNet::Event(Event::AmbientHost { id: 1 }));
        let mut reports = 0;
        for t in (100_000..1_100_000).step_by(16_000) {
            for m in s.tick(&mut g, t) {
                if let ToNet::Ambient(v, at) = m {
                    assert_eq!((v.len(), at), (MAX_AMBIENT_REPORT, t), "capped, and as it was at that moment");
                    reports += 1;
                }
            }
        }
        assert_eq!(reports, 11, "every 96 ms, what 16 ms ticks have nearest to 100");
        assert!(g.calls.contains(&Call::AmbientHost { host: 1, is_me: true }));
        // Handover to #2: we stop reporting and pass #2's relays to the game.
        s.on_net(FromNet::Event(Event::AmbientHost { id: 2 }));
        s.on_net(FromNet::Ambient { server_time_us: 5, entities: vec![car(1), car(2)] });
        let out = s.tick(&mut g, 2_000_000);
        assert!(!out.iter().any(|m| matches!(m, ToNet::Ambient(..))));
        assert!(g.calls.contains(&Call::AmbientHost { host: 2, is_me: false }));
        assert_eq!(g.ambient_seen.len(), 2);
        // A new session: offer again, host unknown until the server says.
        s.on_net(FromNet::Joined { player_id: 3, players: vec![] });
        let out = s.tick(&mut g, 2_100_000);
        assert!(out.iter().any(|m| matches!(m, ToNet::AmbientOffer(true))));
        assert!(g.calls.ends_with(&[Call::AmbientHost { host: 0, is_me: false }]));
    }

    #[test]
    fn ambient_off_sends_nothing_and_ignores_relays() {
        let mut s = Session::new();
        let mut g = MockGame::new();
        g.ambient = vec![car(1)];
        s.on_net(FromNet::Joined { player_id: 1, players: vec![] });
        s.on_net(FromNet::Event(Event::AmbientHost { id: 1 }));
        s.on_net(FromNet::Ambient { server_time_us: 1, entities: vec![car(2)] });
        for t in (0..1_000_000).step_by(16_000) {
            assert!(!s.tick(&mut g, t).iter().any(|m| matches!(m, ToNet::Ambient(..) | ToNet::AmbientOffer(_))));
        }
        assert!(g.ambient_seen.is_empty());
    }

    #[test]
    fn has_other_players_tracks_connection_and_peers() {
        let mut s = Session::new();
        assert!(!s.has_other_players(), "connecting");
        s.on_net(FromNet::Joined { player_id: 1, players: vec![] });
        assert!(!s.has_other_players(), "hosting alone");
        s.on_net(FromNet::Event(Event::Join { id: 2, name: "friend".into() }));
        assert!(s.has_other_players(), "friend joined");
        s.on_net(FromNet::Event(Event::Leave { id: 2 }));
        assert!(!s.has_other_players(), "friend left");
        s.on_net(FromNet::Joined { player_id: 2, players: vec![(1, "host".into())] });
        assert!(s.has_other_players(), "joined host");
        s.on_net(FromNet::Closed);
        assert!(!s.has_other_players(), "connection closed");
    }
}
