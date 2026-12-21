//! `Connection`: one end of a peer link, with no I/O of its own. It stamps outgoing packets
//! (`seq`, `ack`, `ackbits`, reliable part) and makes sense of incoming ones (duplicates, stale
//! packets, acks, in-order reliable delivery). The caller owns the socket and the clock.

use std::collections::{BTreeMap, VecDeque};

use revived_proto::{Event, Header, Message, Packet, MAX_PACKET, MAX_RELIABLE_IN_FLIGHT};

use crate::seq::{seq_diff, seq_newer};

/// How many sent packets we remember for acks. Must cover `ackbits` (32) plus slack.
const SENT_WINDOW: usize = 256;
/// Bytes kept free in a packet for the header and reliable-part count.
const RELIABLE_OVERHEAD: usize = 1;
/// Largest gap ahead of the next expected `rseq` we buffer. The sender has at most [`IN_FLIGHT`] on their way.
const RECV_WINDOW: i32 = 1024;
/// An event this small goes along with every tick's packets until it is acked: a lost one costs a tick, not a round
/// trip. A larger one (an outfit, a car's parts) is sent again only when its ack is overdue. Sent with every packet, as
/// all of them were, one outfit went out a dozen times before its ack could be back, and held up the traffic.
const SMALL_EVENT: usize = 64;
/// Packets sent within this are one tick's: no event goes out twice in it.
const SAME_TICK_US: u64 = 10_000;
/// A large event is sent again after a round trip and a half plus this, within these.
const ACK_SLACK_US: u64 = 30_000;
const RESEND_US: std::ops::RangeInclusive<u64> = 60_000..=500_000;
/// This many newer packets have arrived and this one hasn't: it is lost, not late.
const LOST_AFTER: i32 = 3;
/// Most events on their way at once. (A packet holds [`MAX_RELIABLE_IN_FLIGHT`], and that was the limit here too: eight
/// per round trip, which a shootout on a long link asks for twice over, and everything after them waited seconds.)
const IN_FLIGHT: usize = 64;
/// Of large ones no more than this many bytes: what a link with 100 ms there and back carries at 1.3 Mbit/s.
const LARGE_IN_FLIGHT: usize = 16_000;
/// Events that came in are acked this soon, if no packet that goes out anyway has done it. A game that is loading says
/// nothing but a ping a second, and got four events a second.
const ACK_WITHIN_US: u64 = 10_000;
/// Assumed until the first ack.
const FIRST_RTT_US: u64 = 100_000;
/// With more than this share of packets lost, what is said once (places, traffic) is said twice. A lost one is made good
/// by the next, a frame of the other game later, and at 5 % and more everything has to be drawn that much later.
const LOSSY: f32 = 0.03;
/// With more than this the link is full rather than bad, and saying more makes it worse.
const CHOKED: f32 = 0.25;
/// A packet counts for this much of the loss: some 250 packets, 3 to 10 s of them.
const LOSS_STEP: f32 = 1.0 / 256.0;
/// The second copy goes this much later, as packets are often lost in a row.
const AGAIN_US: u64 = 8_000;
/// Most second copies waiting.
const MAX_AGAIN: usize = 64;

#[derive(Clone, Copy, Default)]
struct Sent {
    seq: u16,
    valid: bool,
    /// Taken for lost; a late ack still counts.
    lost: bool,
    at_us: u64,
    rseqs: [u16; MAX_RELIABLE_IN_FLIGHT],
    count: u8,
}

/// What an incoming packet turned into.
#[derive(Clone, Debug, PartialEq)]
pub struct Received {
    pub msg: Message,
    /// Reliable events now deliverable, in order. They may come from earlier packets that were
    /// waiting on a gap.
    pub events: Vec<Event>,
    /// False if a newer packet already arrived. Newest-wins messages (State, Snapshot) should
    /// then be ignored, or fed to an `InterpBuffer`, which sorts by time anyway.
    pub newest: bool,
}

/// Counters for logs and perf.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub sent: u64,
    pub received: u64,
    pub duplicates: u64,
    pub stale: u64,
    pub acked: u64,
    pub events_sent: u64,
    pub events_delivered: u64,
}

