//! Two `Connection`s over a simulated lossy link that drops, delays, reorders and duplicates
//! packets. Every reliable event must arrive exactly once and in order, every packet goes through
//! a real encode/decode, and the interpolated remote player must move smoothly.

use revived_net::proto::{Event, Message, Packet, PlayerState};
use revived_net::{Connection, InterpBuffer, SampleKind};

/// Small deterministic PRNG, so a failure reproduces.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn chance(&mut self, p: f64) -> bool {
        (self.next() % 1_000_000) as f64 / 1e6 < p
    }
    fn range(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

struct Link {
    loss: f64,
    dup: f64,
    /// Base one-way delay and random extra (which is what reorders), µs.
    delay: u64,
    jitter: u64,
    in_transit: Vec<(u64, Vec<u8>)>,
}

impl Link {
    fn send(&mut self, rng: &mut Rng, now: u64, p: &Packet) {
        let bytes = p.encode().expect("encodes");
        let copies = if rng.chance(self.dup) { 2 } else { 1 };
        for _ in 0..copies {
            if !rng.chance(self.loss) {
                let at = now + self.delay + rng.range(self.jitter + 1);
                self.in_transit.push((at, bytes.clone()));
            }
        }
    }
    fn deliver(&mut self, now: u64) -> Vec<Packet> {
        let mut due: Vec<_> = Vec::new();
        self.in_transit.retain(|(at, b)| {
            if *at <= now {
                due.push((*at, b.clone()));
                false
            } else {
                true
            }
        });
        due.sort_by_key(|(at, _)| *at);
        due.into_iter().map(|(_, b)| Packet::decode(&b).expect("decodes")).collect()
    }
}

fn chat(i: u32) -> Event {
    Event::Chat { id: 1, text: format!("msg {i}") }
}

struct Outcome {
    a_got: Vec<Event>,
    b_got: Vec<Event>,
    a: Connection,
    b: Connection,
    max_step: f64,
    extrapolated: u32,
    frozen: u32,
}

/// Client `a` walks along +x at 5 m/s sending State at 20 Hz; server `b` answers with
/// a body-less Events packet. Both send a chat event every `every` ticks while `ticks` run, then
/// the link turns clean for a while so everything can drain.
fn run(seed: u64, ticks: u32, every: u32, loss: f64, jitter: u64) -> Outcome {
    const TICK: u64 = 50_000;
    let mut rng = Rng(seed);
    let mut a = Connection::new(1);
    let mut b = Connection::new(1);
    let mut ab = Link { loss, dup: 0.05, delay: 30_000, jitter, in_transit: vec![] };
    let mut ba = Link { loss, dup: 0.05, delay: 30_000, jitter, in_transit: vec![] };
    let (mut a_got, mut b_got) = (vec![], vec![]);
    let mut interp = InterpBuffer::new();
    let (mut last_x, mut max_step, mut extrapolated) = (None::<f64>, 0.0f64, 0);
    let mut frozen = 0u32;
    let mut was_frozen = false;
    let (mut sent_a, mut sent_b) = (0u32, 0u32);

    let drain = 400;
    for tick in 0..ticks + drain {
        let now = tick as u64 * TICK;
        if tick == ticks {
            ab.loss = 0.0;
            ba.loss = 0.0;
        }
        if tick < ticks && tick % every == 0 {
            a.send_event(chat(sent_a));
            sent_a += 1;
            b.send_event(chat(sent_b));
            sent_b += 1;
        }
        let state = PlayerState { pos: [now as f64 / 1e6 * 5.0, 0.0, 0.0], vel: [5.0, 0.0, 0.0], ..Default::default() };
        let pa = a.build(Message::State { client_time_us: now, state });
        ab.send(&mut rng, now, &pa);
        let pb = b.build(Message::Events);
        ba.send(&mut rng, now, &pb);

        for p in ab.deliver(now) {
            if let Some(r) = b.receive(p) {
                b_got.extend(r.events);
                if let Message::State { client_time_us, state } = r.msg {
                    interp.push(client_time_us, state);
                }
            }
        }
        for p in ba.deliver(now) {
            if let Some(r) = a.receive(p) {
                a_got.extend(r.events);
            }
        }
        // Render at 60 fps between ticks, using the sender's clock (perfect sync here).
        if tick > 10 && tick < ticks {
            for f in 0..3 {
                let t = now + f * TICK / 3;
                if let Some((s, kind)) = interp.sample(t) {
                    if kind == SampleKind::Extrapolated || kind == SampleKind::Frozen {
                        extrapolated += 1;
                    }
                    if kind == SampleKind::Frozen {
                        frozen += 1;
                    }
                    // Catching up after a freeze (> 250 ms with nothing) is a jump by design.
                    if let (Some(x), false) = (last_x, was_frozen) {
                        max_step = max_step.max((s.pos[0] - x).abs());
                    }
                    was_frozen = kind == SampleKind::Frozen;
                    last_x = Some(s.pos[0]);
                }
            }
        }
    }
    assert_eq!(a_got.len() as u32, sent_b);
    assert_eq!(b_got.len() as u32, sent_a);
    Outcome { a_got, b_got, a, b, max_step, extrapolated, frozen }
}

fn assert_in_order(got: &[Event]) {
    for (i, e) in got.iter().enumerate() {
        assert_eq!(*e, chat(i as u32), "event {i} out of order or duplicated");
    }
}

#[test]
fn clean_link_is_smooth_and_complete() {
    let o = run(1, 400, 3, 0.0, 0);
    assert_in_order(&o.a_got);
    assert_in_order(&o.b_got);
    assert_eq!(o.a.unacked_events() + o.b.unacked_events(), 0);
    // 5 m/s at 60 fps is 0.083 m a frame.
    assert!(o.max_step < 0.09, "max step {}", o.max_step);
    assert_eq!((o.extrapolated, o.frozen), (0, 0));
}

#[test]
fn twenty_percent_loss_with_reorder_and_dups() {
    for seed in [2, 3, 4, 5] {
        let o = run(seed, 2000, 2, 0.20, 80_000);
        assert_in_order(&o.a_got);
        assert_in_order(&o.b_got);
        assert_eq!(o.a.unacked_events() + o.b.unacked_events(), 0);
        assert!(o.b.stats.duplicates > 0, "the link did duplicate");
        // Loss only makes the walker extrapolate along its own velocity: no jumps.
        assert!(o.max_step < 0.2, "seed {seed}: max step {}", o.max_step);
        // 3 renders a tick over ~1990 ticks: freezes need 5+ losses in a row, so they're rare.
        assert!(o.frozen < 60, "seed {seed}: {} frozen frames", o.frozen);
    }
}

#[test]
fn burst_of_events_beyond_the_in_flight_limit() {
    // 1 event every tick at 50% loss: the queue grows past 8 and must still drain in order.
    let o = run(6, 600, 1, 0.5, 40_000);
    assert_in_order(&o.a_got);
    assert_in_order(&o.b_got);
    assert_eq!(o.a.unacked_events() + o.b.unacked_events(), 0);
}

#[test]
fn sequence_numbers_wrap() {
    // > 65 536 packets each way.
    let o = run(7, 70_000, 50, 0.1, 60_000);
    assert_in_order(&o.a_got);
    assert_in_order(&o.b_got);
    assert!(o.a.stats.sent > 65_536);
    assert_eq!(o.a.unacked_events() + o.b.unacked_events(), 0);
}
