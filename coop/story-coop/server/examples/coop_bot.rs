//! Upgrade GT(a) test bot: a second player with no game. It joins a Story Co-op server (password and all), says
//! it is in the world, and stands 4 m beside the first other player it hears of, turning slowly, so the host's
//! game has to make a body for it (with `same_character`, the host's own protagonist).
//!
//! `coop_bot <server:port> <password> [name] [seconds] [car]`: with `car` (a model hash) it sits in a car that stands
//! 9 m from where that player was first heard of. `COOP_BOT_HITS=30,40`: at 30 s it says it shot at that player's car, at 40 s
//! that it blew it up. `COOP_BOT_STORY=20`: it is the Story Host (the server's settings say so), and has a mission from 20 s on.
//! `COOP_BOT_DRIVE=30,300,40,20`: from 30 s on the car drives a circle of 40 m at 20 m/s, its middle 300 m east.
//! `COOP_BOT_SCENE=name,guid,flags,list,x,y,z,rx,ry,rz,rw,secs` (the first four in hex): its mission begins with that cutscene.
//! `COOP_BOT_PARTS=name,model[,r0,r1,r2];...` (hex): whom it put into that, in that outfit or in the player's own clothes.
//! `COOP_BOT_PARTS=@FILE`: a line each, `name,model,ITEM:MATERIAL ITEM:MATERIAL ...`, as a real host told them; it names the first
//! two with the scene and the others 1.3 s later, as one did.
//! `COOP_BOT_BOARD=30`: at 30 s it gets into that player's car beside them (without a car of its own), and out 12 s later.
//! `COOP_BOT_ROUND=-147`: on the way it goes round the car to there (degrees from the east), 3 s, as a player does whose seat
//! is on the other side. `COOP_BOT_SITS=5`: it sits this long after it set out. `COOP_BOT_STILL=-8,-2`: stands there from the host, not in circles.
//! `COOP_BOT_FAR=40`: until 40 s it is 300 m to the east. As the Story Host it gives a rifle when its mission begins.

use std::net::ToSocketAddrs;
use std::time::{Duration, Instant};