pub struct Connection {
    pub session: u32,
    next_seq: u16,
    sent: Box<[Sent; SENT_WINDOW]>,
    /// Newest seq received from the peer and which of the 32 before it arrived.
    remote_seq: Option<u16>,
    recv_bits: u32,
    next_rseq: u16,
    in_flight: VecDeque<InFlight>,
    queued: VecDeque<Event>,
    next_expected_rseq: u16,
    early: BTreeMap<u16, Event>,
    /// Since when the peer has waited for word that its events are here.
    ack_owed_us: Option<u64>,
    /// The caller's clock, if it has told (see [`Connection::set_now`]).
    now_us: Option<u64>,
    /// How long acks take to come back, smoothed.
    rtt_us: u64,
    /// The share of our packets that got lost, lately.
    loss: f32,
    /// Messages to be said a second time, and when.
    again: VecDeque<(u64, Message)>,
    pub stats: Stats,
}

struct InFlight {
    rseq: u16,
    ev: Event,
    len: usize,
    sent_us: Option<u64>,
    /// How many packets have carried it.
    copies: u8,
}

/// Events that go ahead of queued bulk data (see [`Connection::send_event`]). Who comes, goes and plays whom is among
/// them, as the others are about those players: they mustn't overtake it.
fn urgent(ev: &Event) -> bool {
    matches!(ev, Event::Join { .. } | Event::Leave { .. } | Event::CoopRole { .. } | Event::MissionState { .. } | Event::WorldObject { .. } | Event::Shot { .. } | Event::Hit { .. } | Event::Wanted { .. } | Event::Outfit { .. } | Event::Chat { .. } | Event::PvpState { .. } | Event::Story { .. } | Event::SaveSynced { .. })
}

impl Connection {
    pub fn new(session: u32) -> Self {
        Self {
            session,
            next_seq: 0,
            sent: Box::new([Sent::default(); SENT_WINDOW]),
            remote_seq: None,
            recv_bits: 0,
            next_rseq: 0,
            in_flight: VecDeque::new(),
            queued: VecDeque::new(),
            next_expected_rseq: 0,
            early: BTreeMap::new(),
            ack_owed_us: None,
            now_us: None,
            rtt_us: FIRST_RTT_US,
            loss: 0.0,
            again: VecDeque::new(),
            stats: Stats::default(),
        }
    }

    /// Queues a reliable event. It rides in every packet from now until acked.
    pub fn send_event(&mut self, ev: Event) {
        // A123 (c93-81-dry: a broken display case reached a player who had just walked into the area 5 to
        // 18 s late, behind the area's ped outfits): what a player does goes ahead of bulk world data still
        // waiting here. Only events that name their subject on their own (no ambient key, whose meaning
        // depends on the AmbientHost before it) may jump, and they keep their order among themselves.
        if urgent(&ev) {
            let at = self.queued.iter().position(|q| !urgent(q)).unwrap_or(self.queued.len());
            self.queued.insert(at, ev);
        } else {
            self.queued.push_back(ev);
        }
        self.fill_in_flight();
    }

    /// The time now, before building or receiving. Without it every packet carries every event not yet acked.
    pub fn set_now(&mut self, now_us: u64) {
        self.now_us = Some(now_us);
    }

    /// Whether `e` belongs in a packet built now.
    fn due(&self, e: &InFlight) -> bool {
        let (Some(now), Some(sent)) = (self.now_us, e.sent_us) else { return true };
        let wait = if e.len <= SMALL_EVENT { SAME_TICK_US } else { (self.rtt_us * 3 / 2 + ACK_SLACK_US).clamp(*RESEND_US.start(), *RESEND_US.end()) };
        now.saturating_sub(sent) >= wait
    }

    /// An event should go out now: it has never been sent, or its ack is overdue.
    pub fn events_due(&self) -> bool {
        self.in_flight.iter().any(|e| self.due(e))
    }

    /// An event shouldn't wait for a packet that goes out anyway: it has never been sent, or it is a small one that
    /// has gone out once, a moment ago. The second copy makes good a lost first one 10 ms later, not a frame of the
    /// other game later. (On a link that loses packets a third one follows it.)
    pub fn events_unsent(&self) -> bool {
        let soon = if self.loss >= LOSSY { 3 } else { 2 };
        self.in_flight.iter().any(|e| e.sent_us.is_none() || (e.len <= SMALL_EVENT && e.copies < soon && self.due(e)))
    }

