//! Story Co-op server integration tests:
//! - Jason/Lucia role assignment
//! - Smart hybrid world authority (follows Story Host when near, own Vice City area when roaming far!)
//! - Mission-entity priority & extended 350 m range
//! - Native Host character-switch follow (`Event::CoopRole` c->s)
//! - Pass the Torch (`/passhost` live Story Host transfer preserving Jason/Lucia roles)
//! - Stealth Wingman (`/stealth`), `/swap`, MissionState relay, and SaveSynced notifications.

use std::net::SocketAddr;

use revived_net::proto::{
    ambient_flags, coop_flags, coop_role, mission_flags, AmbientEntity, AmbientKind, Door, Event, Mark, Packet, PlayerState, Radio,
    CarHit, Scene, Story,
};
use revived_net::{ClientConfig, ClientLink, LinkEvent};
use revived_server::{Config, Server, TICK_US};

const VER: [u16; 3] = [0, 1, 0];

fn addr(port: u16) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], port))
}

fn ccfg(name: &str) -> ClientConfig {
    ClientConfig { name: name.into(), password: String::new(), version: VER, exe_sha256: [7; 32] }
}

fn coop_server() -> Server {
    let mut cfg = Config::default();
    cfg.story_coop = true;
    cfg.ambient = true;
    cfg.host_character = coop_role::JASON;
    cfg.pvp = revived_server::pvp::Rule::Off;
    let mut s = Server::new(cfg, VER);
    s.set_save_state(1, 7778, "Afternoon Delight".into());
    s
}

fn pump(srv: &mut Server, clients: &mut [(ClientLink, SocketAddr)], pos: [[f64; 3]; 2], now_us: u64) -> Vec<(usize, Event)> {
    let mut received = Vec::new();
    let mut to_srv: Vec<(Packet, SocketAddr)> = Vec::new();
    for (idx, (c, a)) in clients.iter_mut().enumerate() {
        let (out, ev) = c.poll(now_us);
        if let Some(LinkEvent::Event(e)) = ev {
            received.push((idx, e));
        }
        for p in out {
            to_srv.push((p, *a));
        }
        let mut st = PlayerState::default();
        st.pos = pos[idx];
        if let Some(p) = c.send_state(st, now_us) {
            to_srv.push((p, *a));
        }
    }
    let mut to_cli = Vec::new();
    for (p, a) in to_srv {
        to_cli.extend(srv.handle(p, a, now_us));
    }
    to_cli.extend(srv.tick(now_us));
    for (p, to) in to_cli {
        if let Some((idx, (c, a))) = clients.iter_mut().enumerate().find(|(_, (_, a))| *a == to) {
            let (out, evs) = c.receive(p, now_us);
            let addr_copy = *a;
            for le in evs {
                if let LinkEvent::Event(ev) = le {
                    received.push((idx, ev));
                }
            }
            for reply in out {
                let _ = srv.handle(reply, addr_copy, now_us);
            }
        }
    }
    received
}

