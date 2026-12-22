//! Tables that shaders read at every use of a view (element strides, raw
//! view shifts, the directory of title memory) and the CPU writes a dword at
//! a time, on a host whose card memory the CPU cannot map (Resizable BAR
//! off: `crate::host::scratch_twins`).
//!
//! Left in upload memory, each of those reads is a trip over the bus that
//! the shader waits for. So the table shaders are given lies in the card's
//! memory; the CPU writes the upload buffer beside it, says which dword it
//! wrote ([`Table::wrote`]), and the blocks written since the last
//! submission go up on the copy queue ahead of the next one's lists
//! ([`take`], `Host::scratch_send`).
//!
//! A dword is written before the lists that read it are submitted, as it
//! was with the table in upload memory. A block a flight still reads can be
//! written meanwhile: its other dwords are copied as they were.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

use crate::host::Host;

/// The dwords of a block: what one dirty bit stands for.
const BLOCK: usize = 64;

/// Which blocks of a table were written since they were last taken.
struct Dirty {
    blocks: Box<[AtomicU64]>,
    any: AtomicBool,
}

impl Dirty {
    /// Over `dwords` dwords, every block of them dirty.
    fn all(dwords: usize) -> Self {
        let count = dwords.div_ceil(BLOCK);
        let blocks = (0..count.div_ceil(64))
            .map(|word| {
                let left = count - word * 64;
                AtomicU64::new(if left >= 64 { u64::MAX } else { (1 << left) - 1 })
            })
            .collect();
        Self { blocks, any: AtomicBool::new(count != 0) }
    }

    /// Dword `at` was written: after the write, whose bytes a locked
    /// instruction also sends out of the processor's combining buffers.
    fn mark(&self, at: usize) {
        let block = at / BLOCK;
        self.blocks[block / 64].fetch_or(1 << (block % 64), Ordering::AcqRel);
        self.any.store(true, Ordering::Release);
    }

    /// The runs of dirty blocks, as block numbers `[from, to)`, clean from
    /// here on.
    fn take(&self) -> Vec<(usize, usize)> {
        let mut runs: Vec<(usize, usize)> = Vec::new();
        if !self.any.swap(false, Ordering::AcqRel) {
            return runs;
        }
        for (word, bits) in self.blocks.iter().enumerate() {
            let mut bits = if bits.load(Ordering::Relaxed) == 0 { 0 } else { bits.swap(0, Ordering::AcqRel) };
            while bits != 0 {
                let block = word * 64 + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                match runs.last_mut() {
                    Some(run) if run.1 == block => run.1 += 1,
                    _ => runs.push((block, block + 1)),
                }
            }
        }
        runs
    }
}

/// A table with its two buffers.
pub(crate) struct Table {
    card: ID3D12Resource,
    up: ID3D12Resource,
    bytes: u64,
    dirty: Dirty,
}

static TABLES: Mutex<Vec<Weak<Table>>> = Mutex::new(Vec::new());

impl Table {
    /// The table whose CPU side is upload buffer `up` of `dwords` dwords;
    /// none where the CPU maps the card's memory, or without room there.
    pub(crate) fn over(host: &Host, up: &ID3D12Resource, dwords: usize) -> Option<Arc<Table>> {
        if !crate::host::scratch_twins() {
            return None;
        }
        let bytes = dwords as u64 * 4;
        let card = host.uav_buffer(crate::hostmem::Pool::Bind, bytes)?;
        crate::host::name(&card, || "a table shaders read, in the card's memory".to_owned());
        let table = Arc::new(Table { card, up: up.clone(), bytes, dirty: Dirty::all(dwords) });
        let mut tables = TABLES.lock().unwrap_or_else(|e| e.into_inner());
        tables.retain(|t| t.strong_count() != 0);
        tables.push(Arc::downgrade(&table));
        Some(table)
    }

    /// What shaders read.
    pub(crate) fn card(&self) -> &ID3D12Resource {
        &self.card
    }

    /// The CPU wrote dword `at` of the upload buffer.
    pub(crate) fn wrote(&self, at: usize) {
        self.dirty.mark(at);
    }
}

/// What was written since the last call, as copies `(to, from, at, len)` in
/// bytes: under the submission lock, sent ahead of the submission's lists.
pub(crate) fn take(mut each: impl FnMut(&ID3D12Resource, &ID3D12Resource, u64, u64)) {
    let tables = TABLES.lock().unwrap_or_else(|e| e.into_inner());
    for table in tables.iter().filter_map(Weak::upgrade) {
        for (from, to) in table.dirty.take() {
            let at = (from * BLOCK * 4) as u64;
            each(&table.card, &table.up, at, ((to * BLOCK * 4) as u64).min(table.bytes) - at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_table_goes_up_whole_once() {
        let d = Dirty::all(BLOCK * 130 + 1);
        assert_eq!(d.take(), [(0, 131)]);
        assert!(d.take().is_empty());
        assert!(Dirty::all(0).take().is_empty());
        assert_eq!(Dirty::all(BLOCK * 64).take(), [(0, 64)]);
    }

    #[test]
    fn written_blocks_go_up_as_runs() {
        let d = Dirty::all(BLOCK * 200);
        d.take();
        for at in [0, 1, BLOCK, BLOCK * 63, BLOCK * 64 + 5, BLOCK * 199] {
            d.mark(at);
        }
        assert_eq!(d.take(), [(0, 2), (63, 65), (199, 200)]);
        d.mark(BLOCK * 3);
        assert_eq!(d.take(), [(3, 4)]);
        assert!(d.take().is_empty());
    }
}