    /// More bulk data may be queued without holding up what happens meanwhile: nothing waits for its first packet to
    /// be allowed out, and a quarter of what may be on its way is left free.
    pub fn has_room(&self) -> bool {
        let large: usize = self.in_flight.iter().map(|e| e.len).filter(|l| *l > SMALL_EVENT).sum();
        self.queued.is_empty() && self.in_flight.len() < IN_FLIGHT * 3 / 4 && large < LARGE_IN_FLIGHT * 3 / 4
    }

    /// Events came in and nothing has gone out since: a packet of its own (`Message::Events`) has to say so.
    pub fn ack_due(&self) -> bool {
        matches!((self.now_us, self.ack_owed_us), (Some(now), Some(since)) if now.saturating_sub(since) >= ACK_WITHIN_US)
    }

    /// True once any packet from the peer has been taken in.
    pub fn heard_from_peer(&self) -> bool {
        self.remote_seq.is_some()
    }

    /// The share of our packets that got lost, lately (0 to 1).
    pub fn loss(&self) -> f32 {
        self.loss
    }

    /// `msg`, which goes out now, is to be said once more in a moment if the link loses packets. Only for what the other
    /// end can take twice: it knows a place it has by its time.
    pub fn say_twice(&mut self, msg: &Message) {
        if let (Some(now), true) = (self.now_us, (LOSSY..CHOKED).contains(&self.loss)) {
            if self.again.len() == MAX_AGAIN {
                self.again.pop_front();
            }
            self.again.push_back((now + AGAIN_US, msg.clone()));
        }
    }

    /// The next packet with a second copy that is due.
    pub fn build_again(&mut self) -> Option<Packet> {
        let now = self.now_us?;
        self.again.front().filter(|(at, _)| *at <= now)?;
        let (_, msg) = self.again.pop_front()?;
        Some(self.build(msg))
    }

    /// Reliable events not yet acked, in flight or queued.
    pub fn unacked_events(&self) -> usize {
        self.in_flight.len() + self.queued.len()
    }

    fn fill_in_flight(&mut self) {
        let mut large: usize = self.in_flight.iter().map(|e| e.len).filter(|l| *l > SMALL_EVENT).sum();
        // (The other end keeps no more than its window after the first one it is missing.)
        while self.in_flight.len() < IN_FLIGHT && self.in_flight.front().is_none_or(|e| seq_diff(self.next_rseq, e.rseq) < RECV_WINDOW) {
            let Some(len) = self.queued.front().map(Event::wire_len) else { break };
            if len > SMALL_EVENT {
                if large > 0 && large + len > LARGE_IN_FLIGHT {
                    break;
                }
                large += len;
            }
            let Some(ev) = self.queued.pop_front() else { break };
            self.in_flight.push_back(InFlight { rseq: self.next_rseq, len, ev, sent_us: None, copies: 0 });
            self.next_rseq = self.next_rseq.wrapping_add(1);
            self.stats.events_sent += 1;
        }
    }

    /// A packet around `msg` numbered `ahead` past the next one, built without touching any state
    /// (B92 parting Bye). The peer takes it as its newest packet as long as fewer than `ahead`
    /// packets are sent after it is built, and `ahead` stays below half the sequence space.
    pub fn build_detached(&self, msg: Message, ahead: u16) -> Packet {
        let header = Header {
            session: self.session,
            seq: self.next_seq.wrapping_add(ahead),
            ack: self.remote_seq.unwrap_or(u16::MAX),
            ack_bits: if self.remote_seq.is_some() { self.recv_bits } else { 0 },
        };
        Packet { header, events: Vec::new(), msg }
    }

    /// Builds the next outgoing packet around `msg`, with acks and every in-flight event that fits.
    pub fn build(&mut self, msg: Message) -> Packet {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        self.ack_owed_us = None;
        let header = Header {
            session: self.session,
            seq,
            ack: self.remote_seq.unwrap_or(u16::MAX),
            ack_bits: if self.remote_seq.is_some() { self.recv_bits } else { 0 },
        };
        let mut p = Packet { header, events: Vec::new(), msg };
        let base = p.encode().map(|b| b.len()).unwrap_or(MAX_PACKET);
        let mut room = MAX_PACKET.saturating_sub(base + RELIABLE_OVERHEAD);
        let mut rec = Sent { seq, valid: true, at_us: self.now_us.unwrap_or(0), ..Default::default() };
        // One that doesn't fit here waits for another packet; the ones after it needn't (the peer puts them in order).
        for i in 0..self.in_flight.len() {
            if rec.count as usize == MAX_RELIABLE_IN_FLIGHT {
                break;
            }
            if self.in_flight[i].len > room || !self.due(&self.in_flight[i]) {
                continue;
            }
            let e = &mut self.in_flight[i];
            e.sent_us = self.now_us;
            e.copies = e.copies.saturating_add(1);
            room -= e.len;
            rec.rseqs[rec.count as usize] = e.rseq;
            rec.count += 1;
            p.events.push((e.rseq, e.ev.clone()));
        }
        self.sent[seq as usize % SENT_WINDOW] = rec;
        self.stats.sent += 1;
        p
    }

