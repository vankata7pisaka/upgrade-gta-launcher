//! How soon what happens gets to the other player: the real server and the real client link over a made-up link.
//! Run with `--nocapture` for the numbers.

use revived_net::proto::{AmbientEntity, AmbientKind, Event, Packet, PlayerState};
use revived_net::{ClientConfig, ClientLink, LinkEvent};
use revived_server::{Config, Server, TICK_US};
use std::net::SocketAddr;

const VER: [u16; 3] = [0, 8, 0];

struct Link {
    /// One-way, and up to this much more (µs).
    lag: (u64, u64),
    /// One packet in this many is lost (0: none).
    loss: u64,
    seed: u64,
}

impl Link {
    fn random(&mut self, n: u64) -> u64 {
        self.seed = self.seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (self.seed >> 33) % n
    }

    /// When a packet sent at `now` arrives, if it does.
    fn carry(&mut self, now: u64) -> Option<u64> {
        let lost = self.loss > 0 && self.random(self.loss) == 0;
        let t = now + self.lag.0 + self.random(self.lag.1.max(1));
        (!lost).then_some(t)
    }
}

struct Player {
    link: ClientLink,
    addr: SocketAddr,
    wire: Link,
    up: Vec<(u64, Packet)>,
    down: Vec<(u64, Packet)>,
    heard: Vec<(u64, Event)>,
    /// Says where they are 30 times a second; a game that is loading doesn't.
    playing: bool,
}

impl Player {
    fn new(name: &str, port: u16, wire: Link, playing: bool) -> Self {
        let cfg = ClientConfig { name: name.into(), password: String::new(), version: VER, exe_sha256: [0; 32] };
        Player { link: ClientLink::new(cfg), addr: SocketAddr::from(([127, 0, 0, 1], port)), wire, up: vec![], down: vec![], heard: vec![], playing }
    }

    /// What the net thread does in one round of its loop.
    fn step(&mut self, now: u64) {
        let mut out = self.link.poll(now).0;
        for (_, p) in take_due(&mut self.down, now) {
            let (o, evs) = self.link.receive(p, now);
            out.extend(o);
            self.heard.extend(evs.into_iter().filter_map(|e| if let LinkEvent::Event(e) = e { Some((now, e)) } else { None }));
        }
        if self.playing && now % 33_000 == 0 {
            out.extend(self.link.send_state(PlayerState::default(), now));
        }
        while let Some(p) = self.link.flush(now) {
            out.push(p);
        }
        for p in out {
            self.up.extend(self.wire.carry(now).map(|t| (t, p)));
        }
    }
}

fn take_due(q: &mut Vec<(u64, Packet)>, now: u64) -> Vec<(u64, Packet)> {
    let (due, wait) = std::mem::take(q).into_iter().partition(|(t, _)| *t <= now);
    *q = wait;
    due
}

struct Game {
    srv: Server,
    players: Vec<Player>,
    now: u64,
    /// Bytes sent to the second player.
    bytes: usize,
}

impl Game {
    fn new() -> Self {
        let srv = Server::new(Config { story_coop: true, ambient: true, ..Config::default() }, VER);
        let host = Player::new("host", 1, Link { lag: (300, 0), loss: 0, seed: 1 }, true);
        Game { srv, players: vec![host], now: 0, bytes: 0 }
    }

    fn step(&mut self) {
        self.now += 1_000;
        let now = self.now;
        let mut out = Vec::new();
        for p in &mut self.players {
            p.step(now);
            for (_, packet) in take_due(&mut p.up, now) {
                out.extend(self.srv.handle(packet, p.addr, now));
            }
        }
        out.extend(self.srv.flush(now));
        if now % TICK_US == 0 {
            out.extend(self.srv.tick(now));
        }
        for (packet, to) in out {
            let Some(p) = self.players.iter_mut().find(|p| p.addr == to) else { continue };
            if to.port() == 2 {
                self.bytes += packet.encode().unwrap().len() + 28;
            }
            p.down.extend(p.wire.carry(now).map(|t| (t, packet)));
        }
    }

    fn run(&mut self, us: u64) {
        for _ in 0..us / 1_000 {
            self.step();
        }
    }

