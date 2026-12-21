//! A68 discovery (read-only): **where does the game really keep an ambient ped's position?**
//!
//! a68-02 showed that writing ped+0x40..0x7f is undone every game frame: those rows are a copy
//! the game recomputes from somewhere else. This finds that somewhere, the way xVIce's teleport
//! finds the player's copies (`victory-loader/src/teleport.rs` `graph` / `moved_like`, GPL-3.0, ported):
//! - pick ambient peds that walk by themselves (moved 0.5..5 m in 1.5 s);
//! - for each, map the objects reachable from it: its pool record (0x100 bytes), its ECS
//!   components (ids 0..0x80) and, two levels deep, every pointer in those;
//! - over several steps of its walk, keep the f32/f64 triples that moved exactly as the ped did.
//!
//! Paths like `comp12+0x30` or `[ped+0x28]+0x40` that turn up for every traced ped are the
//! candidates for the puppet's real position. `REVIVED_TRACE_PEDS=1` runs it on its own thread;
//! it only reads, through ReadProcessMemory.

use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, Instant};

use super::mem::{self, ptr_ok};
use super::puppet::{ped_position, Pool};

/// A block of memory reachable from the ped, with its path from it.
#[derive(Clone, Debug)]
pub struct Node {
    pub at: usize,
    pub len: usize,
    pub path: String,
}

/// A triple that moved like the ped: node index, offset in it, f64 (else f32).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Hit {
    pub node: usize,
    pub off: usize,
    pub f64: bool,
}

const MAX_NODES: usize = 4000;

/// The objects reachable from `roots` (two pointer levels below them).
pub fn graph(roots: Vec<Node>) -> Vec<Node> {
    let mut seen: HashSet<usize> = roots.iter().map(|n| n.at).collect();
    let mut nodes = roots;
    let mut level_start = 0;
    for depth in 0..2 {
        let level_end = nodes.len();
        let child_len = if depth == 0 { 0x400 } else { 0x200 };
        for i in level_start..level_end {
            let scan = nodes[i].len.min(0x800);
            let mut b = vec![0u8; scan];
            if !mem::read_into(nodes[i].at, &mut b) {
                continue;
            }
            for o in (0..scan.saturating_sub(7)).step_by(8) {
                let p = u64::from_le_bytes(b[o..o + 8].try_into().unwrap()) as usize;
                if nodes.len() >= MAX_NODES || !ptr_ok(p) || seen.contains(&p) {
                    continue;
                }
                let mut probe = [0u8; 8];
                if !mem::read_into(p, &mut probe) || !mem::read_into(p + child_len - 8, &mut probe) {
                    continue;
                }
                seen.insert(p);
                let path = format!("[{}+{o:#x}]", nodes[i].path);
                nodes.push(Node { at: p, len: child_len, path });
            }
        }
        level_start = level_end;
    }
    nodes
}

pub fn snapshot(nodes: &[Node]) -> Vec<Option<Vec<u8>>> {
    nodes
        .iter()
        .map(|n| {
            let mut b = vec![0u8; n.len];
            mem::read_into(n.at, &mut b).then_some(b)
        })
        .collect()
}

