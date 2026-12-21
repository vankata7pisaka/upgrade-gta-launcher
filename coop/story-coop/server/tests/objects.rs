//! B124: world object states (A123, Event 20) on the server: kept for joiners and restarted clients, paced so
//! they never hold up what players do, and the oldest dropped first past MAX_OBJECTS. Harness as in session.rs.

use std::net::SocketAddr;

use revived_net::proto::{Event, Packet, PlayerState};
use revived_net::{ClientConfig, ClientLink, LinkEvent};
use revived_server::{Config, Server, TICK_US};

const V: [u16; 3] = [0, 0, 1];

fn addr(n: u16) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], 40000 + n))
}

fn cfg(name: &str, password: &str) -> ClientConfig {
    ClientConfig { name: name.into(), password: password.into(), version: V, exe_sha256: [7; 32] }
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


fn objects(c: &Client) -> Vec<(u32, [f32; 3], u8)> {
    c.events
        .iter()
        .filter_map(|e| match e {
            LinkEvent::Event(Event::WorldObject { model, pos, state, .. }) => Some((*model, *pos, *state)),
            _ => None,
        })
        .collect()
}

fn outfits(c: &Client) -> Vec<(u8, Vec<[u32; 2]>)> {
    c.events
        .iter()
        .filter_map(|e| match e {
            LinkEvent::Event(Event::Outfit { id, items }) => Some((*id, items.clone())),
            _ => None,
        })
        .collect()
}

/// Object `n` of the test world: its own model, a place on a 1 m grid.
fn obj(n: u32) -> (u32, [f32; 3]) {
    (0x1000 + n, [n as f32, -(n as f32), 7.5])
}

/// `who` reports objects `range` as broken, as fast as the server's per-player rate (20/s, burst 80) takes them.
fn report(w: &mut World, who: usize, range: std::ops::Range<u32>) {
    let mut n = range.start;
    while n < range.end {
        // 1 per 50 ms step is the refill rate; the first 80 go at once.
        let k = if n == range.start { 80.min(range.end - n) } else { 1 };
        for i in n..n + k {
            let (model, pos) = obj(i);
            w.clients[who].link.send_event(Event::WorldObject { id: 0, model, pos, state: 1 });
        }
        n += k;
        w.run(1);
    }
    w.run(4);
}

/// A joiner gets the 300 newest object states, but they never hold up what players do: the other players'
/// outfits (and anything else urgent) arrive within the first 100 ms as before A123.
#[test]
fn joiners_objects_do_not_hold_up_outfits() {
    let mut w = World::new(Config::default());
    let a = w.add(cfg("alice", ""));
    w.run(3);
    w.clients[a].link.send_event(Event::Outfit { id: 0, items: vec![[5, 6]] });
    report(&mut w, a, 0..340);
    let c = w.add(cfg("carol", ""));
    w.run(2);
    assert_eq!(outfits(&w.clients[c]), vec![(1, vec![[5, 6]])], "alice's outfit within 100 ms of joining");
    // A chat sent now is not stuck behind the object backlog either.
    w.clients[a].link.send_event(Event::Chat { id: 0, text: "hi".into() });
    w.run(3);
    assert!(w.clients[c].events.iter().any(|e| matches!(e, LinkEvent::Event(Event::Chat { text, .. }) if text == "hi")));
    w.run(200);
    let got = objects(&w.clients[c]);
    assert_eq!(got.len(), 300, "at most 300 for a joiner");
    let mut models: Vec<u32> = got.iter().map(|o| o.0).collect();
    models.sort();
    models.dedup();
    assert_eq!(models, (40..340).map(|n| obj(n).0).collect::<Vec<_>>(), "the 300 newest");
}

/// A client that restarts (new session, same address and name) gets the object states again.
#[test]
fn restarted_client_gets_object_states_again() {
    let mut w = World::new(Config::default());
    let a = w.add(cfg("alice", ""));
    let b = w.add(cfg("bob", ""));
    w.run(3);
    report(&mut w, a, 0..5);
    assert_eq!(objects(&w.clients[b]).len(), 5);
    w.clients[b].link = ClientLink::new(cfg("bob", ""));
    w.clients[b].events.clear();
    w.run(10);
    assert_eq!(w.clients[b].link.player_id(), Some(2));
    assert_eq!(objects(&w.clients[b]).len(), 5, "the restarted game is a fresh world");
    // Nothing goes back to the reporter.
    assert!(objects(&w.clients[a]).is_empty());
}

/// Past MAX_OBJECTS the oldest report goes first, never the one just made (the map's key order is by model
/// hash, so popping its first entry could drop the newest).
#[test]
fn the_oldest_object_goes_first() {
    let mut w = World::new(Config::default());
    let a = w.add(cfg("alice", ""));
    w.run(3);
    let max = revived_server::MAX_OBJECTS as u32;
    report(&mut w, a, 1..max + 1);
    // Model 0x1000 is below every other: under the old eviction it would be dropped on arrival.
    report(&mut w, a, 0..1);
    let late = w.add(cfg("late", ""));
    w.run(250);
    let got = objects(&w.clients[late]);
    assert_eq!(got.len(), 300);
    assert!(got.iter().any(|o| o.0 == obj(0).0), "the newest report is kept and sent");
    assert!(!got.iter().any(|o| o.0 == obj(1).0), "the oldest was dropped");
    assert_eq!(w.server.objects.len(), revived_server::MAX_OBJECTS);
}

/// A second report of the same object adds its bits (broken, then looted) and keeps one entry.
#[test]
fn object_states_merge_by_place() {
    let mut w = World::new(Config::default());
    let a = w.add(cfg("alice", ""));
    let b = w.add(cfg("bob", ""));
    w.run(3);
    let (model, pos) = obj(7);
    w.clients[a].link.send_event(Event::WorldObject { id: 0, model, pos, state: 1 });
    w.run(2);
    w.clients[b].link.send_event(Event::WorldObject { id: 0, model, pos, state: 2 | 0x80 });
    w.run(2);
    assert_eq!(objects(&w.clients[a]), vec![(model, pos, 2)], "relayed with only the known bits");
    let c = w.add(cfg("carol", ""));
    w.run(6);
    assert_eq!(objects(&w.clients[c]), vec![(model, pos, 3)]);
}

/// Under 10% loss both ways a joiner still gets every one of the 300 states exactly once.
#[test]
fn joiners_objects_survive_packet_loss_exactly_once() {
    let mut w = World::new(Config::default());
    let a = w.add(cfg("alice", ""));
    w.run(3);
    report(&mut w, a, 0..320);
    w.loss = 0.10;
    let c = w.add(cfg("carol", ""));
    w.run(400);
    let mut got: Vec<u32> = objects(&w.clients[c]).iter().map(|o| o.0).collect();
    got.sort();
    assert_eq!(got, (20..320).map(|n| obj(n).0).collect::<Vec<_>>());
}