    fn host(&mut self) -> &mut ClientLink {
        &mut self.players[0].link
    }
}

/// A host in a full street: 60 people and 100 cars, each with what they wear or are fitted with.
fn street() -> Game {
    let mut g = Game::new();
    g.run(500_000);
    g.host().send_event(Event::AmbientOffer { on: true });
    g.run(500_000);
    for key in 1..=60u16 {
        g.host().send_event(Event::AmbientOutfit { key, items: vec![[u32::from(key), 1]; 45] });
    }
    for key in 101..=200u16 {
        g.host().send_event(Event::VehicleLook { id: 0, key, items: vec![u32::from(key); 60] });
    }
    for i in 0..100u16 {
        g.host().send_event(Event::WorldObject { id: 0, model: 5, pos: [f32::from(i), 0.0, 0.0], state: 1 });
        if i % 20 == 19 {
            g.run(1_000_000);
        }
    }
    g.run(6_000_000);
    report(&mut g);
    g
}

/// The street again: what isn't said is forgotten after a second.
fn report(g: &mut Game) {
    let car = |key: u16| AmbientEntity { key, model: 5, pos: [f64::from(key % 50), 20.0, 0.0], rot: [0.0, 0.0, 0.0, 1.0], ..Default::default() };
    let all: Vec<AmbientEntity> = (1..=60).map(|k| AmbientEntity { kind: AmbientKind::Ped, ..car(k) }).chain((101..=200).map(car)).collect();
    let now = g.now;
    let packets = g.host().send_ambient(&all, now);
    g.players[0].up.extend(packets.into_iter().map(|p| (now, p)));
}

/// How long until a friend whose game is loading has what the street is dressed in (s), and at how many kB/s.
/// `fight`: 14 armed people are at it meanwhile.
fn loading_friend(lag: u64, fight: bool) -> (f64, f64) {
    let mut g = street();
    g.players.push(Player::new("friend", 2, Link { lag: (lag, 5_000), loss: 0, seed: 7 }, false));
    let from = g.now;
    g.bytes = 0;
    let dressed = |p: &Player| p.heard.iter().filter(|(_, e)| matches!(e, Event::AmbientOutfit { .. } | Event::VehicleLook { .. } | Event::WorldObject { .. })).count();
    while dressed(&g.players[1]) < 260 {
        g.step();
        if g.now % 500_000 == 0 {
            report(&mut g);
        }
        if fight && g.now % 9_000 == 0 {
            let key = 1 + (g.now / 9_000 % 14) as u16;
            g.host().send_event(Event::AmbientCombat { key, weapon: 1, target: 1, flags: 3, shots: 0 });
        }
        if g.now - from > 120_000_000 {
            return (f64::INFINITY, 0.0);
        }
        assert!(g.now - from < 600_000_000, "never: {}", dressed(&g.players[1]));
    }
    let took = (g.now - from) as f64 / 1e6;
    (took, g.bytes as f64 / 1e3 / took)
}

/// A shootout: what 14 armed people do, eight times a second each, with the host's own shots in between. How late a
/// shot and the people's news get to the friend (ms: the median, and what 95 and 99 % are under).
fn shootout(lag: (u64, u64), loss: u64) -> [f64; 6] {
    let mut g = street();
    g.players.push(Player::new("friend", 2, Link { lag, loss, seed: 7 }, true));
    for _ in 0..40 {
        g.run(500_000);
        report(&mut g);
    }
    g.players[1].heard.clear();
    let from = g.now;
    let (mut shots, mut news) = (Vec::new(), Vec::new());
    for ms in 0..20_000u64 {
        if ms % 500 == 0 {
            report(&mut g);
        }
        for who in (0..14u64).filter(|w| (ms + w * 9) % 125 == 0) {
            let n = news.len() as u32;
            news.push(g.now);
            // Numbered in `weapon`, to know it again.
            g.host().send_event(Event::AmbientCombat { key: 1 + who as u16, weapon: n, target: 1, flags: 3, shots: 0 });
        }
        if ms % 150 == 0 {
            shots.push(g.now);
            g.host().send_event(Event::Shot { id: 0, origin: [0.0; 3], dir: [0.0, 1.0, 0.0], weapon: shots.len() as u32 - 1 });
        }
        g.step();
    }
    g.run(5_000_000);
    let (mut a, mut b) = (Vec::new(), Vec::new());
    for (t, e) in &g.players[1].heard {
        match e {
            Event::Shot { weapon, .. } => a.push((t - shots[*weapon as usize]) as f64 / 1e3),
            Event::AmbientCombat { weapon, .. } => b.push((t - news[*weapon as usize]) as f64 / 1e3),
            _ => {}
        }
    }
    assert!(from > 0 && a.len() > 100, "{} shots", a.len());
    assert!(a.len() == shots.len() && b.len() == news.len(), "{} of {} shots, {} of {} news", a.len(), shots.len(), b.len(), news.len());
    let at = |v: &mut Vec<f64>, pct: usize| {
        v.sort_by(f64::total_cmp);
        v[(v.len() - 1) * pct / 100]
    };
    [at(&mut a, 50), at(&mut a, 95), at(&mut a, 99), at(&mut b, 50), at(&mut b, 95), at(&mut b, 99)]
}

