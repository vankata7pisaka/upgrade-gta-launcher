//! The host's player and the host's traffic on the friend's screen: both real clients and the real server, over a
//! link with delay, jitter and loss, on a made-up clock.

use revived::core::mock::{Call, MockGame};
use revived::core::session::{FromNet, Session, ToNet};
use revived::game::track::Track;
use revived_net::proto::{ambient_flags, AmbientEntity, AmbientKind, Event, Packet, PlayerState, VehicleState};
use revived_net::{ClientConfig, ClientLink, LinkEvent};
use revived_server::{Config, Server, TICK_US};
use std::net::SocketAddr;
use std::sync::Mutex;
use std::sync::atomic::Ordering::Relaxed;

const VER: [u16; 3] = [0, 8, 0];
/// The host drives at 25 m/s along y, a car 10 m ahead of it at the same speed.
const SPEED: f64 = 25.0;
const GAP: f64 = 10.0;

struct Side {
    link: ClientLink,
    session: Session,
    game: MockGame,
    addr: SocketAddr,
    /// Its clock is this far ahead of the server's.
    skew: u64,
    to_server: Vec<(u64, Packet)>,
    to_client: Vec<(u64, Packet)>,
}

impl Side {
    fn new(name: &str, port: u16, skew: u64) -> Self {
        let cfg = ClientConfig { name: name.into(), password: String::new(), version: VER, exe_sha256: [0; 32] };
        let mut session = Session::new();
        session.ambient.on = true;
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        Side { link: ClientLink::new(cfg), session, game: MockGame::new(), addr, skew, to_server: vec![], to_client: vec![] }
    }

    fn events(&mut self, evs: Vec<LinkEvent>) {
        for e in evs {
            self.session.on_net(match e {
                LinkEvent::Joined { player_id, players } => FromNet::Joined { player_id, players },
                LinkEvent::Snapshot { server_time_us, players } => {
                    FromNet::Snapshot(players.into_iter().map(|p| (p.id, server_time_us.saturating_sub(u64::from(p.age_us)), p.state)).collect())
                }
                LinkEvent::Event(ev) => FromNet::Event(ev),
                LinkEvent::Ambient { server_time_us, entities } => FromNet::Ambient { server_time_us, entities },
                LinkEvent::Closed => panic!("link closed"),
                LinkEvent::Refused { text, .. } => panic!("refused: {text}"),
            });
        }
    }

    /// Takes in what has arrived, ticks if it is time, and sends. `lag`: how long a packet takes, None if lost.
    fn step(&mut self, now: u64, lag: &mut impl FnMut() -> Option<u64>, tick: bool) {
        let mine = now + self.skew;
        self.session.set_now(mine);
        let (due, wait): (Vec<_>, Vec<_>) = std::mem::take(&mut self.to_client).into_iter().partition(|(t, _)| *t <= now);
        self.to_client = wait;
        let mut out = Vec::new();
        for (_, p) in due {
            let (o, ev) = self.link.receive(p, mine);
            out.extend(o);
            self.events(ev);
        }
        let (o, ev) = self.link.poll(mine);
        out.extend(o);
        self.events(ev.into_iter().collect());
        if let Some(b) = self.link.clock().best() {
            self.session.on_net(FromNet::Clock { offset_us: b.offset_us, rtt_us: b.rtt_us });
        }
        if tick {
            for m in self.session.tick(&mut self.game, mine) {
                match m {
                    ToNet::State(s, at) => out.extend(self.link.send_state(s, at)),
                    ToNet::Ambient(v, at) => out.extend(self.link.send_ambient(&v, at)),
                    ToNet::AmbientOffer(on) => self.link.send_event(Event::AmbientOffer { on }),
                    _ => {}
                }
            }
        }
        for p in out {
            if let Some(l) = lag() {
                self.to_server.push((now + l, p));
            }
        }
    }
}

/// What the two games have in common: the server, and the link between the PCs.
struct Net {
    srv: Server,
    host: Side,
    friend: Side,
    seed: u64,
}

/// The delay the friend draws the host's world with is one value per process.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

impl Net {
    fn new() -> Self {
        Net {
            srv: Server::new(Config { story_coop: true, ambient: true, ..Config::default() }, VER),
            host: Side::new("host", 1, 3_000_000),
            friend: Side::new("friend", 2, 77_000_000),
            seed: 1,
        }
    }

