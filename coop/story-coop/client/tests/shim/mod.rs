//! What the quality test needs of this version's own ways, apart from the test itself: to measure an older version, put
//! the test next to its code with a shim that does what that version did.

use super::*;

pub const VER: [u16; 3] = [0, 8, 0];

/// How far past the newest report things are drawn on purpose (0 before 0.7.1).
pub const AHEAD_US: u64 = revived_net::AHEAD_DRIVING_US;

/// What comes in wakes the mod's loop. (Until 0.8.0 only events did, and this test had it all taken in the moment it
/// came: it said 28 and 34 ms where the mod had 40 and 46.)
pub const WAKES: bool = true;

/// Before taking in what has arrived.
pub fn set_now(session: &mut Session, now: u64) {
    session.set_now(now);
}

/// The server time the players were sampled at.
pub fn views_at(session: &Session) -> u64 {
    session.views_at_us
}

/// When a state in a snapshot was true (server time).
pub fn state_time(server_time_us: u64, p: &revived_net::proto::SnapshotEntry) -> u64 {
    server_time_us.saturating_sub(u64::from(p.age_us))
}

/// What the net thread does with a message from the tick.
pub fn send(link: &mut ClientLink, m: ToNet, _now: u64, out: &mut Vec<Packet>) {
    match m {
        ToNet::State(s, at) => out.extend(link.send_state(s, at)),
        ToNet::Ambient(v, at) => out.extend(link.send_ambient(&v, at)),
        ToNet::AmbientOffer(on) => link.send_event(Event::AmbientOffer { on }),
        _ => {}
    }
}

pub fn client_flush(link: &mut ClientLink, now: u64, out: &mut Vec<Packet>) {
    while let Some(p) = link.flush(now) {
        out.push(p);
    }
}

pub fn server_flush(srv: &mut Server, now: u64, out: &mut Vec<(Packet, SocketAddr)>) {
    out.extend(srv.flush(now));
}

/// A player's state in the frame being made, `late_us` after it was sampled.
pub fn drawn(s: &PlayerState, late_us: u64) -> PlayerState {
    revived_net::drawn_later(s, late_us)
}

pub type Parked = revived::game::parked::ParkedTurns;

pub use revived_net::motion::Pace;

/// How much faster or slower than the original a car is driven at this moment.
pub fn pace(pace: &mut Pace, now: u64, render: u64) -> f32 {
    pace.at(now, render)
}

/// The host's game has made a frame (`new`), the newest one at `at` (its clock).
/// Returns whether the mod's loop ticks for it.
pub fn frame(game: &mut MockGame, new: bool, at: u64) -> bool {
    if new {
        game.frame_us = Some(at);
    }
    new
}

/// What must not get worse. At the frame rates the games really have (34 and 25 a second, the first session), 0.5.0 had
/// (delay, host's car, traffic, gap, shake, the friend on the host's screen):
/// 49 ms, 0.46 m, 0.47 m, 0.29 m, 0.39, 0.99 m on the good link; 98, 0.49, 0.48, 0.29, 0.51, 0.98 with loss;
/// 66, 1.03, 1.20, 0.42, 0.93, 1.0 with hitches. A game that moves all the time, as the tests had it, hid that.
/// 0.7.0 drew everything 20 ms later than this, no nearer to where it was.
///
/// 0.11.0 goes ahead by up to 80 ms instead of 20: everything is drawn within 30 ms of the server's clock and the host's car
/// is within 0.7 m of where it really is (it was 0.8 to 2 m off), for up to 0.15 m more off its road and less evenness when
/// the other game hangs.
pub fn check(all: &[Quality]) {
    let most = [30.0; 12];
    // Games that hang for a moment again and again, as on 22.12.2026: 232 and 177 ms late, the friend 280 and 165 ms,
    // when 3 waits in 128 were passed over.
    let (all, rough) = all.split_at(most.len());
    let (rough, worst) = rough.split_at(2);
    let [worst] = worst else { panic!("{} cases more", worst.len()) };
    for q in rough {
        assert!(q.delay_ms < 25.0 && q.friend_ms < 25.0 && q.now_off_m < 1.0, "{q:?}");
        assert!(q.car_off_m < 0.9 && q.traffic_off_m < 0.9 && q.friend_off_m < 0.25 && q.shake < 1.6, "{q:?}");
    }
    // Both games hanging every sixth frame: 143 ms late and 4.8 m off with what drives drawn 80 ms ahead at most.
    assert!(worst.delay_ms < 90.0 && worst.now_off_m < 3.5 && worst.car_off_m < 1.3, "{worst:?}");
    for (q, delay) in all.iter().zip(most) {
        assert!(q.delay_ms < delay && q.friend_ms < delay, "{q:?}");
        assert!(q.car_off_m < 0.42 && q.traffic_off_m < 0.36 && q.gap_off_m < 0.35 && q.now_off_m < 0.45, "{q:?}");
        assert!(q.shake < 0.9 && q.kbytes < 110.0, "{q:?}");
    }
    // What is said twice costs something only where packets get lost. (0.7.1 drew the last two 84 and 70 ms late, and
    // the friend 76 ms on both.)
    for i in [0, 2, 3, 4, 6, 8, 9] {
        assert!(all[i].kbytes < 50.0, "{i}: {:?}", all[i]);
    }
    // Without hitches or lag spikes it is even.
    for i in [0, 1, 4, 5, 6, 7, 9] {
        assert!(all[i].shake < 0.2 && all[i].car_off_m < 0.4 && all[i].friend_off_m < 0.25, "{i}: {:?}", all[i]);
    }
    assert!(all[0].dry_pct < 1.0, "{:?}", all[0]);
}