/// The triples that moved by `d` (within 3 cm) between snapshots `a` and `b`.
pub fn moved_like(nodes: &[Node], a: &[Option<Vec<u8>>], b: &[Option<Vec<u8>>], d: [f64; 3]) -> HashSet<Hit> {
    let mut out = HashSet::new();
    for (i, n) in nodes.iter().enumerate() {
        let (Some(a), Some(b)) = (&a[i], &b[i]) else { continue };
        let f = |x: &[u8], o: usize| f64::from(f32::from_le_bytes(x[o..o + 4].try_into().unwrap()));
        let g = |x: &[u8], o: usize| f64::from_le_bytes(x[o..o + 8].try_into().unwrap());
        for o in (0..n.len.saturating_sub(12)).step_by(4) {
            if (0..3).all(|k| (f(b, o + k * 4) - f(a, o + k * 4) - d[k]).abs() < 0.03) {
                out.insert(Hit { node: i, off: o, f64: false });
            }
            if o % 8 == 0 && o + 24 <= n.len && (0..3).all(|k| (g(b, o + k * 8) - g(a, o + k * 8) - d[k]).abs() < 0.03) {
                out.insert(Hit { node: i, off: o, f64: true });
            }
        }
    }
    out
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn horiz(d: [f64; 3]) -> f64 {
    d[0].hypot(d[1])
}

/// The traced ped's copies that agreed on every step: their paths, e.g. `comp12+0x30 f32`.
fn trace_one(base: usize, slot: usize, ped: usize, log: &dyn Fn(String)) -> Option<Vec<String>> {
    let mut roots = vec![Node { at: ped, len: 0x100, path: "ped".into() }];
    for (id, at, size) in super::vehicle::ped_components(base, ped, 0x80) {
        roots.push(Node { at, len: size.clamp(0x10, 0x800), path: format!("comp{id}") });
    }
    let comps = roots.len() - 1;
    let nodes = graph(roots);
    let mut kept: Option<HashSet<Hit>> = None;
    let mut steps = 0;
    let until = Instant::now() + Duration::from_secs(30);
    while steps < 4 && Instant::now() < until {
        let (p0, s0) = (ped_position(ped), snapshot(&nodes));
        std::thread::sleep(Duration::from_millis(700));
        let (p1, s1) = (ped_position(ped), snapshot(&nodes));
        let d = sub(p1, p0);
        if horiz(d) < 0.3 || horiz(d) > 6.0 {
            continue; // standing, or teleported / respawned
        }
        let hits = moved_like(&nodes, &s0, &s1, d);
        kept = Some(match kept {
            None => hits,
            Some(k) => k.intersection(&hits).copied().collect(),
        });
        steps += 1;
    }
    let kept = kept?;
    let mut paths: Vec<String> = kept
        .iter()
        .map(|h| format!("{}+{:#x} {}", nodes[h.node].path, h.off, if h.f64 { "f64" } else { "f32" }))
        .collect();
    paths.sort();
    log(format!(
        "trace slot {slot} ped {ped:#x}: {comps} components, {} nodes, {steps} steps; {} copies moved with it on every step",
        nodes.len(),
        paths.len()
    ));
    for p in paths.iter().take(60) {
        log(format!("  {p}"));
    }
    (steps >= 3).then_some(paths)
}

/// The trace thread: waits for the world, then traces up to 4 walking peds, 3 rounds, 20 s apart,
/// and logs the paths seen on more than one ped.
pub fn run(player_global: usize, log: impl Fn(String)) {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut traced = 0usize;
    let mut done_peds: HashSet<usize> = HashSet::new();
    log("trace: A68 ped position trace on (read-only)".into());
    for round in 0..3 {
        std::thread::sleep(Duration::from_secs(if round == 0 { 60 } else { 20 }));
        let base = mem::base();
        let (Some(pool), Some(player)) = (Pool::get(base), mem::global_ptr(player_global)) else {
            log("trace: no pool or player yet".into());
            continue;
        };
        let me = ped_position(player);
        let cands: Vec<(usize, usize, [f64; 3])> = (0..pool.capacity())
            .filter(|&s| pool.occupied(s))
            .map(|s| (s, pool.ped(s)))
            .filter(|&(_, p)| p != player && !done_peds.contains(&p))
            .map(|(s, p)| (s, p, ped_position(p)))
            .filter(|(_, _, q)| horiz(sub(*q, me)) < 60.0 && (q[0].abs() > 1.0 || q[1].abs() > 1.0))
            .collect();
        std::thread::sleep(Duration::from_millis(1500));
        let walking: Vec<(usize, usize)> = cands
            .iter()
            .filter(|(_, p, q)| (0.5..5.0).contains(&horiz(sub(ped_position(*p), *q))))
            .filter(|(_, p, _)| super::vehicle::vehicle_ped_is_in(base, *p).is_none())
            .map(|(s, p, _)| (*s, *p))
            .take(4)
            .collect();
        log(format!("trace round {round}: {} peds within 60 m, {} walking", cands.len(), walking.len()));
        for (slot, ped) in walking {
            done_peds.insert(ped);
            if let Some(paths) = trace_one(base, slot, ped, &log) {
                traced += 1;
                for p in paths {
                    *counts.entry(p).or_default() += 1;
                }
            }
        }
    }
    let mut common: Vec<(&String, &usize)> = counts.iter().filter(|(_, &n)| n >= 2).collect();
    common.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    log(format!("trace done: {traced} peds traced; {} paths seen on 2+ peds", common.len()));
    for (p, n) in common.iter().take(80) {
        log(format!("  common {n}/{traced}: {p}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moved_like_finds_f32_and_f64_triples() {
        let node = Node { at: 0x1_0000_0000, len: 64, path: "comp3".into() };
        let mut a = vec![0u8; 64];
        let mut b = vec![0u8; 64];
        let put32 = |v: &mut Vec<u8>, o: usize, x: [f32; 3]| {
            for k in 0..3 {
                v[o + k * 4..o + k * 4 + 4].copy_from_slice(&x[k].to_le_bytes());
            }
        };
        let put64 = |v: &mut Vec<u8>, o: usize, x: [f64; 3]| {
            for k in 0..3 {
                v[o + k * 8..o + k * 8 + 8].copy_from_slice(&x[k].to_le_bytes());
            }
        };
        put32(&mut a, 0x10, [5.0, 6.0, 7.0]);
        put32(&mut b, 0x10, [6.0, 4.0, 7.0]);
        put64(&mut a, 0x20, [-2350.0, -5528.0, 7.0]);
        put64(&mut b, 0x20, [-2349.0, -5530.0, 7.0]);
        let hits = moved_like(&[node], &[Some(a)], &[Some(b)], [1.0, -2.0, 0.0]);
        assert!(hits.contains(&Hit { node: 0, off: 0x10, f64: false }), "{hits:?}");
        assert!(hits.contains(&Hit { node: 0, off: 0x20, f64: true }), "{hits:?}");
        assert!(!hits.contains(&Hit { node: 0, off: 0x14, f64: false }));
    }
}
