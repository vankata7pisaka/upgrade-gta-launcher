//! A137/A140: the server tells 0.0.79+ clients every player's PvP state (Event::PvpState), on join and on each
//! change, and never sends it to older clients (their decoders refuse unknown events). Harness as in session.rs.

use std::net::SocketAddr;

use revived_net::proto::{pvp_flags as f, Event, Packet, PlayerState};
use revived_net::{ClientConfig, ClientLink, LinkEvent};
use revived_server::{Config, Server, TICK_US};

const V: [u16; 3] = [0, 0, 79];

fn addr(n: u16) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], 40000 + n))
}

fn cfg(name: &str, version: [u16; 3]) -> ClientConfig {
    ClientConfig { name: name.into(), password: String::new(), version, exe_sha256: [7; 32] }
}

struct Client {
    link: ClientLink,
    addr: SocketAddr,
    events: Vec<LinkEvent>,
    /// Drop every packet to or from this client while set.
    cut: bool,
}

struct World {
    server: Server,
    clients: Vec<Client>,
    now: u64,
    /// Packets in flight: (to client index or None = server, from, packet).
    wire: Vec<(Option<usize>, SocketAddr, Packet)>,
    /// Chance of dropping each packet, both ways.
    loss: f64,
    rng: u64,
}

impl World {
    fn new(c: Config) -> Self {
        Self { server: Server::new(c, V), clients: Vec::new(), now: 1_000_000, wire: Vec::new(), loss: 0.0, rng: 0x9E37_79B9_7F4A_7C15 }
    }

    fn add(&mut self, c: ClientConfig) -> usize {
        let n = self.clients.len();
        self.clients.push(Client { link: ClientLink::new(c), addr: addr(n as u16), events: Vec::new(), cut: false });
        n
    }

    fn put(&mut self, to: Option<usize>, from: SocketAddr, p: Packet) {
        // xorshift, deterministic so a failure reproduces.
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        if ((self.rng % 1_000_000) as f64) < self.loss * 1e6 {
            return;
        }
        // Every packet goes through a real encode/decode.
        let p = Packet::decode(&p.encode().unwrap()).unwrap();
        self.wire.push((to, from, p));
    }

    fn deliver(&mut self) {
        while !self.wire.is_empty() {
            let batch = std::mem::take(&mut self.wire);
            for (to, from, p) in batch {
                match to {
                    None => {
                        let ci = self.clients.iter().position(|c| c.addr == from).unwrap();
                        if self.clients[ci].cut {
                            continue;
                        }
                        for (q, a) in self.server.handle(p, from, self.now) {
                            let ci = self.clients.iter().position(|c| c.addr == a).unwrap();
                            let sa = addr(999);
                            self.put(Some(ci), sa, q);
                        }
                    }
                    Some(ci) => {
                        if self.clients[ci].cut {
                            continue;
                        }
                        let (out, evs) = self.clients[ci].link.receive(p, self.now);
                        self.clients[ci].events.extend(evs);
                        let a = self.clients[ci].addr;
                        for q in out {
                            self.put(None, a, q);
                        }
                    }
                }
            }
        }
    }

    /// One 50 ms step: clients poll and send state, server ticks.
    fn step(&mut self, state_of: impl Fn(usize, u64) -> Option<PlayerState>) {
        self.now += TICK_US;
        for ci in 0..self.clients.len() {
            let (out, ev) = self.clients[ci].link.poll(self.now);
            self.clients[ci].events.extend(ev);
            let a = self.clients[ci].addr;
            for q in out {
                self.put(None, a, q);
            }
            if let Some(s) = state_of(ci, self.now) {
                if let Some(q) = self.clients[ci].link.send_state(s, self.now) {
                    self.put(None, a, q);
                }
            }
        }
        self.deliver();
        let out = self.server.tick(self.now);
        for (q, a) in out {
            let ci = self.clients.iter().position(|c| c.addr == a).unwrap();
            self.put(Some(ci), addr(999), q);
        }
        self.deliver();
    }

    fn run(&mut self, steps: usize) {
        for _ in 0..steps {
            self.step(|ci, t| Some(walker(ci, t)));
        }
    }
}

fn walker(ci: usize, t: u64) -> PlayerState {
    PlayerState { pos: [ci as f64 * 100.0 + t as f64 / 1e6, 0.0, 10.0], ..Default::default() }
}

fn states(c: &Client) -> Vec<(u8, u8, u8)> {
    c.events
        .iter()
        .filter_map(|e| match e {
            LinkEvent::Event(Event::PvpState { id, flags, team }) => Some((*id, *flags, *team)),
            _ => None,
        })
        .collect()
}

fn latest(c: &Client, id: u8) -> Option<u8> {
    states(c).iter().rev().find(|s| s.0 == id).map(|s| s.1)
}

fn chat(w: &mut World, ci: usize, text: &str) {
    w.clients[ci].link.send_event(Event::Chat { id: 0, text: text.into() });
}

#[test]
fn joiners_get_everyones_state_and_changes_follow() {
    let mut w = World::new(Config::default());
    let a = w.add(cfg("alice", V));
    let b = w.add(cfg("bob", V));
    w.run(40);
    // Default rule "on": both active, rule 2, no team; each knows both players (itself included).
    for c in [a, b] {
        for id in [1u8, 2] {
            let fl = latest(&w.clients[c], id).expect("state for every player");
            assert_eq!(fl & f::ACTIVE, f::ACTIVE);
            assert_eq!(f::rule(fl), 2);
        }
    }
    let before = states(&w.clients[b]).len();
    w.run(20);
    assert_eq!(states(&w.clients[b]).len(), before, "no resend without a change");
    chat(&mut w, a, "/passive");
    w.run(20);
    let fl = latest(&w.clients[b], 1).unwrap();
    assert_eq!(fl & (f::ACTIVE | f::PASSIVE), f::PASSIVE, "bob sees alice passive");
    chat(&mut w, a, "/pvp");
    w.run(20);
    let fl = latest(&w.clients[b], 1).unwrap();
    assert_eq!(fl & f::COUNTDOWN, f::COUNTDOWN, "countdown out of passive");
    w.run(31 * 20);
    let fl = latest(&w.clients[b], 1).unwrap();
    assert_eq!(fl & (f::ACTIVE | f::PASSIVE | f::COUNTDOWN), f::ACTIVE, "active once the countdown ends");
}

#[test]
fn older_clients_never_get_it() {
    let mut w = World::new(Config::default());
    let old = w.add(cfg("old", [0, 0, 78]));
    let new = w.add(cfg("new", V));
    w.run(40);
    assert!(states(&w.clients[old]).is_empty());
    assert_eq!(states(&w.clients[new]).len(), 2);
    // The old client still works: it got the other player's Join.
    assert!(w.clients[old].events.iter().any(|e| matches!(e, LinkEvent::Event(Event::Join { id: 2, .. }))));
}

#[test]
fn status_answer_lists_the_server() {
    let mut c = Config::default();
    c.name = "Test nights".into();
    c.tags = vec!["freeroam".into()];
    c.password = "pw".into();
    let mut w = World::new(c);
    let now = w.now;
    let info = w.server.info(now);
    assert_eq!((info.name.as_str(), info.players, info.max_players, info.password, info.pvp), ("Test nights", 0, 16, true, 2));
    let (nonce, back) = revived_net::proto::info::ServerInfo::parse(&info.answer(42)).unwrap();
    assert_eq!((nonce, back), (42, info));
}