#[test]
fn hybrid_area_authority_roaming_passhost_and_native_switch() {
    let mut srv = coop_server();
    let mut clients = vec![
        (ClientLink::new(ccfg("Host")), addr(5001)),
        (ClientLink::new(ccfg("Friend")), addr(5002)),
    ];
    let mut events = Vec::new();
    let near = [[0.0, 0.0, 10.0], [50.0, 0.0, 10.0]];
    let far = [[0.0, 0.0, 10.0], [400.0, 0.0, 10.0]];

    // 1. Join near each other: Host = Jason (STORY_HOST), Friend = Lucia, Friend follows Host
    for step in 1..=20u64 {
        let t = step * TICK_US;
        if step == 4 {
            clients[0].0.send_event(Event::AmbientOffer { on: true });
            clients[1].0.send_event(Event::AmbientOffer { on: true });
        }
        if step == 10 {
            // Even if Friend gets wanted right next to Host, Host keeps mission area!
            clients[1].0.send_event(Event::Wanted { id: 0, level: 3 });
        }
        events.extend(pump(&mut srv, &mut clients, near, t));
    }
    assert_eq!(srv.story_host_id, Some(1));
    assert_eq!(srv.coop_roles.get(&1), Some(&coop_role::JASON));
    assert_eq!(srv.coop_roles.get(&2), Some(&coop_role::LUCIA));
    assert_eq!(srv.ambient.source_of(1), 1);
    assert_eq!(srv.ambient.source_of(2), 1, "Near Story Host, Partner must follow Host even when wanted");
    assert!(events.iter().any(|(i, e)| *i == 1
        && matches!(e, Event::SaveSynced { revision: 1, sync_port: 7778, title } if title == "Afternoon Delight")));

    // 2. Friend wanders 400 m away to roam Vice City & rob stores during a solo Jason mission -> own area!
    for step in 21..=30u64 {
        pump(&mut srv, &mut clients, far, step * TICK_US);
    }
    assert_eq!(srv.ambient.source_of(1), 1);
    assert_eq!(srv.ambient.source_of(2), 2, "Roaming > 220 m away gives Partner their own Vice City area for robberies");

    // 3. Friend comes back near Host (50 m) -> rejoins Host's mission area!
    for step in 31..=40u64 {
        pump(&mut srv, &mut clients, near, step * TICK_US);
    }
    assert_eq!(srv.ambient.source_of(2), 1, "Returning within 160 m rejoins Story Host's mission area");

    // 4. Pass the Torch (/passhost): Friend (Lucia) becomes Story Host while keeping Jason/Lucia roles!
    clients[0].0.send_event(Event::Chat { id: 0, text: "/passhost".into() });
    for step in 41..=50u64 {
        pump(&mut srv, &mut clients, near, step * TICK_US);
    }
    assert_eq!(srv.story_host_id, Some(2), "Friend must now be Story Host for Lucia-only missions");
    assert_eq!(srv.coop_roles.get(&1), Some(&coop_role::JASON), "Roles stay intact on /passhost");
    assert_eq!(srv.coop_roles.get(&2), Some(&coop_role::LUCIA), "Roles stay intact on /passhost");
    assert_eq!(srv.ambient.source_of(1), 2, "Original Host now follows new Story Host when near");
    assert_eq!(srv.ambient.source_of(2), 2);

    // 5. Stealth wingman toggle (/stealth)
    clients[0].0.send_event(Event::Chat { id: 0, text: "/stealth".into() });
    for step in 51..=60u64 {
        pump(&mut srv, &mut clients, near, step * TICK_US);
    }
    assert!(srv.stealth_players.contains(&1));

    // 6. Native character switch on active Story Host (#2 switches Lucia -> Jason) -> Partner (#1) auto-flips to Lucia!
    clients[1].0.send_event(Event::CoopRole { id: 0, role: coop_role::JASON, flags: coop_flags::STORY_HOST });
    for step in 61..=70u64 {
        pump(&mut srv, &mut clients, near, step * TICK_US);
    }
    assert_eq!(srv.coop_roles.get(&2), Some(&coop_role::JASON));
    assert_eq!(srv.coop_roles.get(&1), Some(&coop_role::LUCIA));

    // 7. Rejoin from the SAME address (restarted client on same port): must receive CoopRole & SaveSynced again!
    clients[0].0 = ClientLink::new(ccfg("Host"));
    let mut rejoin_role = false;
    let mut rejoin_save = false;
    for step in 71..=85u64 {
        for (i, e) in pump(&mut srv, &mut clients, near, step * TICK_US) {
            if i == 0 {
                if matches!(e, Event::CoopRole { id: 1, role: coop_role::LUCIA, .. }) {
                    rejoin_role = true;
                }
                if matches!(e, Event::SaveSynced { revision: 1, sync_port: 7778, .. }) {
                    rejoin_save = true;
                }
            }
        }
    }
    assert!(rejoin_role, "Rejoined client from same address must receive CoopRole");
    assert!(rejoin_save, "Rejoined client from same address must receive SaveSynced");
}

#[test]
fn mission_entities_outrank_civilian_traffic_and_have_extended_range() {
    let mut srv = coop_server();
    srv.ambient.offer(1, true);
    srv.ambient.offer(2, true);
    srv.ambient.set_pinned_host(Some(1));
    srv.ambient.place(&[(1, [0.0, 0.0, 0.0]), (2, [0.0, 0.0, 0.0])], 1_000_000);

    let mut batch = Vec::new();
    for k in 1..=100u16 {
        batch.push(AmbientEntity {
            key: k,
            kind: AmbientKind::Ped,
            model: 0x1111,
            pos: [10.0, 0.0, 0.0],
            rot: [0.0, 0.0, 0.0, 1.0],
            vel: [0.0; 3],
            flags: 0,
        });
    }
    batch.push(AmbientEntity {
        key: 999,
        kind: AmbientKind::Ped,
        model: 0x2222,
        pos: [250.0, 0.0, 0.0],
        rot: [0.0, 0.0, 0.0, 1.0],
        vel: [0.0; 3],
        flags: ambient_flags::MISSION,
    });
    for chunk in batch.chunks(12) {
        srv.ambient.report(1, chunk, 1_000_000, 1_000_000);
    }
    let relayed = srv.ambient.near(2, [0.0, 0.0, 0.0]);
    assert_eq!(relayed[0].key, 999, "Mission entity must be prioritized first even at 250 m");
    assert_ne!(relayed[0].flags & ambient_flags::MISSION, 0);
}

#[test]
fn passhost_is_blocked_during_active_mission_and_allowed_after() {
    let mut srv = coop_server();
    let mut clients = vec![
        (ClientLink::new(ccfg("Jason")), addr(3001)),
        (ClientLink::new(ccfg("Lucia")), addr(3002)),
    ];
    let near = [[0.0, 0.0, 0.0], [5.0, 0.0, 0.0]];
    for step in 1..=20u64 {
        let _ = pump(&mut srv, &mut clients, near, step * TICK_US);
    }
    // Host reports active mission
    clients[0].0.send_event(Event::MissionState {
        host_id: 1,
        flags: mission_flags::ACTIVE,
        waypoint_x: 100.0,
        waypoint_y: 200.0,
        title: "Afternoon Delight".into(),
    });
    for step in 21..=30u64 {
        let _ = pump(&mut srv, &mut clients, near, step * TICK_US);
    }
    let blocked = srv.pass_story_host(1);
    assert!(blocked.contains("active mission"), "must block mid-mission /passhost, got: {blocked}");
    assert_eq!(srv.story_host_ip(), Some(addr(3001).ip()));

    // Host finishes mission -> /passhost now succeeds
    clients[0].0.send_event(Event::MissionState {
        host_id: 1,
        flags: 0,
        waypoint_x: 0.0,
        waypoint_y: 0.0,
        title: "Afternoon Delight".into(),
    });
    for step in 31..=40u64 {
        let _ = pump(&mut srv, &mut clients, near, step * TICK_US);
    }
    let ok = srv.pass_story_host(1);
    assert!(ok.contains("transferred"), "post-mission /passhost should succeed, got: {ok}");
    assert_eq!(srv.story_host_ip(), Some(addr(3002).ip()));
}

