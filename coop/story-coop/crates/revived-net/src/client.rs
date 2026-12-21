//! `ClientLink`: the client side of a session (Hello → Challenge → Welcome, then State, Ping and
//! events). No I/O and no clock: the caller passes times in µs and sends the packets it returns.
//! Shared by revived-bot and the client DLL's net thread.

use revived_proto::{password_hash, AmbientEntity, Event, Header, Message, Packet, PlayerState, RefuseReason, SnapshotEntry, MAX_AMBIENT_PER_MSG};

use crate::{ClockSync, Connection};

/// Hello is resent this often until the server answers.
pub const HELLO_RESEND_US: u64 = 500_000;
/// A Ping goes out this often once joined (docs/protocol.md kind 7).
pub const PING_EVERY_US: u64 = 1_000_000;
/// The first ones follow each other quickly: one slow first Pong put the clock off by half of what it was late, and
/// the world moved unevenly while that was made good.
const FIRST_PINGS: u8 = 8;
const FIRST_PING_EVERY_US: u64 = 100_000;
/// Give up on a server silent this long (joining or joined).
pub const SERVER_TIMEOUT_US: u64 = 10_000_000;

#[derive(Clone, Debug)]
pub struct ClientConfig {
    pub name: String,
    /// Empty when the server has no password.
    pub password: String,
    /// ReVIved version, `[0, milestone, n]`.
    pub version: [u16; 3],
    /// SHA-256 of the title exe (larp.exe), for the server's build check.
    pub exe_sha256: [u8; 32],
}

#[derive(Clone, Debug, PartialEq)]
pub enum LinkState {
    Connecting,
    Joined { player_id: u8 },
    Refused { reason: RefuseReason, text: String },
    /// Server said Bye, or went silent for `SERVER_TIMEOUT_US`.
    Closed,
}

/// What the caller should act on after `receive` or `poll`.
#[derive(Clone, Debug, PartialEq)]
pub enum LinkEvent {
    Joined { player_id: u8, players: Vec<(u8, String)> },
    Refused { reason: RefuseReason, text: String },
    /// Other players' states. The server splits one tick into batches of up to 7 players, so a
    /// snapshot can be passed on out of order: each entry is kept only if it is newer
    /// (`server_time_us` less its age) than anything already passed on for that player (B97). Per player, times
    /// only go forward.
    Snapshot { server_time_us: u64, players: Vec<SnapshotEntry> },
    Event(Event),
    /// B99: the ambient host's vehicles and peds near us, one message of a relay (a relay can take
    /// several). Messages from an older relay than one already passed on are dropped.
    Ambient { server_time_us: u64, entities: Vec<AmbientEntity> },
    Closed,
}

pub struct ClientLink {
    cfg: ClientConfig,
    state: LinkState,
    salt: Option<[u8; 16]>,
    conn: Connection,
    clock: ClockSync,
    last_hello_us: Option<u64>,
    last_ping_us: Option<u64>,
    pings: u8,
    last_heard_us: Option<u64>,
    started_us: Option<u64>,
    /// Per player id: when the newest state passed on was true (server time, B97).
    peer_time: [Option<u64>; 256],
    /// `time_us` of the newest Ambient relay passed on (B99).
    ambient_time: Option<u64>,
}

impl ClientLink {
    pub fn new(cfg: ClientConfig) -> Self {
        Self {
            cfg,
            state: LinkState::Connecting,
            salt: None,
            conn: Connection::new(0),
            clock: ClockSync::new(),
            last_hello_us: None,
            last_ping_us: None,
            pings: 0,
            last_heard_us: None,
            started_us: None,
            peer_time: [None; 256],
            ambient_time: None,
        }
    }

    pub fn state(&self) -> &LinkState {
        &self.state
    }

    pub fn player_id(&self) -> Option<u8> {
        match self.state {
            LinkState::Joined { player_id } => Some(player_id),
            _ => None,
        }
    }

    pub fn clock(&self) -> &ClockSync {
        &self.clock
    }

    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    fn hello(&self) -> Packet {
        let password_hash = match &self.salt {
            Some(salt) => password_hash(&self.cfg.password, salt),
            None => [0; 32],
        };
        raw(Message::Hello {
            name: self.cfg.name.clone(),
            password_hash,
            version: self.cfg.version,
            exe_sha256: self.cfg.exe_sha256,
        })
    }

