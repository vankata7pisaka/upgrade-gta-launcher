//! How good the host's world looks on the friend's screen, in numbers: the real server, both real clients and a car
//! that follows as the game's copies do, over a bad link and on a made-up clock. Run with `--nocapture` for the table.

use revived::core::mock::{Call, MockGame};
use revived::core::session::{FromNet, Session, ToNet};
use revived::game::track::Track;
use revived_net::proto::{ambient_flags as af, AmbientEntity, AmbientKind, Event, Packet, PlayerState, VehicleState};
use revived_net::{ClientConfig, ClientLink, LinkEvent};
use revived_server::{Config, Server, TICK_US};
use std::net::SocketAddr;
use std::sync::atomic::Ordering::Relaxed;

mod shim;

const VER: [u16; 3] = shim::VER;
const GAP_S: f64 = 0.8;

fn random(seed: &mut u64, n: u64) -> u64 {
    *seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
    (*seed >> 33) % n
}

/// A drive of town streets: speeds up, takes bends, brakes hard, every 14 s again. (x, y, heading, speed) per ms.
struct Road(Vec<(f64, f64, f64, f64)>);

impl Road {
    fn new(seconds: usize) -> Self {
        let (mut x, mut y, mut h, mut v) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
        let mut out = Vec::new();
        for ms in 0..seconds * 1000 {
            let s = (ms % 14_000) as f64 / 1000.0;
            let acc = if s < 5.0 { 5.0 } else if s < 11.0 { 0.0 } else { -8.0 };
            v = (v + acc * 0.001).clamp(0.0, 25.0);
            let turn = if (6.0..7.5).contains(&s) { 0.6 } else if (8.0..9.5).contains(&s) { -0.6 } else { 0.0 };
            h += turn * 0.001;
            x += -h.sin() * v * 0.001;
            y += h.cos() * v * 0.001;
            out.push((x, y, h, v));
        }
        Road(out)
    }

    fn at(&self, us: u64) -> ([f64; 3], [f32; 3], f64) {
        let i = (us / 1000) as usize;
        let (a, b) = (self.0[i.min(self.0.len() - 1)], self.0[(i + 1).min(self.0.len() - 1)]);
        let f = (us % 1000) as f64 / 1000.0;
        ([a.0 + (b.0 - a.0) * f, a.1 + (b.1 - a.1) * f, 0.0], [(-a.2.sin() * a.3) as f32, (a.2.cos() * a.3) as f32, 0.0], a.2)
    }
}

struct Side {
    link: ClientLink,
    session: Session,
    game: MockGame,
    addr: SocketAddr,
    skew: u64,
    to_server: Vec<(u64, Packet)>,
    to_client: Vec<(u64, Packet)>,
    /// What the tick handed to the net thread, when that thread gets to it, and when the tick ran.
    queued: Vec<(u64, u64, ToNet)>,
    next_tick: u64,
    /// What the net thread has handed over and no tick has taken in yet, and when the loop looks at it.
    inbox: Vec<FromNet>,
    wake_at: Option<u64>,
}

impl Side {
    fn new(name: &str, port: u16, skew: u64) -> Self {
        let cfg = ClientConfig { name: name.into(), password: String::new(), version: VER, exe_sha256: [0; 32] };
        let mut session = Session::new();
        session.ambient.on = true;
        Side {
            link: ClientLink::new(cfg),
            session,
            game: MockGame::new(),
            addr: SocketAddr::from(([127, 0, 0, 1], port)),
            skew,
            to_server: vec![],
            to_client: vec![],
            queued: vec![],
            next_tick: 0,
            inbox: vec![],
            wake_at: None,
        }
    }

    fn events(&mut self, evs: Vec<LinkEvent>) {
        for e in evs {
            self.inbox.push(match e {
                LinkEvent::Joined { player_id, players } => FromNet::Joined { player_id, players },
                LinkEvent::Snapshot { server_time_us, players } => {
                    FromNet::Snapshot(players.into_iter().map(|p| (p.id, shim::state_time(server_time_us, &p), p.state)).collect())
                }
                LinkEvent::Event(ev) => FromNet::Event(ev),
                LinkEvent::Ambient { server_time_us, entities } => FromNet::Ambient { server_time_us, entities },
                LinkEvent::Closed => panic!("link closed"),
                LinkEvent::Refused { text, .. } => panic!("refused: {text}"),
            });
        }
    }