/// Every report of a moving car goes out once, stamped with the moment the host saw it: the friend's game draws the
/// host's world at that moment. (Sent again with a new time, or moved ahead by guess, its copy drove in jerks.)
#[test]
fn each_report_is_relayed_with_its_own_time() {
    let mut a = revived_server::ambient::Ambient::default();
    a.offer(1, true);
    a.set_pinned_host(Some(1));
    a.join(2);
    let x = |us: u64| us as f64 * 20.0 / 1e6;
    let car = |us: u64| AmbientEntity { key: 5, model: 1, pos: [x(us), 0.0, 0.0], vel: [20.0, 0.0, 0.0], flags: ambient_flags::DRIVEN, ..Default::default() };
    let (mut since, mut got, mut sent) = (0, Vec::new(), 0);
    for ms in 0..3_000u64 {
        let now = ms * 1000;
        if ms % 107 == 3 {
            a.report_at(1, &[car(now - 2_000)], now, now - 2_000, now);
            sent += 1;
        }
        if ms % 50 == 0 {
            a.place(&[(1, [0.0; 3]), (2, [10.0, 0.0, 0.0])], now);
            assert!(a.relay_due(now), "every server tick");
            for (t, list) in a.relay(2, [10.0, 0.0, 0.0], [0.0; 3], since) {
                for e in list {
                    assert!((e.pos[0] - x(t)).abs() < 1e-9, "the place and the time belong together");
                    got.push(t);
                }
            }
            since = a.heard();
        }
    }
    assert!(got.windows(2).all(|w| w[1] > w[0]), "in order, none twice");
    assert!(got.len() >= sent - 1, "{} of {sent}", got.len());
}

#[test]
fn a_fast_player_hears_of_cars_far_ahead_and_of_what_is_gone() {
    let mut a = revived_server::ambient::Ambient::default();
    a.offer(1, true);
    a.set_pinned_host(Some(1));
    a.join(2);
    let car = |key: u16, y: f64, flags: u8| AmbientEntity { key, model: 1, pos: [0.0, y, 0.0], flags, ..Default::default() };
    a.report(1, &[car(1, 240.0, 0), car(2, 240.0, ambient_flags::PARKED), car(3, -240.0, 0), car(4, 300.0, ambient_flags::GONE)], 0, 0);
    let keys = |a: &mut revived_server::ambient::Ambient, vel: [f32; 3]| {
        let mut k: Vec<u16> = a.relay(2, [0.0; 3], vel, 0).into_values().flatten().map(|e| e.key).collect();
        k.sort();
        k
    };
    assert_eq!(keys(&mut a, [0.0; 3]), vec![4], "standing: 240 m is out of range");
    assert_eq!(keys(&mut a, [0.0, 30.0, 0.0]), vec![1, 2, 4], "at 30 m/s: what is ahead, not what is behind");
}

/// A car the friend drives into is theirs until it has come to rest; the server is the referee.
#[test]
fn a_car_is_lent_to_one_player_at_a_time_and_comes_back() {
    use revived_server::ambient::LOAN_TTL_US;
    let mut a = revived_server::ambient::Ambient::default();
    for id in [1, 2, 3] {
        a.offer(id, true);
    }
    a.set_pinned_host(Some(1));
    let places = [(1, [0.0; 3]), (2, [5.0, 0.0, 0.0]), (3, [6.0, 0.0, 0.0])];
    a.place(&places, 0);
    let car = |key: u16, flags: u8| AmbientEntity { key, model: 1, pos: [8.0, 0.0, 0.0], rot: [7.0, 9.0, 0.0, 1.0], flags, ..Default::default() };
    let loan = |key: u16, more: u8| car(key, ambient_flags::LOAN | more);
    a.report(1, &[car(10, 0), car(11, ambient_flags::MISSION | ambient_flags::DRIVEN), car(12, ambient_flags::MISSION | ambient_flags::PARKED)], 0, 0);
    let heard = |a: &mut revived_server::ambient::Ambient, id: u8| a.near(id, [5.0, 0.0, 0.0]).iter().map(|e| e.key).collect::<Vec<_>>();
    assert_eq!(heard(&mut a, 2).len(), 3);

    let (host, passed) = a.lend(2, &[loan(10, 0)], 1_000).unwrap();
    assert_eq!((host, passed.len(), passed[0].rot), (1, 1, [2.0, 0.0, 0.0, 1.0]), "to the host, signed with the player's id");
    assert!(!heard(&mut a, 2).contains(&10), "who runs it doesn't hear the host's word on it");
    assert!(heard(&mut a, 3).contains(&10), "others still do");
    assert!(a.lend(3, &[loan(10, 0)], 2_000).is_none(), "one at a time");
    assert!(a.lend(2, &[loan(11, 0)], 2_000).is_none(), "not a car a mission is moving");
    assert!(a.lend(2, &[loan(12, 0)], 2_000).is_some(), "a parked one that a script owns (the host's own car) is fine");
    assert!(a.lend(2, &[loan(99, 0)], 2_000).is_none(), "nothing the host hasn't reported");
    assert!(a.lend(2, &[car(10, 0)], 2_000).is_none(), "not without saying so");
    assert!(a.lend(1, &[loan(10, 0)], 2_000).is_none(), "the host has it already");
    let far = AmbientEntity { pos: [5000.0, 0.0, 0.0], ..loan(10, 0) };
    assert!(a.lend(2, &[far], 2_000).is_none(), "not across the map");

    assert!(a.lend(2, &[loan(10, ambient_flags::GONE)], 3_000).is_some(), "given back");
    assert!(heard(&mut a, 2).contains(&10));
    assert!(a.lend(3, &[loan(10, 0)], 4_000).is_some(), "free for the next one");
    a.report(1, &[car(10, 0)], 1, 4_000 + LOAN_TTL_US + 1);
    assert!(a.relay_due(4_000 + LOAN_TTL_US + 1));
    assert!(a.lend(2, &[loan(10, 0)], 4_000 + LOAN_TTL_US + 2).is_some(), "someone who falls silent loses it");
}