    fn random(seed: &mut u64, n: u64) -> u64 {
        *seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (*seed >> 33) % n
    }

    /// 25 to 55 ms, one packet in 50 lost.
    fn lag(seed: &mut u64) -> Option<u64> {
        let arrives = Self::random(seed, 50) > 0;
        let t = 25_000 + Self::random(seed, 30_000);
        arrives.then_some(t)
    }

    /// One millisecond. Returns whether the games ticked.
    fn step(&mut self, now: u64) -> bool {
        let tick = now % 17_000 == 0;
        let seed = &mut self.seed;
        self.host.step(now, &mut || Some(1_000), tick);
        self.friend.step(now, &mut || Self::lag(seed), tick);
        let mut answers = Vec::new();
        for side in [&mut self.host, &mut self.friend] {
            let (due, wait): (Vec<_>, Vec<_>) = std::mem::take(&mut side.to_server).into_iter().partition(|(t, _)| *t <= now);
            side.to_server = wait;
            for (_, p) in due {
                answers.extend(self.srv.handle(p, side.addr, now));
            }
        }
        answers.extend(self.srv.flush(now));
        if now % TICK_US == 0 {
            answers.extend(self.srv.tick(now));
        }
        for (p, to) in answers {
            if to == self.host.addr {
                self.host.to_client.push((now + 1_000, p));
            } else if let Some(l) = Self::lag(&mut self.seed) {
                self.friend.to_client.push((now + l, p));
            }
        }
        tick
    }
}

impl Side {
    /// The reports the game got since the last call, as the game side takes them in.
    fn take_reports(&mut self) -> Vec<(u64, AmbientEntity)> {
        let mut entities = std::mem::take(&mut self.game.ambient_seen).into_iter();
        let mut out = Vec::new();
        for c in std::mem::take(&mut self.game.calls) {
            if let Call::AmbientApply { server_time_us, count } = c {
                out.extend(entities.by_ref().take(count).map(|e| (server_time_us, e)));
            }
        }
        out
    }

    fn server_now(&self) -> Option<u64> {
        self.session.server_now()
    }

    fn drawn(&self, name: &str) -> Option<&revived::core::session::GhostView> {
        self.session.views.iter().find(|v| v.name == name)
    }
}

fn player(y: f64, speed: f64) -> PlayerState {
    let mut s = PlayerState { pos: [0.0, y, 0.0], vel: [0.0, speed as f32, 0.0], ..Default::default() };
    s.set_vehicle(Some(VehicleState { model: 1, pos: s.pos, rot: [0.0, 0.0, 0.0, 1.0], vel: s.vel, ..Default::default() }));
    s
}

fn car(y: f64, speed: f64, flags: u8) -> AmbientEntity {
    AmbientEntity { key: 9, kind: AmbientKind::Vehicle, model: 2, pos: [0.0, y, 0.0], rot: [0.0, 0.0, 0.0, 1.0], vel: [0.0, speed as f32, 0.0], flags }
}

#[test]
fn the_car_ahead_of_the_host_stays_ahead_of_the_host() {
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    // Near enough for the updates in between, and not.
    let mut late = Vec::new();
    for near in [false, true] {
        let mut net = Net::new();
        let y = |t: u64| t as f64 * SPEED / 1e6;
        let mut track = Track::default();
        let (mut seen, mut worst, mut worst_step, mut last) = (0, 0.0f64, 0.0f64, None::<f64>);
        for now in (0..25_000_000u64).step_by(1_000) {
            net.host.game.local = Some(player(y(now), SPEED));
            net.host.game.ambient = vec![car(y(now) + GAP, SPEED, ambient_flags::DRIVEN)];
            net.host.game.near = if near { net.host.game.ambient.clone() } else { vec![] };
            net.friend.game.local = Some(player(y(now) - 20.0, SPEED));
            if !net.step(now) {
                continue;
            }
            for (t, e) in net.friend.take_reports() {
                track.push(t, e);
            }
            let Some(server_now) = net.friend.server_now() else { continue };
            let render = server_now.saturating_sub(revived::game::WORLD_DELAY_US.load(Relaxed));
            let copy = track.sample(render).filter(|_| !track.ended(render));
            let drawn = net.friend.drawn("host").and_then(|v| v.state.vehicle);
            if let (Some(copy), Some(body), true) = (copy, drawn, now > 5_000_000) {
                seen += 1;
                worst = worst.max((copy.pos[1] - body.pos[1] - GAP).abs());
                if let Some(l) = last {
                    // 17 ms at 25 m/s is 0.425 m: how unevenly it moves.
                    worst_step = worst_step.max((copy.pos[1] - l - 0.425f64).abs());
                }
                last = Some(copy.pos[1]);
            }
        }
        late.push(revived::game::WORLD_DELAY_US.load(Relaxed) / 1000);
        println!("near {near}: {seen} frames, gap off by {worst:.3} m at worst, step off by {worst_step:.3} m, drawn {} ms late", late[late.len() - 1]);
        assert!(seen > 1_000, "{seen}");
        assert!(worst < 0.3, "the gap was off by {worst} m");
        assert!(worst_step < 0.15, "it moved unevenly, by {worst_step} m");
    }
    // (Until 0.12.0 60 and 30 ms. What is on the way is drawn ahead now, and evenly: the two checks above.)
    assert!(late.iter().all(|ms| *ms < 20), "a good line, no delay of our own: {late:?} ms");
}