    /// Takes in a packet from the peer. `None` for a duplicate or a packet too old to place.
    pub fn receive(&mut self, p: Packet) -> Option<Received> {
        self.stats.received += 1;
        self.process_acks(p.header.ack, p.header.ack_bits);

        let seq = p.header.seq;
        let newest = match self.remote_seq {
            None => {
                self.remote_seq = Some(seq);
                self.recv_bits = 0;
                true
            }
            Some(r) if seq_newer(seq, r) => {
                let d = seq_diff(seq, r) as u32;
                self.recv_bits = if d > 32 { 0 } else { ((self.recv_bits as u64) << d | 1u64 << (d - 1)) as u32 };
                self.remote_seq = Some(seq);
                true
            }
            Some(r) if seq == r => {
                self.stats.duplicates += 1;
                return None;
            }
            Some(r) => {
                let d = seq_diff(r, seq) as u32; // 1.. behind
                if d > 32 {
                    self.stats.stale += 1;
                    return None;
                }
                let bit = 1u32 << (d - 1);
                if self.recv_bits & bit != 0 {
                    self.stats.duplicates += 1;
                    return None;
                }
                self.recv_bits |= bit;
                false
            }
        };

        if let (false, Some(now)) = (p.events.is_empty(), self.now_us) {
            self.ack_owed_us.get_or_insert(now);
        }
        for (rseq, ev) in p.events {
            let ahead = seq_diff(rseq, self.next_expected_rseq);
            if (0..RECV_WINDOW).contains(&ahead) {
                self.early.entry(rseq).or_insert(ev);
            }
        }
        let mut events = Vec::new();
        while let Some(ev) = self.early.remove(&self.next_expected_rseq) {
            events.push(ev);
            self.next_expected_rseq = self.next_expected_rseq.wrapping_add(1);
        }
        self.stats.events_delivered += events.len() as u64;
        Some(Received { msg: p.msg, events, newest })
    }

    fn process_acks(&mut self, ack: u16, bits: u32) {
        let ack_one = |s: u16, this: &mut Self| {
            let slot = &mut this.sent[s as usize % SENT_WINDOW];
            if slot.valid && slot.seq == s {
                slot.valid = false;
                this.stats.acked += 1;
                // Late, not lost: taken back.
                this.loss = (this.loss - if slot.lost { LOSS_STEP } else { this.loss * LOSS_STEP }).max(0.0);
                let acked = &slot.rseqs[..slot.count as usize];
                this.in_flight.retain(|e| !acked.contains(&e.rseq));
                if let Some(now) = this.now_us {
                    let took = now.saturating_sub(slot.at_us).min(*RESEND_US.end());
                    this.rtt_us = (this.rtt_us * 7 + took) / 8;
                }
            }
        };
        ack_one(ack, self);
        for i in 0..32 {
            if bits & (1 << i) != 0 {
                ack_one(ack.wrapping_sub(i + 1), self);
            }
        }
        self.resend_lost(ack, bits);
        self.fill_in_flight();
    }