/// Host and friend, joined and near each other, the friend following the host.
fn two_joined() -> (Server, Vec<(ClientLink, SocketAddr)>, u64) {
    let mut srv = coop_server();
    let mut clients = vec![(ClientLink::new(ccfg("Host")), addr(5001)), (ClientLink::new(ccfg("Friend")), addr(5002))];
    let mut t = 0;
    for step in 1..=20u64 {
        t = step * TICK_US;
        if step == 4 {
            clients[0].0.send_event(Event::AmbientOffer { on: true });
            clients[1].0.send_event(Event::AmbientOffer { on: true });
        }
        pump(&mut srv, &mut clients, [[0.0; 3], [20.0, 0.0, 0.0]], t);
    }
    assert_eq!(srv.ambient.source_of(2), 1);
    (srv, clients, t)
}

fn at_x(x: f64) -> PlayerState {
    PlayerState { pos: [x, 0.0, 0.0], ..Default::default() }
}

/// What `c` passes on of other players: (when it was true, x).
fn seen(c: &mut ClientLink, out: Vec<(Packet, SocketAddr)>, to: SocketAddr, now: u64) -> Vec<(u64, f64)> {
    let mut v = Vec::new();
    for (p, _) in out.into_iter().filter(|(_, a)| *a == to) {
        let p = Packet::decode(&p.encode().unwrap()).unwrap();
        for e in c.receive(p, now).1 {
            if let LinkEvent::Snapshot { server_time_us, players } = e {
                v.extend(players.iter().map(|e| (server_time_us - u64::from(e.age_us), e.state.pos[0])));
            }
        }
    }
    v
}

/// The friend's link holds everything back for a while: the states it then lets through at once are all shown.
#[test]
fn states_that_arrive_together_are_all_passed_on() {
    let (mut srv, mut clients, t) = two_joined();
    let packets: Vec<Packet> = (1..=10u64).map(|i| clients[1].0.send_state(at_x(20.0 + i as f64), t + i * 33_000).unwrap()).collect();
    let now = t + 340_000;
    for p in packets {
        srv.handle(p, addr(5002), now);
    }
    let out = srv.flush(now);
    let got = seen(&mut clients[0].0, out, addr(5001), now);
    assert_eq!(got.iter().map(|g| g.1).collect::<Vec<_>>(), (21..=30).map(f64::from).collect::<Vec<_>>());
    assert!(got.windows(2).all(|w| w[1].0 - w[0].0 > 30_000), "each with its own time: {got:?}");
    // The same ones again with the next ticks: nothing new.
    let mut again = srv.tick(now + 1_000);
    again.extend(srv.tick(now + 51_000));
    assert_eq!(seen(&mut clients[0].0, again, addr(5001), now + 51_000), []);
}

/// A state overtaken by the traffic report sent right after it is still the newest word on that player.
#[test]
fn a_state_overtaken_by_another_kind_of_packet_counts() {
    let (mut srv, mut clients, t) = two_joined();
    let state = clients[0].0.send_state(at_x(5.0), t + 33_000).unwrap();
    let car = AmbientEntity { key: 1, kind: AmbientKind::Vehicle, model: 1, rot: [0.0, 0.0, 0.0, 1.0], ..Default::default() };
    let traffic = clients[0].0.send_ambient(&[car], t + 33_000).remove(0);
    let now = t + 40_000;
    srv.handle(traffic, addr(5001), now);
    srv.handle(state, addr(5001), now);
    let out = srv.flush(now);
    assert_eq!(seen(&mut clients[1].0, out, addr(5002), now).iter().map(|g| g.1).collect::<Vec<_>>(), [5.0]);
}

