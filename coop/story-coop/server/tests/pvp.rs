//! B129: the PvP rule and passive mode in the server's hit path, end to end through real links (P3.2). Harness as
//! in session.rs.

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

fn hits(c: &Client) -> Vec<(u8, u8, u16)> {
    c.events
        .iter()
        .filter_map(|e| match e {
            LinkEvent::Event(Event::Hit { id, target, damage }) => Some((*id, *target, *damage)),
            _ => None,
        })
        .collect()
}

fn server_chat(c: &Client) -> Vec<String> {
    c.events
        .iter()
        .filter_map(|e| match e {
            LinkEvent::Event(Event::Chat { id: 0, text }) => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn player_chat(c: &Client) -> Vec<String> {
    c.events
        .iter()
        .filter_map(|e| match e {
            LinkEvent::Event(Event::Chat { id, text }) if *id != 0 => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn say(w: &mut World, who: usize, text: &str) {
    w.clients[who].link.send_event(Event::Chat { id: 0, text: text.into() });
    w.run(3);
}

/// `shooter` (a bot) reports one hit on player id `target`.
fn shoot(w: &mut World, shooter: usize, target: u8) {
    w.clients[shooter].link.send_event(Event::Hit { id: 0, target, damage: 30 });
    w.run(3);
}

fn two(c: Config) -> World {
    let mut w = World::new(c);
    w.add(cfg("bot", ""));
    w.add(cfg("alice", ""));
    w.run(5);
    w
}

/// The task's check: a bot's hit on a passive player is refused; the player's own /passive never reaches the chat.
#[test]
fn bot_hit_on_a_passive_player_is_refused() {
    let mut w = two(Config::default());
    shoot(&mut w, 0, 2);
    assert_eq!(hits(&w.clients[1]), vec![(1, 2, 30)], "rule on: delivered");
    say(&mut w, 1, "/passive");
    assert!(server_chat(&w.clients[1]).iter().any(|t| t.starts_with("Passive mode on")));
    assert!(server_chat(&w.clients[0]).iter().any(|t| t == "alice is in passive mode."));
    assert!(player_chat(&w.clients[0]).is_empty(), "the command is not relayed as chat");
    let dropped = w.server.combat.hits_dropped;
    shoot(&mut w, 0, 2);
    assert_eq!(hits(&w.clients[1]).len(), 1, "refused while alice is passive");
    assert_eq!(w.server.combat.hits_dropped, dropped + 1);
    assert_eq!(w.server.pvp.stats.refused_passive, 1);
    // Leaving passive: still protected for 30 s, then hits land again.
    say(&mut w, 1, "/pvp");
    shoot(&mut w, 0, 2);
    assert_eq!(hits(&w.clients[1]).len(), 1, "countdown still running");
    w.run(600); // 30 s
    shoot(&mut w, 0, 2);
    assert_eq!(hits(&w.clients[1]).len(), 2);
}

#[test]
fn rule_off_refuses_every_player_hit() {
    let mut w = two(Config { pvp: revived_server::pvp::Rule::Off, ..Config::default() });
    shoot(&mut w, 0, 2);
    shoot(&mut w, 1, 1);
    assert!(hits(&w.clients[0]).is_empty() && hits(&w.clients[1]).is_empty());
    assert_eq!(w.server.pvp.stats.refused_rule_off, 2);
}

#[test]
fn opt_in_players_start_passive() {
    let mut w = two(Config { pvp: revived_server::pvp::Rule::OptIn, ..Config::default() });
    shoot(&mut w, 0, 2);
    assert!(hits(&w.clients[1]).is_empty());
    say(&mut w, 0, "/pvp");
    say(&mut w, 1, "/pvp");
    w.run(600);
    shoot(&mut w, 0, 2);
    assert_eq!(hits(&w.clients[1]), vec![(1, 2, 30)]);
}

/// After hurting a player, /passive is refused for 2 minutes; a quick rejoin doesn't clear that.
#[test]
fn a_shooter_cannot_hide_in_passive_mode() {
    let mut w = two(Config::default());
    shoot(&mut w, 0, 2);
    say(&mut w, 0, "/passive");
    assert!(server_chat(&w.clients[0]).iter().any(|t| t.contains("unlocks in")));
    shoot(&mut w, 0, 2);
    assert_eq!(hits(&w.clients[1]).len(), 2, "the shooter is still PvP-active");
}

#[test]
fn teammates_cannot_hurt_each_other() {
    let mut w = two(Config { pvp: revived_server::pvp::Rule::Teams, ..Config::default() });
    say(&mut w, 0, "/team 1");
    say(&mut w, 1, "/team 1");
    shoot(&mut w, 0, 2);
    assert!(hits(&w.clients[1]).is_empty());
    say(&mut w, 1, "/team 2");
    shoot(&mut w, 0, 2);
    assert_eq!(hits(&w.clients[1]).len(), 1);
}

#[test]
fn other_slash_chat_is_still_relayed() {
    let mut w = two(Config::default());
    say(&mut w, 0, "/tp 1 2 3");
    assert_eq!(player_chat(&w.clients[1]), vec!["/tp 1 2 3".to_string()]);
}