    /// The loop looks at what has come in.
    fn woken(&self, now: u64) -> bool {
        self.wake_at.is_some_and(|t| t <= now)
    }

    /// `hanging`: what comes in is taken in, and nothing goes out.
    fn step(&mut self, now: u64, seed: &mut u64, lag: &mut impl FnMut(&mut u64) -> Option<u64>, tick: bool, hanging: bool) {
        let mine = now + self.skew;
        shim::set_now(&mut self.session, mine);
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
        // Something has come in: the mod's loop takes it in when it looks next, or (before 0.8.1) at its next beat.
        if shim::WAKES && !self.inbox.is_empty() && self.wake_at.is_none() {
            self.wake_at = Some(now + 1_000);
        }
        let mut clock = None;
        if let Some(b) = self.link.clock().best() {
            clock = Some(FromNet::Clock { offset_us: b.offset_us, rtt_us: b.rtt_us });
        }
        if tick || hanging {
            self.wake_at = None;
            for m in std::mem::take(&mut self.inbox).into_iter().chain(clock) {
                self.session.on_net(m);
            }
        }
        if tick {
            // The net thread looks every 2 ms or so.
            let seen = now + random(seed, 4) * 1000;
            self.queued.extend(self.session.tick(&mut self.game, mine).into_iter().map(|m| (seen, mine, m)));
        }
        let (due, wait): (Vec<_>, Vec<_>) = std::mem::take(&mut self.queued).into_iter().partition(|(t, _, _)| *t <= now);
        self.queued = wait;
        for (_, _, m) in due {
            shim::send(&mut self.link, m, mine, &mut out);
        }
        // With or without something from the tick, as the net thread does in every round.
        shim::client_flush(&mut self.link, mine, &mut out);
        for p in out {
            if let Some(l) = lag(seed) {
                self.to_server.push((now + l, p));
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Case {
    name: &'static str,
    /// One-way: least, and up to this much more (µs).
    lag: (u64, u64),
    /// One packet in this many is lost.
    loss: u64,
    /// The host's game sends nothing for this long every 4 s (its world goes on).
    hitch: u64,
    /// The link holds everything back this long every 3 s.
    spike: u64,
    /// The games tick as the mod's own 60 Hz loop does (every 16.667 ms, up to 1 ms late), not every 14 to 19 ms.
    steady: bool,
    /// Frames a second of the host's and the friend's game, each up to 15 % early or late: nothing in a game moves
    /// between two. 0: it moves all the time, and is drawn at every tick.
    fps: (u64, u64),
    /// One frame in this many of either game takes two to seven times as long (0: none), as when a city streams in.
    rough: u64,
}

/// The frames of a game.
#[derive(Default)]
struct Frames {
    /// When the newest was made, and when the next one will be.
    at: u64,
    next: u64,
}

impl Frames {
    /// Whether a new one is made now.
    fn step(&mut self, now: u64, fps: u64, rough: u64, seed: &mut u64) -> bool {
        if now < self.next {
            return false;
        }
        let long = if rough > 0 && random(seed, rough) == 0 { 2 + random(seed, 6) } else { 1 };
        let period = 1_000_000 / fps * long;
        (self.at, self.next) = (now, now + period * 85 / 100 + random(seed, period * 30 / 100));
        true
    }
}

impl Case {
    /// When the tick after `now` is due. `beat`: the loop's own count.
    fn next_tick(&self, now: u64, beat: &mut u64, seed: &mut u64) -> u64 {
        if !self.steady {
            return now + 14_000 + random(seed, 6) * 1000;
        }
        while *beat * 1_000_000 / 60 <= now {
            *beat += 1;
        }
        *beat * 1_000_000 / 60 + random(seed, 2) * 1000
    }
}

#[derive(Default, Debug)]
pub struct Quality {
    delay_ms: f64,
    dry_pct: f64,
    /// 95 % of the time nearer than this to where the host had it at that moment (m).
    car_off_m: f64,
    traffic_off_m: f64,
    gap_off_m: f64,
    /// How unevenly the host's car moves: rms of its change of speed per frame, beyond what it really did (m/s).
    shake: f64,
    kbytes: f64,
    packets: f64,
    /// How late the host sees the friend, and how far from where they were then (95 %).
    friend_ms: f64,
    friend_off_m: f64,
    /// 95 % of the time nearer than this to where the host's car really is by now: what whoever shoots at it, or drives
    /// beside it, has to do with (m).
    now_off_m: f64,
}

/// The game's copy of a car: the velocity it is told, plus a pull towards its place.
#[derive(Default)]
struct Copy {
    pos: Option<[f64; 2]>,
    vel: [f64; 2],
}

impl Copy {
    fn follow(&mut self, at: [f64; 3], vel: [f32; 3], dt: f64) {
        let p = self.pos.get_or_insert([at[0], at[1]]);
        if (at[0] - p[0]).hypot(at[1] - p[1]) > 12.0 {
            *p = [at[0], at[1]];
        }
        for i in 0..2 {
            p[i] += self.vel[i] * dt;
        }
        self.vel = [f64::from(vel[0]) + (at[0] - p[0]) * 2.0, f64::from(vel[1]) + (at[1] - p[1]) * 2.0];
    }
}

fn p95(v: &mut [f64]) -> f64 {
    v.sort_by(f64::total_cmp);
    v.get(v.len() * 95 / 100).copied().unwrap_or(f64::NAN)
}

/// The mean of a few runs: one alone is off by up to 10 ms of delay with the luck of its random numbers.
fn run(case: Case) -> Quality {
    const RUNS: u64 = 4;
    let mut all = Quality::default();
    for i in 0..RUNS {
        let q = run_once(case, 5 + i * 7_919);
        for (sum, one) in all.parts().into_iter().zip({ let mut q = q; q.parts().map(|v| *v) }) {
            *sum += one / RUNS as f64;
        }
    }
    all
}

impl Quality {
    fn parts(&mut self) -> [&mut f64; 11] {
        let q = self;
        [
            &mut q.delay_ms,
            &mut q.dry_pct,
            &mut q.car_off_m,
            &mut q.traffic_off_m,
            &mut q.gap_off_m,
            &mut q.shake,
            &mut q.kbytes,
            &mut q.packets,
            &mut q.friend_ms,
            &mut q.friend_off_m,
            &mut q.now_off_m,
        ]
    }
}

fn run_once(case: Case, seed: u64) -> Quality {
    const SECONDS: u64 = 60;
    const FROM: u64 = 12_000_000;
    let road = Road::new(SECONDS as usize + 10);
    let mut srv = Server::new(Config { story_coop: true, ambient: true, ..Config::default() }, VER);
    let mut host = Side::new("host", 1, 3_000_000);
    let mut friend = Side::new("friend", 2, 77_000_000);
    let mut seed = seed;
    let mut track = Track::default();
    let mut parked = shim::Parked::default();
    let (mut car, mut lead) = (Copy::default(), Copy::default());
    let (mut published, mut next_publish): (Option<(u64, PlayerState)>, u64) = (None, 0);
    let mut pace = shim::Pace::default();
    let mut last_frame = 0u64;
    let mut beats = [0u64; 2];
    let mut made = [Frames::default(), Frames::default()];
    let (mut delays, mut offs, mut tr_offs, mut gaps, mut shakes) = (vec![], vec![], vec![], vec![], vec![]);
    let (mut friend_offs, mut friend_delays, mut now_offs) = (vec![], vec![], vec![]);
    let (mut frames, mut dry) = (0u64, 0u64);
    let (mut bytes, mut packets) = (0usize, 0u64);
    let mut last_v: Option<([f64; 2], [f64; 2])> = None;
    for now in (0..SECONDS * 1_000_000).step_by(1_000) {
        let hitching = case.hitch > 0 && now % 4_000_000 < case.hitch && now > 4_000_000;
        // What the host's game shows at this moment was so when its newest frame was made.
        let framed = case.fps.0 > 0;
        let host_frame = framed && !hitching && made[0].step(now, case.fps.0, case.rough, &mut seed);
        let friend_frame = framed && made[1].step(now, case.fps.1, case.rough, &mut seed);
        let shown = if framed { made[0].at } else { now };
        let (pos, vel, h) = road.at(shown);
        let (lpos, lvel, lh) = road.at(shown + (GAP_S * 1e6) as u64);
        let half = |h: f64| [0.0, 0.0, (h / 2.0).sin() as f32, (h / 2.0).cos() as f32];
        let mut me = PlayerState { pos, vel, heading: h as f32, ..Default::default() };
        me.set_vehicle(Some(VehicleState { model: 1, pos, rot: half(h), vel, colours: Some([1, 2, 3, 4]), ..Default::default() }));
        host.game.local = Some(me);
        let leader = AmbientEntity { key: 9, kind: AmbientKind::Vehicle, model: 2, pos: lpos, rot: half(lh), vel: lvel, flags: af::DRIVEN };
        // A game that hangs: the mod's own loop goes on.
        let beat = now >= host.next_tick && (framed || !hitching);
        let hanging = hitching && !framed;
        let tick = shim::frame(&mut host.game, host_frame, shown + host.skew) || beat || (host.woken(now) && !hanging);
        if beat {
            host.next_tick = case.next_tick(now, &mut beats[0], &mut seed);
        }
        if tick {
            // A busy street: 45 more cars and 30 people on the move, 120 parked cars.
            let mut list = vec![leader];
            list.extend((0..75u16).map(|i| AmbientEntity {
                key: 100 + i,
                kind: if i < 45 { AmbientKind::Vehicle } else { AmbientKind::Ped },
                model: 5 + u32::from(i),
                pos: [pos[0] + f64::from(i) - 40.0, pos[1] + 30.0 + f64::from(i % 9), 0.0],
                vel: [1.0, 0.0, 0.0],
                ..leader
            }));
            let still: Vec<AmbientEntity> = (0..120u16)
                .map(|i| AmbientEntity { key: 1000 + i, pos: [f64::from(i) * 4.0 - 240.0, 50.0, 0.0], vel: [0.0; 3], flags: af::PARKED, ..leader })
                .collect();
            host.game.near = list.iter().filter(|e| (e.pos[0] - pos[0]).hypot(e.pos[1] - pos[1]) < 35.0).copied().collect();
            if host.session.ambient_report_due(now + host.skew) && host.session.ambient.host == 1 {
                let room = 168 - list.len();
                list.extend(parked.pick(&still, room));
            }
            host.game.ambient = list;
        }
        // The friend drives 15 m south of it.
        let friend_shown = if framed { made[1].at } else { now };
        let (fpos, fvel, _) = road.at(friend_shown);
        friend.game.local = Some(PlayerState { pos: [fpos[0], fpos[1] - 15.0, 0.0], vel: fvel, ..Default::default() });
        // A changed outfit every half second, as in a crowd.
        if now % 500_000 == 0 && now > 2_000_000 {
            host.link.send_event(Event::AmbientOutfit { key: 145 + (now / 500_000 % 30) as u16, items: vec![[7, 7]; 45] });
        }
        let spiking = case.spike > 0 && now % 3_000_000 < case.spike;
        let held = if spiking { case.spike - now % 3_000_000 } else { 0 };
        let mut lag = |seed: &mut u64| {
            let ok = case.loss == 0 || random(seed, case.loss) > 0;
            let t = case.lag.0 + random(seed, case.lag.1.max(1)) + held;
            ok.then_some(t)
        };
        host.step(now, &mut seed, &mut |_| Some(300), tick, hanging);
        let fbeat = now >= friend.next_tick;
        let ftick = shim::frame(&mut friend.game, friend_frame, friend_shown + friend.skew) || fbeat;
        if fbeat {
            friend.next_tick = case.next_tick(now, &mut beats[1], &mut seed);
        }
        let woken = friend.woken(now);
        friend.step(now, &mut seed, &mut lag, ftick || woken, false);
        // The friend, as the host's game gets them.
        if let (true, Some(at), Some(v)) = (tick && now > FROM, host.session.server_now(), host.session.views.first()) {
            let delay = u64::from(revived::core::worldlog::DELAY_MS[2].load(Relaxed)) * 1000;
            // The server takes a state for as old as the quickest one was on its way.
            let (want, _, _) = road.at(at.saturating_sub(delay + case.lag.0));
            friend_offs.push((v.state.pos[0] - want[0]).hypot(v.state.pos[1] + 15.0 - want[1]));
            friend_delays.push(delay as f64 / 1000.0);
        }
        let mut answers = Vec::new();
        for side in [&mut host, &mut friend] {
            let (due, wait): (Vec<_>, Vec<_>) = std::mem::take(&mut side.to_server).into_iter().partition(|(t, _)| *t <= now);
            side.to_server = wait;
            for (_, p) in due {
                answers.extend(srv.handle(p, side.addr, now));
            }
        }
        shim::server_flush(&mut srv, now, &mut answers);
        if now % TICK_US == 0 {
            answers.extend(srv.tick(now));
        }
        for (p, to) in answers {
            if to == host.addr {
                host.to_client.push((now + 300, p));
            } else {
                if now > FROM {
                    bytes += p.encode().unwrap().len() + 28;
                    packets += 1;
                }
                if let Some(l) = lag(&mut seed) {
                    friend.to_client.push((now + l, p));
                }
            }
        }
        // The loop that hands the players on to the game's frames has its own 60 Hz.
        if now >= next_publish {
            next_publish = now + 16_000 + random(&mut seed, 2) * 1000;
            published = friend.session.views.first().map(|v| (shim::views_at(&friend.session), v.state));
        }
        if !(if framed { friend_frame } else { ftick }) {
            continue;
        }
        let mut entities = std::mem::take(&mut friend.game.ambient_seen).into_iter();
        for c in std::mem::take(&mut friend.game.calls) {
            if let Call::AmbientApply { server_time_us, count } = c {
                for e in entities.by_ref().take(count).filter(|e| e.key == 9 && e.kind == AmbientKind::Vehicle) {
                    track.push(server_time_us, e);
                }
            }
        }
        let dt = (now - last_frame) as f64 / 1e6;
        last_frame = now;
        let (Some((at_us, state)), Some(server_now)) = (published, friend.session.server_now()) else { continue };
        let delay = revived::game::WORLD_DELAY_US.load(Relaxed);
        let render = server_now.saturating_sub(delay);
        let Some(v) = shim::drawn(&state, server_now.saturating_sub(at_us)).vehicle else { continue };
        let Some(e) = track.sample(render) else { continue };
        car.follow(v.pos, v.vel, dt);
        let pace = shim::pace(&mut pace, server_now, render);
        lead.follow(e.pos, e.vel.map(|v| v * pace), dt);
        if now < FROM {
            continue;
        }
        frames += 1;
        delays.push(delay as f64 / 1000.0);
        dry += u64::from(track_dry(&track, render));
        let (c, l) = (car.pos.unwrap(), lead.pos.unwrap());
        let (tc, tv, _) = road.at(render);
        let (tl, _, _) = road.at(render + (GAP_S * 1e6) as u64);
        offs.push((c[0] - tc[0]).hypot(c[1] - tc[1]));
        let (tn, _, _) = road.at(now);
        now_offs.push((c[0] - tn[0]).hypot(c[1] - tn[1]));
        tr_offs.push((l[0] - tl[0]).hypot(l[1] - tl[1]));
        gaps.push(((c[0] - l[0]) - (tc[0] - tl[0])).hypot((c[1] - l[1]) - (tc[1] - tl[1])));
        let tv = [f64::from(tv[0]), f64::from(tv[1])];
        if let Some((v0, t0)) = last_v {
            shakes.push((((car.vel[0] - v0[0]) - (tv[0] - t0[0])).hypot((car.vel[1] - v0[1]) - (tv[1] - t0[1]))).powi(2));
        }
        last_v = Some((car.vel, tv));
    }
    let seconds = (SECONDS * 1_000_000 - FROM) as f64 / 1e6;
    delays.sort_by(f64::total_cmp);
    friend_delays.sort_by(f64::total_cmp);
    Quality {
        delay_ms: delays[delays.len() / 2],
        dry_pct: dry as f64 * 100.0 / frames as f64,
        car_off_m: p95(&mut offs),
        traffic_off_m: p95(&mut tr_offs),
        gap_off_m: p95(&mut gaps),
        shake: (shakes.iter().sum::<f64>() / shakes.len() as f64).sqrt(),
        kbytes: bytes as f64 / seconds / 1000.0,
        packets: packets as f64 / seconds,
        friend_ms: friend_delays[friend_delays.len() / 2],
        friend_off_m: p95(&mut friend_offs),
        now_off_m: p95(&mut now_offs),
    }
}

/// The next report is late: the car is drawn further past the newest one than was meant.
fn track_dry(t: &Track, render: u64) -> bool {
    t.newest_us().is_some_and(|n| n + shim::AHEAD_US < render)
}

/// One test, as the delay the host's world is drawn with is one value per process.
#[test]
fn the_hosts_world_is_drawn_soon_and_smoothly() {
    let base = Case { name: "", lag: (4_000, 3_000), loss: 0, hitch: 0, spike: 0, steady: false, fps: (0, 0), rough: 0 };
    let framed = Case { steady: true, fps: (34, 25), ..base };
    let cases = [
        Case { name: "like the recorded session (9 ms)", ..base },
        Case { name: "across the country, 2% lost", lag: (25_000, 30_000), loss: 50, ..base },
        Case { name: "a 250 ms hitch every 4 s", lag: (15_000, 10_000), hitch: 250_000, ..base },
        Case { name: "a 150 ms lag spike every 3 s", lag: (15_000, 10_000), spike: 150_000, ..base },
        Case { name: "9 ms, the games' real 60 Hz loop", steady: true, ..base },
        Case { name: "2% lost, the real 60 Hz loop", steady: true, lag: (25_000, 30_000), loss: 50, ..base },
        Case { name: "9 ms, games at 34 and 25 fps", ..framed },
        Case { name: "2% lost, games at 34 and 25 fps", lag: (25_000, 30_000), loss: 50, ..framed },
        Case { name: "34 and 25 fps, 250 ms hitches", lag: (15_000, 10_000), hitch: 250_000, ..framed },
        Case { name: "9 ms, games at 60 fps", fps: (60, 60), ..framed },
        Case { name: "5% lost, games at 34 and 25 fps", lag: (25_000, 30_000), loss: 20, ..framed },
        Case { name: "10% lost, games at 34 and 25 fps", lag: (15_000, 10_000), loss: 10, ..framed },
        // The session of 22.12.2026: 24.6 and 19.3 frames a second, a ping of 46 ms, and both drawn 250 to 350 ms late.
        Case { name: "25 and 19 fps, 1 frame in 12 long", lag: (14_000, 18_000), fps: (25, 19), rough: 12, ..framed },
        Case { name: "25 and 19 fps, 1 in 25, 1% lost", lag: (14_000, 18_000), loss: 100, fps: (25, 19), rough: 25, ..framed },
        // The session of 23.12.2026: the same link, both games at about 20 and hanging more often; 80 to 140 ms late.
        Case { name: "20 and 20 fps, 1 frame in 6 long", lag: (14_000, 18_000), fps: (20, 20), rough: 6, ..framed },
    ];
    println!("{:<34} {:>8} {:>6} {:>8} {:>8} {:>8} {:>8} {:>7} {:>6} {:>9} {:>9} {:>8}", "", "delay", "dry", "car off", "traffic", "gap off", "shake", "kB/s", "pkt/s", "friend", "off", "now off");
    let mut all = Vec::new();
    for c in cases {
        let q = run(c);
        println!(
            "{:<34} {:>5.0} ms {:>5.1}% {:>6.2} m {:>6.2} m {:>6.2} m {:>8.3} {:>7.1} {:>6.0} {:>6.0} ms {:>7.2} m {:>6.2} m",
            c.name, q.delay_ms, q.dry_pct, q.car_off_m, q.traffic_off_m, q.gap_off_m, q.shake, q.kbytes, q.packets, q.friend_ms, q.friend_off_m, q.now_off_m
        );
        all.push(q);
    }
    shim::check(&all);
}