/// The friend's router gives their packets another port: they play on under the same id.
#[test]
fn a_player_whose_port_changes_stays_in() {
    let (mut srv, mut clients, t) = two_joined();
    clients[1].1 = addr(6002);
    let mut moved = Vec::new();
    for step in 1..=240u64 {
        moved = pump(&mut srv, &mut clients, [[0.0; 3], [20.0, 0.0, 0.0]], t + step * TICK_US);
        assert_eq!(srv.player_count(), 2, "after {step} ticks");
    }
    assert!(!moved.iter().any(|(_, e)| matches!(e, Event::Leave { .. })));
    assert_eq!(clients[1].0.player_id(), Some(2));
    assert!(clients[1].0.conn().unacked_events() == 0);
    // Somebody else's PC can't take the place over.
    let stranger = SocketAddr::from(([10, 0, 0, 9], 6002));
    let p = clients[1].0.send_state(at_x(999.0), t + 20_000_000).unwrap();
    srv.handle(p, stranger, t + 20_000_000);
    assert!(srv.states().iter().all(|(_, _, _, s)| s.pos[0] < 900.0));
}

/// Back from roaming: the friend gets all the host has at once, also parked cars whose turn was before.
#[test]
fn who_comes_back_to_the_host_gets_its_whole_world() {
    let (mut srv, mut clients, mut t) = two_joined();
    let far = [[0.0; 3], [600.0, 0.0, 0.0]];
    for _ in 0..10 {
        t += TICK_US;
        pump(&mut srv, &mut clients, far, t);
    }
    assert_eq!(srv.ambient.source_of(2), 2, "roams on their own");
    let parked = AmbientEntity { key: 77, kind: AmbientKind::Vehicle, model: 1, rot: [0.0, 0.0, 0.0, 1.0], flags: ambient_flags::PARKED, ..Default::default() };
    let p = clients[0].0.send_ambient(&[parked], t).remove(0);
    srv.handle(p, addr(5001), t);
    t += TICK_US;
    pump(&mut srv, &mut clients, far, t);
    // The friend's next state is beside the host: the change of source, and then the parked car without a new word on it.
    let mut got = Vec::new();
    for _ in 0..3 {
        t += TICK_US;
        let s = clients[1].0.send_state(at_x(20.0), t).unwrap();
        srv.handle(s, addr(5002), t);
        for (p, _) in srv.tick(t).into_iter().filter(|(_, a)| *a == addr(5002)) {
            for e in clients[1].0.receive(p, t).1 {
                if let LinkEvent::Ambient { entities, .. } = e {
                    got.extend(entities.iter().map(|e| e.key));
                }
            }
        }
    }
    assert_eq!(srv.ambient.source_of(2), 1);
    assert_eq!(got, [77]);
}

/// "No longer wanted" is said once: over the rate limit it still counts.
#[test]
fn the_end_of_a_wanted_level_is_never_dropped() {
    let (mut srv, mut clients, t) = two_joined();
    for i in 0..20u8 {
        clients[1].0.send_event(Event::Wanted { id: 0, level: 1 + i % 2 });
    }
    clients[1].0.send_event(Event::Wanted { id: 0, level: 0 });
    let mut last = None;
    for step in 1..=10u64 {
        for (who, e) in pump(&mut srv, &mut clients, [[0.0; 3], [20.0, 0.0, 0.0]], t + step * 1_000) {
            if let (0, Event::Wanted { level, .. }) = (who, e) {
                last = Some(level);
            }
        }
    }
    assert_eq!(last, Some(0));
    assert!(srv.combat.wanted_dropped > 0);
}

/// A friend across the internet.
fn away(port: u16) -> SocketAddr {
    SocketAddr::from(([203, 0, 113, 7], port))
}

fn run(srv: &mut Server, clients: &mut [(ClientLink, SocketAddr)], t: &mut u64, ticks: u64) -> Vec<(usize, Event)> {
    let mut got = Vec::new();
    for _ in 0..ticks {
        *t += TICK_US;
        got.extend(pump(srv, clients, [[0.0, 0.0, 0.0], [5.0, 0.0, 0.0]], *t));
    }
    got
}

/// The server was started again and the friend's game, which tries by itself, is in before the host's has loaded.
#[test]
fn the_friend_is_not_the_story_host_for_being_there_first() {
    let (mut srv, mut t) = (coop_server(), 0);
    let mut clients = vec![(ClientLink::new(ccfg("Friend")), away(5002))];
    run(&mut srv, &mut clients, &mut t, 10);
    assert_eq!(srv.player_count(), 1);
    assert_eq!((srv.story_host_id, srv.story_host_ip()), (None, None), "may not upload saves either");
    assert_eq!(srv.coop_roles.get(&1), Some(&coop_role::LUCIA));
    clients.push((ClientLink::new(ccfg("Host")), addr(5001)));
    run(&mut srv, &mut clients, &mut t, 10);
    assert_eq!(srv.story_host_id, Some(2));
    assert_eq!((srv.coop_roles.get(&1), srv.coop_roles.get(&2)), (Some(&coop_role::LUCIA), Some(&coop_role::JASON)));
}

