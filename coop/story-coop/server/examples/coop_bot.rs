//! Upgrade GT(a) test bot: a second player with no game. It joins a Story Co-op server (password and all), says
//! it is in the world, and stands 4 m beside the first other player it hears of, turning slowly, so the host's
//! game has to make a body for it (with `same_character`, the host's own protagonist).
//!
//! `coop_bot <server:port> <password> [name] [seconds]`

use std::net::ToSocketAddrs;
use std::time::{Duration, Instant};

use revived_net::proto::{Event, PlayerState};
use revived_net::{ClientConfig, ClientLink, LinkEvent, LinkState, Socket};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let server = args.get(1).cloned().unwrap_or_else(|| "127.0.0.1:7777".into());
    let password = args.get(2).cloned().unwrap_or_default();
    let name = args.get(3).cloned().unwrap_or_else(|| "TestFriend".into());
    let seconds: u64 = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(120);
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
                LinkEvent::Joined { player_id, players } => println!("bot: joined as #{player_id}, players {players:?}"),
                LinkEvent::Refused { reason, text } => {
                    println!("bot: refused {reason:?}: {text}");
                    return;
                }
                LinkEvent::Snapshot { players, .. } => {
                    if let Some(p) = players.first() {
                        host = Some(p.state.pos);
                        if !said_host {
                            said_host = true;
                            println!("bot: hears player #{} at {:?}", p.id, p.state.pos);
                        }
                    }
                }
                LinkEvent::Event(Event::CoopRole { id, role, flags }) => println!("bot: role of #{id} = {role} (flags {flags})"),
                LinkEvent::Event(Event::SaveSynced { revision, title, .. }) => println!("bot: shared save r{revision} {title:?}"),
                LinkEvent::Event(Event::Chat { id, text }) => println!("bot: chat #{id}: {text}"),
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
                if let Some(p) = link.send_state(st, now()) {
                    let _ = sock.send(&p, to);
                }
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