#[test]
fn a_loading_friend_gets_the_street_soon() {
    for lag in [5_000, 30_000, 60_000] {
        let (s, rate) = loading_friend(lag, false);
        let (f, _) = loading_friend(lag, true);
        println!("loading, {} ms each way: {s:.2} s at {rate:.0} kB/s, in a shootout {f:.2} s", lag / 1000);
        // 0.6.0: 58 to 63 s on any link, as a loading game acked once a second. 0.7.0: 1.7, 5 and 9 s; in a shootout 2.5 s at
        // 5 ms, and at 30 and 60 ms not within two minutes.
        assert!(s < 1.0 && f < 1.5, "{s} {f}");
    }
}

/// One thing at a time on a link that loses one packet in 10, with a game of 30 frames a second: how late the latest 1 %
/// and the very latest get there (ms).
fn lone_events(lag: (u64, u64)) -> [f64; 2] {
    let mut g = Game::new();
    g.players.push(Player::new("friend", 2, Link { lag, loss: 10, seed: 7 }, true));
    g.run(2_000_000);
    g.players[1].heard.clear();
    let mut sent = Vec::new();
    for n in 0..1_000u32 {
        sent.push(g.now);
        g.host().send_event(Event::Shot { id: 0, origin: [0.0; 3], dir: [0.0, 1.0, 0.0], weapon: n });
        g.run(307_000);
    }
    let mut late: Vec<f64> = g.players[1].heard.iter().filter_map(|(t, e)| if let Event::Shot { weapon, .. } = e { Some((t - sent[*weapon as usize]) as f64 / 1e3) } else { None }).collect();
    assert_eq!(late.len(), sent.len());
    late.sort_by(f64::total_cmp);
    [late[late.len() * 99 / 100], late[late.len() - 1]]
}

#[test]
fn a_lost_packet_costs_a_lone_event_little() {
    let [p99, most] = lone_events((30_000, 10_000));
    println!("a lone shot, 30 ms each way, loss 1 in 10: 99 % within {p99:.0} ms, all within {most:.0} ms");
    // 0.7.0: 78 and 119 ms, as the second copy waited for the next state that went out anyway.
    assert!(p99 < 60.0, "{p99} {most}");
}

#[test]
fn news_of_a_shootout_is_not_held_up() {
    for (lag, loss) in [((5_000, 3_000), 0), ((30_000, 10_000), 50), ((60_000, 20_000), 50)] {
        let [s50, s95, s99, n50, n95, n99] = shootout(lag, loss);
        println!("shootout, {} ms each way, loss 1 in {loss}: shots {s50:.0} / {s95:.0} / {s99:.0} ms, people {n50:.0} / {n95:.0} / {n99:.0} ms", lag.0 / 1000);
        // 0.6.0: the people's 95 % took 10, 623 and 2553 ms, and 59 % of their news was thrown away.
        assert!(s95 < (lag.0 + lag.1) as f64 / 1e3 * 1.5 + 5.0 && n95 < (lag.0 + lag.1) as f64 / 1e3 * 1.5 + 5.0);
    }
}