    /// Timers: Hello resends while connecting, Ping while joined, and the silence timeout.
    /// Call every frame or tick; returns packets to send.
    pub fn poll(&mut self, now_us: u64) -> (Vec<Packet>, Option<LinkEvent>) {
        self.conn.set_now(now_us);
        let ping_every = if self.pings < FIRST_PINGS { FIRST_PING_EVERY_US } else { PING_EVERY_US };
        let started = *self.started_us.get_or_insert(now_us);
        let heard = self.last_heard_us.unwrap_or(started);
        let mut out = Vec::new();
        match self.state {
            LinkState::Connecting | LinkState::Joined { .. } if now_us.saturating_sub(heard) > SERVER_TIMEOUT_US => {
                self.state = LinkState::Closed;
                return (out, Some(LinkEvent::Closed));
            }
            LinkState::Connecting if self.last_hello_us.is_none_or(|t| now_us.saturating_sub(t) >= HELLO_RESEND_US) => {
                self.last_hello_us = Some(now_us);
                out.push(self.hello());
            }
            LinkState::Joined { .. } if self.last_ping_us.is_none_or(|t| now_us.saturating_sub(t) >= ping_every) => {
                self.last_ping_us = Some(now_us);
                self.pings = self.pings.saturating_add(1);
                out.push(self.conn.build(Message::Ping { t0: now_us }));
            }
            _ => {}
        }
        (out, None)
    }

    /// The local player's state, to send at the tick rate. `None` until joined. `at_us` is when the game had it, not
    /// when it is sent: the few ms between the two vary, and at speed each is several centimetres.
    pub fn send_state(&mut self, state: PlayerState, at_us: u64) -> Option<Packet> {
        self.player_id()?;
        let msg = Message::State { client_time_us: at_us, state };
        self.conn.say_twice(&msg);
        Some(self.conn.build(msg))
    }

    /// B99: our ambient entities as host, split into messages of [`MAX_AMBIENT_PER_MSG`]. Empty until
    /// joined. `at_us` as in [`Self::send_state`].
    pub fn send_ambient(&mut self, entities: &[AmbientEntity], at_us: u64) -> Vec<Packet> {
        if self.player_id().is_none() {
            return Vec::new();
        }
        let sound: Vec<AmbientEntity> = entities.iter().filter(|e| e.is_finite()).copied().collect();
        sound
            .chunks(MAX_AMBIENT_PER_MSG)
            .map(|c| {
                let msg = Message::Ambient { time_us: at_us, entities: c.to_vec() };
                self.conn.say_twice(&msg);
                self.conn.build(msg)
            })
            .collect()
    }

    /// The next packet that is due, if any; call it until there is none. One for events queued since the last packet:
    /// they don't wait for the next state. Or one that says the server's are here, if none has. Or, on a link that loses
    /// packets, what was said a moment ago (see [`Connection::say_twice`]).
    pub fn flush(&mut self, now_us: u64) -> Option<Packet> {
        self.player_id()?;
        self.conn.set_now(now_us);
        if let Some(p) = self.conn.build_again() {
            return Some(p);
        }
        (self.conn.events_unsent() || self.conn.ack_due()).then(|| self.conn.build(Message::Events))
    }

    /// Queues a reliable event (Chat, ...). It rides on the next packets until acked.
    pub fn send_event(&mut self, ev: Event) {
        self.conn.send_event(ev);
    }

    /// A Bye to send when leaving. The link is closed afterwards.
    pub fn bye(&mut self) -> Packet {
        let p = if self.player_id().is_some() { self.conn.build(Message::Bye { reason: 0 }) } else { raw(Message::Bye { reason: 0 }) };
        self.state = LinkState::Closed;
        p
    }

    /// A Bye that can be sent later without the link (B92 clean leave): numbered `PARTING_AHEAD`
    /// past the next packet, so the server still takes it after up to that many more packets. The
    /// client core refreshes it while joined and sends it from `DLL_PROCESS_DETACH`, when the net
    /// thread is already gone. `None` until joined.
    pub fn parting_bye(&self) -> Option<Packet> {
        self.player_id()?;
        Some(self.conn.build_detached(Message::Bye { reason: 0 }, PARTING_AHEAD))
    }