/// After `/passhost` the friend leads, also when the host's game is started again meanwhile, and when their own link
/// drops; once both are gone the campaign is the host's again, with the host's character.
#[test]
fn a_story_host_made_by_passhost_stays_one() {
    let (mut srv, mut t) = (coop_server(), 0);
    let mut clients = vec![(ClientLink::new(ccfg("Host")), addr(5001)), (ClientLink::new(ccfg("Friend")), away(5002))];
    run(&mut srv, &mut clients, &mut t, 10);
    assert!(srv.pass_story_host(1).contains("transferred"));
    let bye = clients[0].0.bye();
    srv.handle(bye, addr(5001), t);
    clients[0] = (ClientLink::new(ccfg("Host")), addr(5011));
    run(&mut srv, &mut clients, &mut t, 10);
    let id = |srv: &Server, name: &str| srv.player_names().iter().find(|(_, n)| n == name).map(|(id, _)| *id);
    assert_eq!(srv.story_host_id, id(&srv, "Friend"));
    let bye = clients[1].0.bye();
    srv.handle(bye, away(5002), t);
    assert_eq!(srv.story_host_id, None);
    clients[1] = (ClientLink::new(ccfg("Friend")), away(5012));
    run(&mut srv, &mut clients, &mut t, 10);
    assert_eq!(srv.story_host_id, id(&srv, "Friend"), "back, and still the one");
    for i in [0, 1] {
        let bye = clients[i].0.bye();
        srv.handle(bye, clients[i].1, t);
    }
    let mut clients = vec![(ClientLink::new(ccfg("Host")), addr(5021))];
    run(&mut srv, &mut clients, &mut t, 10);
    assert_eq!(srv.story_host_id, id(&srv, "Host"));
    assert_eq!(srv.coop_roles.values().copied().collect::<Vec<_>>(), [coop_role::JASON]);
}

/// The server was started again: a player who still thinks they are in hears so with their next packet.
#[test]
fn who_the_server_does_not_know_is_told_at_once() {
    let (mut srv, mut t) = (coop_server(), 0);
    let mut clients = vec![(ClientLink::new(ccfg("Friend")), away(5002))];
    run(&mut srv, &mut clients, &mut t, 10);
    let mut fresh = coop_server();
    let p = clients[0].0.send_state(at_x(1.0), t).unwrap();
    let size = p.encode().unwrap().len();
    let out = fresh.handle(p, away(5002), t);
    assert_eq!(out.len(), 1);
    assert!(out[0].0.encode().unwrap().len() < size);
    let (_, evs) = clients[0].0.receive(out[0].0.clone(), t);
    assert_eq!(evs, [LinkEvent::Closed]);
    assert!(fresh.handle(clients[0].0.bye(), away(5002), t).is_empty(), "no Bye for a Bye");
}

#[test]
fn a_place_that_is_none_is_not_taken() {
    let (mut srv, mut clients, t) = two_joined();
    let was = srv.states().len();
    let p = clients[1].0.send_state(at_x(f64::NAN), t + 10_000).unwrap();
    srv.handle(p, clients[1].1, t + 10_000);
    assert_eq!(srv.states().len(), was);
    assert!(srv.states().iter().all(|(_, _, _, s)| s.pos[0].is_finite()));
}

/// Their last word on where they are and their goodbye come in together, as they do when a game closes. Passed on after
/// the goodbye, it made them a new body in the other game that nobody ever took away.
#[test]
fn who_has_left_is_not_passed_on_any_more() {
    let (mut srv, mut clients, t) = two_joined();
    let (friend, host, t) = (clients[1].1, clients[0].1, t + 10_000);
    let state = clients[1].0.send_state(at_x(7.0), t).unwrap();
    let bye = clients[1].0.bye();
    srv.handle(state, friend, t);
    srv.handle(bye, friend, t);
    let out = srv.flush(t);
    assert!(seen(&mut clients[0].0, out, host, t).is_empty());
}

/// On a link that loses packets states go out twice. The second is the same moment, not a later one.
#[test]
fn a_state_said_twice_is_one_state() {
    let (mut srv, mut clients, t) = two_joined();
    let (friend, host) = (clients[1].1, clients[0].1);
    let mut heard = Vec::new();
    for i in 1..=20u64 {
        let at = t + i * 30_000;
        for (late, now) in [(0, at + 5_000), (1, at + 13_000)] {
            let p = clients[1].0.send_state(at_x(i as f64), at).unwrap();
            srv.handle(p, friend, now);
            let out = srv.flush(now);
            let got = seen(&mut clients[0].0, out, host, now);
            assert_eq!(got.len(), 1 - late, "{i}");
            heard.extend(got);
        }
    }
    assert!(heard.windows(2).all(|w| (w[1].0 - w[0].0).abs_diff(30_000) < 100), "{heard:?}");
}

/// A number that is none in a car's place or speed would be handed to the other game as the place of its copy.
#[test]
fn a_car_whose_place_is_none_is_not_passed_on() {
    use revived_net::proto::VehicleState;
    let (mut srv, mut clients, t) = two_joined();
    let (friend, host, t) = (clients[1].1, clients[0].1, t + 10_000);
    for bad in [VehicleState { pos: [f64::NAN, 0.0, 0.0], ..Default::default() }, VehicleState { vel: [0.0, f32::INFINITY, 0.0], ..Default::default() }] {
        let mut s = at_x(3.0);
        s.set_vehicle(Some(bad));
        let p = clients[1].0.send_state(s, t).unwrap();
        srv.handle(p, friend, t);
        let out = srv.flush(t);
        assert!(seen(&mut clients[0].0, out, host, t).is_empty());
    }
}