/// The friend drives into a standing car of the host's and pushes it for 3 s, then it stands again. On the host's
/// screen the car has to move with the friend's car, not after it or through it; the friend must not hear where the
/// host still had it; and afterwards it is the host's again.
#[test]
fn a_car_the_friend_pushes_moves_with_the_friend_on_the_hosts_screen() {
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    const HIT: u64 = 10_000_000;
    const STOP: u64 = 13_000_000;
    const BACK: u64 = 14_000_000;
    let mut net = Net::new();
    // The friend drives at 10 m/s, 4 m behind the car from the hit on; both stop at STOP.
    let friend_y = |t: u64| (t.min(STOP) as f64 - HIT as f64) * 10.0 / 1e6;
    let car_y = |t: u64| friend_y(t.max(HIT)) + 4.0;
    let mut lent = Track::default();
    let (mut host_y, mut worst, mut seen, mut first_after) = (4.0, 0.0f64, 0, None);
    let mut old_news = 0;
    for now in (0..20_000_000u64).step_by(1_000) {
        let speed = if now < STOP { 10.0 } else { 0.0 };
        net.friend.game.local = Some(player(friend_y(now), speed));
        net.host.game.local = Some(player(-30.0, 0.0));
        net.host.game.ambient = vec![car(host_y, 0.0, ambient_flags::PARKED)];
        let pushed = if now < STOP { speed } else { 0.0 };
        net.friend.game.loans = match now {
            HIT..BACK => vec![car(car_y(now), pushed, ambient_flags::LOAN)],
            BACK.. if now < BACK + 200_000 => vec![car(car_y(now), 0.0, ambient_flags::LOAN | ambient_flags::GONE)],
            _ => vec![],
        };
        if !net.step(now) {
            continue;
        }
        for (_, e) in net.friend.take_reports() {
            // 150 ms for what was on its way when the friend took it.
            if (HIT + 150_000..BACK).contains(&now) {
                old_news += 1;
            }
            if now > BACK {
                first_after.get_or_insert((now, e.pos[1]));
            }
        }
        for (t, e) in net.host.take_reports() {
            assert_eq!(e.rot[0], 2.0, "signed by the server with the friend's id");
            lent.push(t, e);
        }
        let (Some(server_now), Some(view)) = (net.host.server_now(), net.host.drawn("friend")) else { continue };
        let delay = u64::from(revived::core::worldlog::DELAY_MS[2].load(Relaxed)) * 1000;
        let render = server_now - delay;
        if !lent.ended(render) {
            if let Some(e) = lent.sample(render) {
                host_y = e.pos[1];
                let body = view.state.vehicle.unwrap().pos[1];
                if now > HIT + 500_000 {
                    seen += 1;
                    worst = worst.max((host_y - body - 4.0).abs());
                }
            }
        }
    }
    let (at, y) = first_after.expect("the friend hears of it again");
    println!("{seen} frames, the pushed car off by {worst:.3} m at worst; back after {} ms at {y:.2} m", (at - BACK) / 1000);
    assert!(seen > 150, "{seen}");
    assert!(worst < 0.35, "off by {worst} m from the car that pushes it");
    assert_eq!(old_news, 0, "the friend heard the host's old word on a car they run");
    assert!((y - car_y(STOP)).abs() < 0.2, "given back at {y}, left at {}", car_y(STOP));
    assert!((host_y - car_y(STOP)).abs() < 0.05, "the host has it where the friend left it");
}