    /// Takes in a packet from the server. Returns what happened and packets to send right away.
    pub fn receive(&mut self, p: Packet, now_us: u64) -> (Vec<Packet>, Vec<LinkEvent>) {
        self.conn.set_now(now_us);
        let mut out = Vec::new();
        let mut evs = Vec::new();
        match (&self.state, p.msg) {
            (LinkState::Connecting, Message::Challenge { salt }) => {
                self.last_heard_us = Some(now_us);
                self.salt = Some(salt);
                self.last_hello_us = Some(now_us);
                out.push(self.hello());
            }
            (LinkState::Connecting, Message::Refuse { reason, text }) => {
                self.state = LinkState::Refused { reason, text: text.clone() };
                evs.push(LinkEvent::Refused { reason, text });
            }
            // A Welcome while joined with a different session: the server started over (it took
            // a late Hello for a restart). Start over with it.
            (LinkState::Connecting, Message::Welcome { player_id, players, .. })
            | (LinkState::Joined { .. }, Message::Welcome { player_id, players, .. })
                if p.header.session != self.conn.session || self.state == LinkState::Connecting =>
            {
                self.last_heard_us = Some(now_us);
                // The server starts a fresh Connection for us at Welcome; so do we.
                self.conn = Connection::new(p.header.session);
                self.conn.set_now(now_us);
                // Another session can be another server, with another clock.
                self.clock = ClockSync::new();
                self.pings = 0;
                self.peer_time = [None; 256];
                self.ambient_time = None;
                self.state = LinkState::Joined { player_id };
                evs.push(LinkEvent::Joined { player_id, players });
                // The first of what a new player is told comes with it. Left to be sent again, all of it was a round trip
                // later.
                let welcome = Packet { header: p.header, events: p.events, msg: Message::Events };
                evs.extend(self.conn.receive(welcome).into_iter().flat_map(|r| r.events).map(LinkEvent::Event));
                self.last_ping_us = Some(now_us);
                out.push(self.conn.build(Message::Ping { t0: now_us }));
            }
            (LinkState::Joined { .. }, msg) => {
                if p.header.session != self.conn.session {
                    return (out, evs);
                }
                if msg == (Message::Bye { reason: BYE_UNKNOWN }) {
                    self.state = LinkState::Closed;
                    evs.push(LinkEvent::Closed);
                    return (out, evs);
                }
                // Same-session Welcome resent after we joined (our first packets were lost): it
                // goes through `receive` like any packet and is otherwise ignored.
                let pkt = Packet { header: p.header, events: p.events, msg };
                let Some(r) = self.conn.receive(pkt) else { return (out, evs) };
                self.last_heard_us = Some(now_us);
                evs.extend(r.events.into_iter().map(LinkEvent::Event));
                match r.msg {
                    Message::Pong { t0, t1 } => self.clock.add(t0, t1, now_us),
                    Message::Snapshot { server_time_us, players } => {
                        // Not "newest packet only": a late batch of the same (or an older) tick
                        // still carries the newest state of the players in it (B97). By the state's own time: one
                        // message can hold several of one player's, and the same one comes more than once.
                        let fresh: Vec<SnapshotEntry> = players
                            .into_iter()
                            .filter(|e| {
                                let at = server_time_us.saturating_sub(u64::from(e.age_us));
                                let t = &mut self.peer_time[e.id as usize];
                                let keep = t.is_none_or(|old| at > old);
                                if keep {
                                    *t = Some(at);
                                }
                                keep
                            })
                            .collect();
                        // An empty snapshot (nobody else on) only from the newest packet, as before.
                        if !fresh.is_empty() || r.newest {
                            evs.push(LinkEvent::Snapshot { server_time_us, players: fresh });
                        }
                    }
                    Message::Ambient { time_us, entities } => {
                        // Each message carries the time of its own reports, so one that was overtaken still counts;
                        // only one from another age (a restarted server) doesn't.
                        if self.ambient_time.is_none_or(|t| time_us.saturating_add(1_000_000) >= t) {
                            self.ambient_time = Some(self.ambient_time.map_or(time_us, |t| t.max(time_us)));
                            evs.push(LinkEvent::Ambient { server_time_us: time_us, entities });
                        }
                    }
                    Message::Bye { .. } => {
                        self.state = LinkState::Closed;
                        evs.push(LinkEvent::Closed);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        (out, evs)
    }
}

/// The reason in a server's Bye to somebody it doesn't know: it was started again, or has taken them for gone. Named with
/// the session they think they are in, and outside its numbering.
pub const BYE_UNKNOWN: u8 = 2;

/// How far ahead `parting_bye` numbers its packet (well inside half the u16 sequence space).
pub const PARTING_AHEAD: u16 = 4096;

/// A packet outside any session (Hello, Challenge, Refuse, a Bye before joining).
pub fn raw(msg: Message) -> Packet {
    Packet { header: Header::default(), events: Vec::new(), msg }
}