fn story_of(events: &[(usize, Event)], who: usize) -> Vec<(u8, Story)> {
    events
        .iter()
        .filter_map(|(i, e)| match e {
            Event::Story { id, what } if *i == who => Some((*id, what.clone())),
            _ => None,
        })
        .collect()
}

fn play(srv: &mut Server, clients: &mut [(ClientLink, SocketAddr)], from: u64, steps: u64) -> Vec<(usize, Event)> {
    let near = [[0.0, 0.0, 10.0], [20.0, 0.0, 10.0]];
    (from + 1..=from + steps).flat_map(|s| pump(srv, clients, near, s * TICK_US)).collect()
}

/// 0.9.0: markers, the objective and cutscenes come from the Story Host alone; radio, doors and votes from either.
#[test]
fn only_the_story_host_tells_the_story_and_a_late_friend_hears_it() {
    let mut srv = coop_server();
    let mut clients = vec![(ClientLink::new(ccfg("Host")), addr(5001))];
    play(&mut srv, &mut clients, 0, 10);
    let marks = Story::Marks(vec![Mark { key: 9, kind: 1, style: 2, at: [5.0, 6.0, 7.0], radius: 0.0 }]);
    let objective = Story::Objective { text: "Follow Dre'Quan.".into(), shown: true };
    let scene = Story::Scene(Scene { name: 44, rot: [0.0, 0.0, 0.0, 1.0], ..Default::default() });
    for what in [&marks, &objective, &scene] {
        clients[0].0.send_event(Event::Story { id: 0, what: what.clone() });
    }
    play(&mut srv, &mut clients, 10, 10);

    // The friend joins in the middle of the mission.
    clients.push((ClientLink::new(ccfg("Friend")), addr(5002)));
    let got = story_of(&play(&mut srv, &mut clients, 20, 25), 1);
    for what in [&marks, &objective, &scene] {
        assert!(got.contains(&(1, what.clone())), "{what:?} in {got:?}");
    }

    // The friend can't tell the story, but their car's radio, a door and a vote reach the host.
    let radio = Story::Radio(Radio { car: 2, station: 77, ..Default::default() });
    let door = Story::Door(Door { model: 3, at: [1.0, 2.0, 3.0], open: 90, locked: false });
    for what in [Story::Marks(Vec::new()), radio.clone(), door.clone(), Story::SkipVote { name: 44 }] {
        clients[1].0.send_event(Event::Story { id: 0, what });
    }
    let got = story_of(&play(&mut srv, &mut clients, 45, 20), 0);
    assert_eq!(got, vec![(2, radio), (2, door), (2, Story::SkipVote { name: 44 })]);

    // A place that is no place goes nowhere.
    clients[1].0.send_event(Event::Story { id: 0, what: Story::Door(Door { at: [f32::NAN, 0.0, 0.0], ..Default::default() }) });
    assert!(story_of(&play(&mut srv, &mut clients, 65, 10), 0).is_empty());

    // The host passes it on: what they told comes off both screens, and now the friend tells it.
    clients[0].0.send_event(Event::MissionState { host_id: 0, flags: 0, waypoint_x: 0.0, waypoint_y: 0.0, title: String::new() });
    play(&mut srv, &mut clients, 75, 5);
    clients[0].0.send_event(Event::Chat { id: 0, text: "/passhost".into() });
    let got = story_of(&play(&mut srv, &mut clients, 80, 20), 1);
    assert!(got.contains(&(0, Story::Marks(Vec::new()))), "{got:?}");
    assert!(got.contains(&(0, Story::Scene(Scene::default()))), "{got:?}");
    clients[1].0.send_event(Event::Story { id: 0, what: marks.clone() });
    let got = story_of(&play(&mut srv, &mut clients, 100, 10), 0);
    assert_eq!(got, vec![(2, marks)]);
}

/// Upgrade GT(a): what a player did to another's car reaches that player, whoever hosts; about nobody's car, nothing goes out.
#[test]
fn a_hit_on_a_players_car_reaches_them() {
    let mut srv = coop_server();
    let mut clients = vec![(ClientLink::new(ccfg("Host")), addr(5001)), (ClientLink::new(ccfg("Friend")), addr(5002))];
    play(&mut srv, &mut clients, 0, 20);
    let hit = |car: u8| Story::CarHit(CarHit { car, model: 0xB8A9_CFAD, tyres: 3, body: 90, boom: true, ..Default::default() });
    clients[1].0.send_event(Event::Story { id: 0, what: hit(1) });
    clients[1].0.send_event(Event::Story { id: 0, what: hit(9) });
    assert_eq!(story_of(&play(&mut srv, &mut clients, 20, 15), 0), vec![(2, hit(1))]);
    // Their own car blew up.
    clients[0].0.send_event(Event::Story { id: 0, what: hit(1) });
    assert_eq!(story_of(&play(&mut srv, &mut clients, 35, 15), 1), vec![(1, hit(1))]);
}