use revived_net::proto::{Board, CarHit, Event, Mark, Part, PlayerState, Scene, Story, VehicleState};
use revived_net::{ClientConfig, ClientLink, LinkEvent, LinkState, Socket};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let server = args.get(1).cloned().unwrap_or_else(|| "127.0.0.1:7777".into());
    let password = args.get(2).cloned().unwrap_or_default();
    let name = args.get(3).cloned().unwrap_or_else(|| "TestFriend".into());
    let seconds: u64 = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(120);
    let car = args.get(5).and_then(|s| u32::from_str_radix(s, 16).ok());
    let mut stands: Option<[f64; 3]> = None;
    let to = server.to_socket_addrs().expect("server address").next().expect("server address");
    let mut sock = Socket::bind("0.0.0.0:0").expect("udp socket");
    let ver = env!("CARGO_PKG_VERSION").split('.').map(|p| p.parse::<u16>().unwrap_or(0)).collect::<Vec<_>>();
    let mut link = ClientLink::new(ClientConfig {
        name,
        password,
        version: [ver[0], ver[1], ver[2]],
        exe_sha256: [0; 32],
    });
    let start = Instant::now();
    let now = || start.elapsed().as_micros() as u64;
    let mut host: Option<[f64; 3]> = None;
    let mut said_host = false;
    let mut hits: Vec<f64> = std::env::var("COOP_BOT_HITS").unwrap_or_default().split(',').filter_map(|s| s.parse().ok()).collect();
    hits.reverse();
    let story: Option<f64> = std::env::var("COOP_BOT_STORY").ok().and_then(|s| s.parse().ok());
    let parts = std::env::var("COOP_BOT_PARTS").unwrap_or_default();
    let parts: Vec<Vec<String>> = parts.split(';').filter(|p| !p.is_empty()).map(|p| p.split(',').map(str::to_owned).collect()).collect();
    let parts = match std::env::var("COOP_BOT_PARTS").ok().and_then(|p| std::fs::read_to_string(p.strip_prefix('@')?).ok()) {
        Some(told) => told.lines().filter(|l| !l.is_empty()).map(|l| l.split(',').map(str::to_owned).collect()).collect(),
        None => parts,
    };
    let (mut parts_said, mut worn) = (0usize, Vec::new());
    let scene: Vec<String> = std::env::var("COOP_BOT_SCENE").unwrap_or_default().split(',').map(str::to_owned).collect();
    let mut scene_from: Option<f64> = None;
    let drive: Vec<f64> = std::env::var("COOP_BOT_DRIVE").unwrap_or_default().split(',').filter_map(|s| s.parse().ok()).collect();
    let far: f64 = std::env::var("COOP_BOT_FAR").ok().and_then(|s| s.parse().ok()).unwrap_or(0.0);
    let board: Option<f64> = std::env::var("COOP_BOT_BOARD").ok().and_then(|s| s.parse().ok());
    let sits: f64 = std::env::var("COOP_BOT_SITS").ok().and_then(|s| s.parse().ok()).unwrap_or(5.0);
    let still: Vec<f64> = std::env::var("COOP_BOT_STILL").unwrap_or_default().split(',').filter_map(|s| s.parse().ok()).collect();
    let round: Option<f64> = std::env::var("COOP_BOT_ROUND").ok().and_then(|s| s.parse().ok());
    let mut boarding = false;
    let mut last_scene = 0u64;
    let (mut last_story, mut in_mission) = (0u64, false);
    let mut their_car: Option<(u8, u32, [f32; 3])> = None;
    let mut last_state = 0u64;
    while start.elapsed() < Duration::from_secs(seconds) {
        let (out, ev) = link.poll(now());
        for p in out {
            let _ = sock.send(&p, to);
        }
        let mut evs: Vec<LinkEvent> = ev.into_iter().collect();
        while let Ok(Some((p, _))) = sock.recv() {
            let (out, more) = link.receive(p, now());
            for r in out {
                let _ = sock.send(&r, to);
            }
            evs.extend(more);
        }
        for e in evs {
            match e {
                LinkEvent::Joined { player_id, players } => {
                    println!("bot: joined as #{player_id}, players {players:?}");
                    if story.is_some() {
                        // As the Story Host's game does: the others share its streets.
                        link.send_event(Event::AmbientOffer { on: true });
                    }
                }
                LinkEvent::Refused { reason, text } => {
                    println!("bot: refused {reason:?}: {text}");
                    return;
                }
                LinkEvent::Snapshot { players, .. } => {
                    // (With three players: beside the host, and into whoever's car there is.)
                    if let Some(p) = players.iter().find(|p| p.state.vehicle.is_some()) {
                        their_car = p.state.vehicle.map(|v| (p.id, v.model, v.pos.map(|c| c as f32)));
                    }
                    if let Some(p) = players.iter().min_by_key(|p| p.id) {
                        host = Some(p.state.pos);
                        if !said_host {
                            said_host = true;
                            println!("bot: hears player #{} at {:?}", p.id, p.state.pos);
                        }
                    }
                }
                LinkEvent::Event(Event::CoopRole { id, role, flags }) => println!("bot: role of #{id} = {role} (flags {flags})"),
                LinkEvent::Event(Event::SaveSynced { revision, title, .. }) => println!("bot: shared save r{revision} {title:?}"),
                LinkEvent::Event(Event::Outfit { items, .. }) => worn = items,
                LinkEvent::Event(Event::Chat { id, text }) => println!("bot: chat #{id}: {text}"),
                LinkEvent::Event(Event::Story { id, what }) => println!("bot: {:.1} s story #{id}: {what:?}", start.elapsed().as_secs_f64()),
                LinkEvent::Event(e @ Event::VehicleStatus { key: 0, .. }) => println!("bot: {:.1} s {e:?}", start.elapsed().as_secs_f64()),
                LinkEvent::Closed => {
                    println!("bot: closed");
                    return;
                }
                _ => {}
            }
        }
        if matches!(link.state(), LinkState::Joined { .. }) && now() - last_state >= 33_000 {
            last_state = now();
            if let Some(h) = host {
                let t = start.elapsed().as_secs_f64() * 0.3;
                let mut st = PlayerState::default();
                st.pos = [h[0] + 4.0 * t.cos(), h[1] + 4.0 * t.sin(), h[2]];
                st.heading = (t as f32) + std::f32::consts::FRAC_PI_2;
                st.health = 200;
                if let [east, north] = still[..] {
                    st.pos = [h[0] + east, h[1] + north, h[2]];
                    st.heading = 0.0;
                }
                if let Some(model) = car {
                    let at = *stands.get_or_insert([h[0] + 9.0, h[1], h[2]]);
                    let (mut pos, mut vel, mut h) = (at, [0.0f32; 3], 0.0f64);
                    let t = start.elapsed().as_secs_f64();
                    if let [from, east, radius, speed] = drive[..] {
                        if t >= from {
                            let a = (t - from) * speed / radius;
                            pos = [at[0] + east + radius * a.cos(), at[1] + radius * a.sin(), at[2]];
                            vel = [(-a.sin() * speed) as f32, (a.cos() * speed) as f32, 0.0];
                            h = a % std::f64::consts::TAU;
                        }
                    }
                    st.pos = pos;
                    st.vel = vel;
                    st.heading = h as f32;
                    let rot = [0.0, 0.0, (h / 2.0).sin() as f32, (h / 2.0).cos() as f32];
                    st.set_vehicle(Some(VehicleState { model, pos, vel, rot, ..Default::default() }));
                }
                if let (Some(from), Some((id, model, at))) = (board, their_car) {
                    let on = start.elapsed().as_secs_f64() - from;
                    // 5 m to the right of the car's door, until it sits in it.
                    st.pos = [f64::from(at[0]) + 5.0, f64::from(at[1]), f64::from(at[2])];
                    if let (Some(deg), true) = (round, on >= 0.0) {
                        let way = |t: f64| {
                            let (a, r) = (deg.to_radians() * (t / 3.0).min(1.0), if t < 3.0 { 5.0 - 1.7 * (t * 2.0).min(1.0) } else { 3.3 - 1.6 * (t - 3.0).min(1.0) });
                            [f64::from(at[0]) + r * a.cos(), f64::from(at[1]) + r * a.sin()]
                        };
                        let (here, soon) = (way(on), way(on + 0.05));
                        (st.pos[0], st.pos[1]) = (here[0], here[1]);
                        st.vel = [((soon[0] - here[0]) * 20.0) as f32, ((soon[1] - here[1]) * 20.0) as f32, 0.0];
                        st.heading = (-st.vel[0]).atan2(st.vel[1]);
                    }
                    if on >= 0.0 && !std::mem::replace(&mut boarding, true) {
                        println!("bot: {:.1} s gets in", from + on);
                        link.send_event(Event::Story { id: 0, what: Story::Board(Board { car: id, model, at, seat: 0 }) });
                    }
                    if (sits..sits + 9.0).contains(&on) {
                        st.pos = at.map(f64::from);
                        st.set_vehicle(Some(VehicleState { model, pos: st.pos, rot: [0.0, 0.0, 0.0, 1.0], seat: 2, ..Default::default() }));
                    }
                }
                if start.elapsed().as_secs_f64() < far {
                    st.pos[0] += 300.0;
                    if let Some(mut v) = st.vehicle {
                        v.pos[0] += 300.0;
                        st.set_vehicle(Some(v));
                    }
                }
                if let Some(p) = link.send_state(st, now()) {
                    let _ = sock.send(&p, to);
                }
            }
            if let (Some(from), Some(h), true) = (story, host, now() - last_story >= 3_000_000 || last_story == 0) {
                last_story = now();
                let active = start.elapsed().as_secs_f64() >= from;
                link.send_event(Event::MissionState { host_id: 0, flags: u8::from(active), waypoint_x: 0.0, waypoint_y: 0.0, title: String::new() });
                if active && !std::mem::replace(&mut in_mission, true) {
                    let at = [h[0] as f32 + 30.0, h[1] as f32 + 10.0, h[2] as f32];
                    link.send_event(Event::Story { id: 0, what: Story::Marks(vec![Mark { key: 9, kind: 0x46156b86, style: 0xb946aef0, at, radius: 0.0 }]) });
                    link.send_event(Event::Story { id: 0, what: Story::Objective { text: "Test: go to the marker".into(), shown: true } });
                    link.send_event(Event::Story { id: 0, what: Story::Gift { weapon: 0x298D_4E30, ammo: 90 } });
                    println!("bot: {:.1} s mission on", start.elapsed().as_secs_f64());
                }
            }
            let as_told = parts.first().is_some_and(|p| p.len() == 3);
            let on_for = scene_from.map_or(0.0, |f| start.elapsed().as_secs_f64() - f);
            let named = if as_told && on_for < 1.3 { parts.len().min(2) } else { parts.len() };
            if let (true, 12, true) = (in_mission, scene.len(), now() - last_scene >= 2_000_000 || (scene_from.is_some() && named > parts_said)) {
                last_scene = now();
                let t = start.elapsed().as_secs_f64();
                let on = t - *scene_from.get_or_insert(t);
                let hex = |i: usize| u64::from_str_radix(&scene[i], 16).unwrap_or(0);
                let num = |i: usize| scene[i].parse::<f32>().unwrap_or(0.0);
                let s = Scene {
                    name: hex(0) as u32,
                    guid: hex(1),
                    flags: hex(2),
                    list: hex(3) as u32,
                    pos_ms: (on * 1000.0) as u32,
                    at_us: u64::MAX, // (heard as if it were said now)
                    rot: [num(7), num(8), num(9), num(10)],
                    at: [num(4), num(5), num(6)],
                    can_skip: false,
                    people: named as u8,
                };
                let over = on > f64::from(num(11));
                for p in parts.iter().take(named).skip(std::mem::replace(&mut parts_said, named)) {
                    let hex = |i: usize| p.get(i).and_then(|v| u32::from_str_radix(v, 16).ok()).unwrap_or(0);
                    // With an outfit of the game's own (as the client packs one), or in the player's clothes.
                    let pairs = |s: &String| s.split(' ').filter_map(|x| x.split_once(':')).filter_map(|(a, b)| Some([u32::from_str_radix(a, 16).ok()?, u32::from_str_radix(b, 16).ok()?])).collect();
                    let items = if p.len() == 3 { pairs(&p[2]) } else if p.len() == 5 { vec![[0x5256_4F31, 1], [1f32.to_bits(), 0], [hex(2), hex(3)], [hex(4), 0]] } else { worn.clone() };
                    println!("bot: {t:.1} s {:08x} is played by {:08x}, {} items", hex(0), hex(1), items.len());
                    link.send_event(Event::Story { id: 0, what: Story::Part(Part { scene: s.name, name: hex(0), model: hex(1), items }) });
                }
                println!("bot: {t:.1} s scene {}", if over { "over" } else { "goes on" });
                link.send_event(Event::Story { id: 0, what: Story::Scene(if over { Scene::default() } else { s }) });
            }
            if let (Some((car, model, at)), true) = (their_car, hits.last().is_some_and(|t| start.elapsed().as_secs_f64() >= *t)) {
                hits.pop();
                let hit = if hits.is_empty() { CarHit { car, model, at, boom: true, ..Default::default() } } else { CarHit { car, model, at, tyres: 3, windows: 6, doors: 1, body: 90, engine: 60, boom: false } };
                println!("bot: {:.1} s says {hit:?}", start.elapsed().as_secs_f64());
                link.send_event(Event::Story { id: 0, what: Story::CarHit(hit) });
            }
            if let Some(p) = link.flush(now()) {
                let _ = sock.send(&p, to);
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = sock.send(&link.bye(), to);
    println!("bot: done after {seconds} s");
}
