//! The server program itself and two of the mod's net threads over real sockets, one of them behind a link that delays
//! and loses packets. Takes half a minute and needs the server built:
//! `cargo build --release && cargo test --release -p revived --test real_sockets -- --ignored --nocapture`

use revived::core::mock::MockGame;
use revived::core::net;
use revived::core::session::{Phase, Session};
use revived::core::worldlog::DELAY_MS;
use revived_net::proto::PlayerState;
use revived_net::ClientConfig;
use std::net::{SocketAddr, UdpSocket};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{mpsc::channel, Arc};
use std::time::{Duration, Instant};

const PORT: u16 = 47_801;

/// Ends the server with the test, however that ends.
struct Running(std::process::Child);
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The calling thread is run ahead of the busy ones (1: as the mod's own threads, 2: the link, which is no thread of a PC
/// at all). Left at the usual priority, the test's own threads waited for a core and that was measured.
fn ahead(priority: i32) {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentThread() -> isize;
            fn SetThreadPriority(thread: isize, priority: i32) -> i32;
        }
        // SAFETY: the calling thread's own pseudo handle, and a number.
        unsafe { SetThreadPriority(GetCurrentThread(), priority) };
    }
    #[cfg(not(windows))]
    let _ = priority;
}

/// A link to the server for one player: 15 to 25 ms each way, and one packet in `loss` is lost.
fn bad_link(loss: u64, stop: Arc<AtomicBool>) -> SocketAddr {
    let (near, far) = (UdpSocket::bind("127.0.0.1:0").unwrap(), UdpSocket::bind("127.0.0.1:0").unwrap());
    let at = near.local_addr().unwrap();
    far.connect(("127.0.0.1", PORT)).unwrap();
    near.set_nonblocking(true).unwrap();
    far.set_nonblocking(true).unwrap();
    std::thread::spawn(move || {
        ahead(2);
        let (mut player, mut seed) = (None, 7u64);
        let mut held: Vec<(Instant, bool, Vec<u8>)> = Vec::new();
        let mut buf = [0u8; 2048];
        let mut random = |n: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % n
        };
        while !stop.load(Relaxed) {
            let mut take = |up: bool, data: &[u8]| {
                if random(loss) > 0 {
                    held.push((Instant::now() + Duration::from_micros(15_000 + random(10_000)), up, data.to_vec()));
                }
            };
            while let Ok((n, from)) = near.recv_from(&mut buf) {
                player = Some(from);
                take(true, &buf[..n]);
            }
            while let Ok(n) = far.recv(&mut buf) {
                take(false, &buf[..n]);
            }
            let now = Instant::now();
            held.retain(|(t, up, data)| {
                if *t <= now {
                    let _ = if *up { far.send(data) } else { player.map_or(Ok(0), |p| near.send_to(data, p)) };
                }
                *t > now
            });
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    at
}

/// A game of 30 frames a second, driving at 20 m/s beside the other one. Returns (joined, how far off the other one was
/// seen: 95 % of the time, m, how late, ms).
fn play(name: &str, server: SocketAddr, epoch: Instant, seconds: u64) -> (bool, f64, u32) {
    let (to_tick, from_net) = channel();
    let (to_net, from_tick) = channel();
    let stop = Arc::new(AtomicBool::new(false));
    let v: Vec<u16> = env!("CARGO_PKG_VERSION").split('.').map(|x| x.parse().unwrap()).collect();
    let cfg = ClientConfig { name: name.into(), password: String::new(), version: [v[0], v[1], v[2]], exe_sha256: [0; 32] };
    let (nstop, who) = (stop.clone(), name.to_string());
    let net = std::thread::spawn(move || net::run(server, cfg, epoch, to_tick, from_tick, nstop, false, move |l| println!("{who}: {l}")));
    // As the mod's own loop (`entry.rs`).
    ahead(1);
    let (mut s, mut g) = (Session::new(), MockGame::new());
    let x = |us: u64| us as f64 * 20.0 / 1e6;
    let (mut off, mut late) = (Vec::new(), 0);
    let mut next = 0;
    while epoch.elapsed().as_secs() < seconds {
        let now = epoch.elapsed().as_micros() as u64;
        s.set_now(now);
        while let Ok(m) = from_net.try_recv() {
            if let Some(l) = s.on_net(m) {
                println!("{name}: {l}");
            }
        }
        if now >= next {
            next = now + 33_333;
            g.frame_us = Some(now);
            g.local = Some(PlayerState { pos: [x(now), if name == "host" { 0.0 } else { 5.0 }, 1.0], vel: [20.0, 0.0, 0.0], ..Default::default() });
            for m in s.tick(&mut g, now) {
                let _ = to_net.send(m);
            }
            if let (Some(v), true) = (s.views.first(), now > 12_000_000) {
                late = DELAY_MS[v.id as usize].load(Relaxed);
                // Both count from the same moment, so this is how far behind they are seen, in all.
                off.push((x(now) - v.state.pos[0]) / 20.0 * 1e3);
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let joined = s.phase == Phase::Joined;
    stop.store(true, Relaxed);
    net.join().unwrap();
    off.sort_by(f64::total_cmp);
    (joined && !off.is_empty(), off.get(off.len() * 95 / 100).copied().unwrap_or(f64::NAN), late)
}

#[test]
#[ignore = "needs the built server and half a minute"]
fn the_server_program_over_a_bad_link() {
    let exe = concat!(env!("CARGO_MANIFEST_DIR"), "/../target/release/revived-server.exe");
    let dir = std::env::temp_dir().join(format!("story-coop-real-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let port = PORT.to_string();
    let args = ["--bind", "127.0.0.1", "--port", &port, "--story-coop", "--save-sync-port", "47802", "--save-dir", "save"];
    let _server = Running(Command::new(exe).args(args).current_dir(&dir).stdin(Stdio::null()).spawn().expect("build the server first"));
    std::thread::sleep(Duration::from_millis(500));
    let stop = Arc::new(AtomicBool::new(false));
    let link = bad_link(10, stop.clone());
    let epoch = Instant::now();
    let host = std::thread::spawn(move || play("host", SocketAddr::from(([127, 0, 0, 1], PORT)), epoch, 30));
    let friend = play("friend", link, epoch, 30);
    let host = host.join().unwrap();
    stop.store(true, Relaxed);
    println!("the host sees the friend {:.0} ms behind (drawn {} ms late), the friend the host {:.0} ms ({} ms)", host.1, host.2, friend.1, friend.2);
    assert!(host.0 && friend.0, "both in to the end, and seeing each other");
    assert!(host.1 < 100.0 && friend.1 < 100.0);
}