    /// What only a lost packet carried goes out again at once, not when its ack is long overdue: every event after it
    /// waits for it at the other end.
    fn resend_lost(&mut self, ack: u16, bits: u32) {
        for back in LOST_AFTER..=32 {
            if bits & (1 << (back - 1)) != 0 {
                continue;
            }
            let seq = ack.wrapping_sub(back as u16);
            let slot = &mut self.sent[seq as usize % SENT_WINDOW];
            if !slot.valid || slot.seq != seq || slot.lost {
                continue;
            }
            slot.lost = true;
            self.loss += (1.0 - self.loss) * LOSS_STEP;
            let (carried, at) = (&slot.rseqs[..slot.count as usize], slot.at_us);
            for e in self.in_flight.iter_mut().filter(|e| carried.contains(&e.rseq) && e.sent_us == Some(at)) {
                e.sent_us = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ping(c: &mut Connection) -> Packet {
        c.build(Message::Ping { t0: 0 })
    }

    #[test]
    fn a_large_event_is_not_sent_again_before_its_ack_can_be_back() {
        let mut a = Connection::new(1);
        a.send_event(Event::Outfit { id: 1, items: vec![[1, 2]; 60] });
        a.send_event(Event::ExitVehicle);
        let (mut large, mut small) = (0, 0);
        // Six packets a tick, 20 ticks of 50 ms, no ack.
        for i in 0..120u64 {
            a.set_now(i / 6 * 50_000);
            for (_, e) in ping(&mut a).events {
                if matches!(e, Event::Outfit { .. }) { large += 1 } else { small += 1 }
            }
        }
        assert_eq!(small, 20, "once a tick");
        assert!((5..=7).contains(&large), "every 180 ms or so: {large}");
        assert!(!a.events_unsent() && a.unacked_events() == 2);
    }

    #[test]
    fn a_small_event_goes_out_twice_without_being_asked() {
        let mut a = Connection::new(1);
        a.set_now(0);
        a.send_event(Event::ExitVehicle);
        a.send_event(Event::Outfit { id: 1, items: vec![[1, 2]; 60] });
        assert_eq!(ping(&mut a).events.len(), 2);
        a.set_now(SAME_TICK_US - 1);
        assert!(!a.events_unsent());
        a.set_now(SAME_TICK_US);
        assert!(a.events_unsent());
        assert_eq!(ping(&mut a).events, vec![(0, Event::ExitVehicle)], "not the large one");
        a.set_now(3 * SAME_TICK_US);
        assert!(!a.events_unsent(), "from now on with the packets that go out anyway");
    }

    #[test]
    fn a_large_event_in_a_lost_packet_goes_out_again_as_soon_as_that_shows() {
        let (mut a, mut b) = (Connection::new(1), Connection::new(1));
        a.send_event(Event::Outfit { id: 1, items: vec![[1, 2]; 60] });
        a.set_now(0);
        assert_eq!(ping(&mut a).events.len(), 1, "and this packet is lost");
        for i in 1..=3u64 {
            a.set_now(i * 5_000);
            let p = ping(&mut a);
            assert!(p.events.is_empty(), "packet {i}");
            b.receive(p);
            let back = ping(&mut b);
            a.receive(back);
            assert_eq!(a.events_unsent(), i == 3, "after {i} newer ones: late until then");
        }
        let again = ping(&mut a);
        assert_eq!(again.events.len(), 1);
        assert!(ping(&mut a).events.is_empty(), "once");
        assert_eq!(b.receive(again).unwrap().events.len(), 1);
    }

    #[test]
    fn a_large_event_that_does_not_fit_does_not_hold_up_a_small_one() {
        let mut a = Connection::new(1);
        a.send_event(Event::VehicleLook { id: 0, key: 1, items: vec![7; 200] });
        a.send_event(Event::ExitVehicle);
        let entities = (0..24u16).map(|key| revived_proto::AmbientEntity { key, ..Default::default() }).collect();
        let p = a.build(Message::Ambient { time_us: 0, entities });
        assert_eq!(p.events, vec![(1, Event::ExitVehicle)]);
        assert_eq!(ping(&mut a).events.len(), 2);
    }

    #[test]
    fn the_wait_for_an_ack_follows_the_link() {
        let (mut a, mut b) = (Connection::new(1), Connection::new(1));
        for i in 0..100u64 {
            a.set_now(i * 50_000);
            let p = ping(&mut a);
            b.receive(p);
            a.set_now(i * 50_000 + 10_000);
            let back = ping(&mut b);
            a.receive(back);
        }
        assert!((9_000..12_000).contains(&a.rtt_us), "{}", a.rtt_us);
    }

    #[test]
    fn acks_and_bits_track_what_arrived() {
        let (mut a, mut b) = (Connection::new(9), Connection::new(9));
        let p0 = ping(&mut a);
        let _lost = ping(&mut a);
        let p2 = ping(&mut a);
        assert!(b.receive(p0).unwrap().newest);
        assert!(b.receive(p2).unwrap().newest);
        let reply = ping(&mut b);
        assert_eq!(reply.header.session, 9);
        assert_eq!(reply.header.ack, 2);
        assert_eq!(reply.header.ack_bits, 0b10, "seq 0 arrived, seq 1 didn't");
        a.receive(reply);
        assert_eq!(a.stats.acked, 2);
    }

    #[test]
    fn duplicates_and_late_packets() {
        let (mut a, mut b) = (Connection::new(0), Connection::new(0));
        let p: Vec<_> = (0..40).map(|_| ping(&mut a)).collect();
        assert!(b.receive(p[5].clone()).unwrap().newest);
        assert!(b.receive(p[5].clone()).is_none());
        let late = b.receive(p[4].clone()).unwrap();
        assert!(!late.newest);
        assert!(b.receive(p[4].clone()).is_none());
        b.receive(p[39].clone()).unwrap();
        assert!(b.receive(p[6].clone()).is_none(), "33 behind: too old to place");
        assert_eq!((b.stats.duplicates, b.stats.stale), (2, 1));
    }

    #[test]
    fn events_resend_until_acked_then_stop() {
        let (mut a, mut b) = (Connection::new(0), Connection::new(0));
        a.send_event(Event::Leave { id: 3 });
        let lost = ping(&mut a);
        assert_eq!(lost.events.len(), 1);
        let p = ping(&mut a);
        assert_eq!(p.events, lost.events, "resent while unacked");
        assert_eq!(b.receive(p).unwrap().events, vec![Event::Leave { id: 3 }]);
        assert!(b.receive(lost).unwrap().events.is_empty(), "late copy not delivered twice");
        a.receive(ping(&mut b));
        assert_eq!(a.unacked_events(), 0);
        assert!(ping(&mut a).events.is_empty());
    }

    #[test]
    fn in_flight_limit_and_packet_size() {
        let mut a = Connection::new(0);
        for _ in 0..20 {
            a.send_event(Event::Chat { id: 1, text: "x".repeat(200) });
        }
        let p = ping(&mut a);
        assert!(p.events.len() <= MAX_RELIABLE_IN_FLIGHT);
        assert!(p.encode().unwrap().len() <= MAX_PACKET);
        assert_eq!(p.events.len(), 5, "five 206-byte chats fit beside a ping");
        assert_eq!(a.unacked_events(), 20);
    }

    #[test]
    fn large_events_do_not_fill_the_link() {
        let mut c = Connection::new(1);
        for key in 1..=40u16 {
            c.send_event(Event::VehicleLook { id: 0, key, items: vec![7; 200] });
        }
        assert_eq!(c.in_flight.len(), 19, "of 800 bytes each");
        assert!(!c.has_room());
        c.send_event(Event::Wanted { id: 0, level: 2 });
        assert!(c.in_flight.iter().any(|e| matches!(e.ev, Event::Wanted { .. })), "a small one needn't wait for them");
    }

    #[test]
    fn on_a_link_that_loses_packets_places_are_said_twice() {
        // The loss as it is, and how many second copies per message.
        let said = |lost: &dyn Fn(u64) -> bool| {
            let (mut a, mut b) = (Connection::new(1), Connection::new(1));
            let (mut again, mut n) = (0, 0u64);
            for i in 0..4_000u64 {
                a.set_now(i * 10_000);
                let msg = Message::Ping { t0: i };
                a.say_twice(&msg);
                let mut out = vec![a.build(msg)];
                while let Some(p) = a.build_again() {
                    again += u64::from(i >= 2_000);
                    out.push(p);
                }
                for p in out {
                    n += 1;
                    if !lost(n) {
                        b.receive(p);
                    }
                }
                let back = ping(&mut b);
                a.receive(back);
            }
            (a.loss(), again as f32 / 2_000.0)
        };
        assert_eq!(said(&|_| false), (0.0, 0.0));
        let (loss, again) = said(&|n| n % 10 == 0);
        assert!((0.08..0.12).contains(&loss) && again > 0.99, "{loss} {again}");
        let (loss, again) = said(&|n| n % 100 == 0);
        assert!((0.005..0.02).contains(&loss) && again == 0.0, "{loss} {again}");
        let (loss, again) = said(&|n| n % 2 == 0);
        assert!(loss > 0.4 && again < 0.01, "full, not bad: {loss} {again}");
    }

    /// Overtaken by others is not lost.
    #[test]
    fn a_late_packet_is_not_a_lost_one() {
        let (mut a, mut b) = (Connection::new(1), Connection::new(1));
        let mut late: VecDeque<Packet> = VecDeque::new();
        for i in 0..4_000u64 {
            let p = ping(&mut a);
            if i % 5 == 0 { late.push_back(p) } else { b.receive(p); }
            if i % 5 == 4 && i > 10 {
                b.receive(late.pop_front().unwrap());
            }
            let back = ping(&mut b);
            a.receive(back);
        }
        assert!(a.loss() < LOSSY, "{}", a.loss());
    }

    /// One event whose packets are always the lost ones, while hundreds of others get through: what comes after it
    /// waits for it at the other end, which keeps no more than [`RECV_WINDOW`] waiting. Sent on regardless, the rest were
    /// acked, thrown away, and nothing ever came through again.
    #[test]
    fn one_unlucky_event_does_not_end_the_connection() {
        let (mut a, mut b) = (Connection::new(1), Connection::new(1));
        a.send_event(Event::Outfit { id: 1, items: vec![[1, 2]; 60] });
        for i in 0..3_000u32 {
            a.send_event(Event::AmbientKill { key: i as u16, how: 1 });
        }
        let mut got = Vec::new();
        for i in 0..2_000u64 {
            a.set_now(i * 20_000);
            let p = ping(&mut a);
            let unlucky = p.events.iter().any(|(_, e)| matches!(e, Event::Outfit { .. }));
            if unlucky && i < 400 {
                continue;
            }
            got.extend(b.receive(p).unwrap().events);
            let back = ping(&mut b);
            a.receive(back);
        }
        assert_eq!(got.len(), 3_001);
        assert_eq!(a.unacked_events(), 0);
    }

    /// A game that is loading sends nothing of its own.
    #[test]
    fn events_are_acked_soon_without_a_packet_that_goes_out_anyway() {
        let (mut a, mut b) = (Connection::new(1), Connection::new(1));
        a.set_now(0);
        b.set_now(0);
        let p = ping(&mut a);
        b.receive(p);
        b.set_now(50_000);
        assert!(!b.ack_due(), "nothing to ack but a ping");
        a.send_event(Event::ExitVehicle);
        let p = ping(&mut a);
        b.receive(p);
        assert!(!b.ack_due(), "what goes out within 10 ms does it");
        b.set_now(60_000);
        assert!(b.ack_due());
        let ack = b.build(Message::Events);
        assert!(!b.ack_due());
        a.receive(ack.clone());
        assert_eq!(a.unacked_events(), 0);
        a.set_now(1_000_000);
        assert!(!a.ack_due(), "an ack is not acked");
    }

    #[test]
    fn urgent_events_go_ahead_of_queued_bulk() {
        let mut c = Connection::new(1);
        for k in 0..80u16 {
            c.send_event(Event::AmbientOutfit { key: k, items: vec![[1, 2]] });
        }
        c.send_event(Event::WorldObject { id: 0, model: 7, pos: [1.0, 2.0, 3.0], state: 1 });
        c.send_event(Event::Wanted { id: 0, level: 2 });
        // 64 outfits are in flight already; the two urgent events are next, in their own order.
        assert!(matches!(c.queued[0], Event::WorldObject { .. }));
        assert!(matches!(c.queued[1], Event::Wanted { .. }));
        assert!(matches!(c.queued[2], Event::AmbientOutfit { key: 64, .. }));
    }

    /// Who comes and goes is said before what they do: their clothes overtook the word that they had left and come back,
    /// which then took the clothes away again.
    #[test]
    fn a_player_s_clothes_do_not_overtake_the_word_that_they_are_back() {
        let mut c = Connection::new(1);
        for k in 0..80u16 {
            c.send_event(Event::AmbientOutfit { key: k, items: vec![[1, 2]] });
        }
        let news = [
            Event::Leave { id: 2 },
            Event::Join { id: 2, name: "friend".into() },
            Event::CoopRole { id: 2, role: 1, flags: 0 },
            Event::Outfit { id: 2, items: vec![[3, 4]] },
        ];
        news.iter().for_each(|e| c.send_event(e.clone()));
        assert!(c.queued.iter().take(4).eq(&news), "{:?}", &c.queued.range(..4).collect::<Vec<_>>());
    }
}