/// The Story Host leaves in the middle of a cutscene: the friend isn't left in it.
#[test]
fn a_story_host_who_leaves_takes_the_cutscene_with_them() {
    let mut srv = coop_server();
    let mut clients = vec![(ClientLink::new(ccfg("Host")), addr(5001)), (ClientLink::new(ccfg("Friend")), addr(5002))];
    play(&mut srv, &mut clients, 0, 15);
    clients[0].0.send_event(Event::Story { id: 0, what: Story::Scene(Scene { name: 44, rot: [0.0, 0.0, 0.0, 1.0], ..Default::default() }) });
    play(&mut srv, &mut clients, 15, 10);
    let mut friend = vec![clients.remove(1)];
    // The host goes silent; the server drops them after 10 s.
    let mut got = Vec::new();
    for step in 26..=26 + 12 * 20u64 {
        got.extend(pump(&mut srv, &mut friend, [[0.0; 3]; 2], step * TICK_US));
    }
    assert!(story_of(&got, 0).contains(&(0, Story::Scene(Scene::default()))));
}

/// The friend cannot take the Story Host, nor swap the characters: the host's save of the last moments went under theirs.
#[test]
fn only_the_story_host_passes_it_on_and_swaps() {
    let (mut srv, mut t) = (coop_server(), 0);
    let mut clients = vec![(ClientLink::new(ccfg("Host")), addr(5001)), (ClientLink::new(ccfg("Friend")), away(5002))];
    run(&mut srv, &mut clients, &mut t, 10);
    let (roles, host) = (srv.coop_roles.clone(), srv.story_host_id);
    for cmd in ["/passhost", "/swap"] {
        clients[1].0.send_event(Event::Chat { id: 0, text: cmd.into() });
    }
    run(&mut srv, &mut clients, &mut t, 10);
    assert_eq!((srv.story_host_id, &srv.coop_roles), (host, &roles));
    assert!(srv.swap_coop_roles(1).starts_with("Swapped"));
    assert_ne!(srv.coop_roles, roles);
}

/// The friend's clock follows the Story Host's game, not one the server made up (noon, whatever the save said).
#[test]
fn the_time_of_day_is_the_story_hosts() {
    let (mut srv, mut t) = (coop_server(), 0);
    let mut clients = vec![(ClientLink::new(ccfg("Host")), addr(5001)), (ClientLink::new(ccfg("Friend")), away(5002))];
    let clocks = |events: &[(usize, Event)]| -> Vec<(usize, u16)> {
        events.iter().filter_map(|(i, e)| if let Event::Clock { minutes } = e { Some((*i, *minutes)) } else { None }).collect()
    };
    let got = run(&mut srv, &mut clients, &mut t, 700);
    assert_eq!(clocks(&got), [], "no clock of the server's own");
    clients[1].0.send_event(Event::Clock { minutes: 600 });
    clients[0].0.send_event(Event::Clock { minutes: 107 });
    let got = run(&mut srv, &mut clients, &mut t, 20);
    assert_eq!(clocks(&got), [(1, 107)], "the host's, to the friend alone");
    // The friend comes back a minute later: the host's time as it has gone on.
    run(&mut srv, &mut clients, &mut t, 60 * 20);
    let bye = clients[1].0.bye();
    srv.handle(bye, away(5002), t * TICK_US);
    clients[1] = (ClientLink::new(ccfg("Friend")), away(5012));
    let got = run(&mut srv, &mut clients, &mut t, 10);
    let back = clocks(&got);
    assert!(matches!(back[..], [(1, 137..=139)]), "{back:?}");
}

/// Upgrade GT(a): with `same_character` both players play the Story Host's protagonist, also after the host
/// switches character and after /swap.
#[test]
fn same_character_gives_the_partner_the_hosts_protagonist() {
    let mut cfg = Config::default();
    cfg.story_coop = true;
    cfg.host_character = coop_role::JASON;
    cfg.same_character = true;
    cfg.pvp = revived_server::pvp::Rule::Off;
    let mut srv = Server::new(cfg, VER);
    srv.set_save_state(1, 7778, "Save".into());
    let mut clients = vec![
        (ClientLink::new(ccfg("Host")), addr(5101)),
        (ClientLink::new(ccfg("Friend")), addr(5102)),
    ];
    let near = [[0.0, 0.0, 10.0], [20.0, 0.0, 10.0]];
    for step in 1..=20u64 {
        pump(&mut srv, &mut clients, near, step * TICK_US);
    }
    assert_eq!(srv.story_host_id, Some(1));
    assert_eq!(srv.coop_roles.get(&1), Some(&coop_role::JASON));
    assert_eq!(srv.coop_roles.get(&2), Some(&coop_role::JASON), "partner plays Jason too");

    // The host switches to Lucia in the game: the partner follows to Lucia.
    clients[0].0.send_event(Event::CoopRole { id: 0, role: coop_role::LUCIA, flags: coop_flags::STORY_HOST });
    for step in 21..=30u64 {
        pump(&mut srv, &mut clients, near, step * TICK_US);
    }
    assert_eq!(srv.coop_roles.get(&1), Some(&coop_role::LUCIA));
    assert_eq!(srv.coop_roles.get(&2), Some(&coop_role::LUCIA));

    // /swap turns both over together.
    clients[0].0.send_event(Event::Chat { id: 0, text: "/swap".into() });
    for step in 31..=40u64 {
        pump(&mut srv, &mut clients, near, step * TICK_US);
    }
    assert_eq!(srv.coop_roles.get(&1), Some(&coop_role::JASON));
    assert_eq!(srv.coop_roles.get(&2), Some(&coop_role::JASON));
}
