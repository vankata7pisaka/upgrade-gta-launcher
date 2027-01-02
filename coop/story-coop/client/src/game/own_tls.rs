//! The game's thread-local storage for a thread of ours.
//!
//! Where Windows loaded the game, each thread of the process has it. PengVIn on Windows (WingVIn and our engine for AMD
//! cards) keeps it apart, in one of Windows' own slots that only the game's threads have filled. A function of the game
//! called from our tick thread read address 0 there: `engine::velocity` in `ambient_out` took the game down a second
//! after the world came up, in three launches of six (1.1.2027).

use windows_sys::Win32::System::Threading::{TlsGetValue, TlsSetValue};

use super::{dedicated, mem};

/// As many images as the engine keeps room for.
const IMAGES: usize = 512;

/// The game's TLS directory, as far as it matters here.
#[derive(Debug, PartialEq)]
struct Template {
    start: usize,
    len: usize,
    zeros: usize,
    index_at: usize,
}

fn template(base: usize, read: impl Fn(usize, &mut [u8]) -> bool) -> Option<Template> {
    let u32_at = |at| { let mut b = [0; 4]; read(at, &mut b).then(|| u32::from_le_bytes(b) as usize) };
    let u64_at = |at| { let mut b = [0; 8]; read(at, &mut b).then(|| u64::from_le_bytes(b) as usize) };
    let pe = base + u32_at(base + 0x3c)?;
    if u32_at(pe)? != 0x4550 {
        return None;
    }
    // The optional header's tenth directory.
    let dir = match u32_at(pe + 24 + 112 + 9 * 8)? {
        0 => return None,
        rva => base + rva,
    };
    let (start, end) = (u64_at(dir)?, u64_at(dir + 8)?);
    Some(Template { start, len: end.checked_sub(start).filter(|n| *n < 1 << 20)?, zeros: u32_at(dir + 32)?, index_at: u64_at(dir + 16)? })
}

/// Gives this thread storage of its own, made as the engine makes it for the game's threads. True where it made one;
/// it stays for as long as the process.
pub fn take(base: usize) -> bool {
    let Some(slot) = dedicated::title_slot(base) else { return false };
    // SAFETY: a slot of Windows' own; 0 where it is not filled.
    if unsafe { !TlsGetValue(slot).is_null() } {
        return false;
    }
    let Some(t) = template(base, mem::read_into) else { return false };
    let mut index = [0; 4];
    let mut data = vec![0u8; t.len];
    if !mem::read_into(t.index_at, &mut index) || !mem::read_into(t.start, &mut data) {
        return false;
    }
    let index = u32::from_le_bytes(index) as usize;
    if index >= IMAGES {
        return false;
    }
    // Words of 16 bytes: the game's aligned loads read it.
    let mut block = vec![0u128; (t.len + t.zeros).div_ceil(16) + 1].into_boxed_slice();
    // SAFETY: the block is at least as long as the data.
    unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), block.as_mut_ptr().cast(), data.len()) };
    let mut array = vec![0usize; IMAGES].into_boxed_slice();
    array[index] = Box::leak(block).as_mut_ptr() as usize;
    // SAFETY: the array and its block are never freed.
    unsafe { TlsSetValue(slot, Box::leak(array).as_mut_ptr().cast()) != 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_template_is_read_from_the_headers() {
        let base = 0x1000usize;
        let mut image = vec![0u8; 0x400];
        let mut put = |at: usize, bytes: &[u8]| image[at..at + bytes.len()].copy_from_slice(bytes);
        put(0x3c, &0x80u32.to_le_bytes());
        put(0x80, &0x4550u32.to_le_bytes());
        put(0x80 + 24 + 112 + 72, &0x200u32.to_le_bytes());
        put(0x200, &0x5000u64.to_le_bytes());
        put(0x208, &0x5123u64.to_le_bytes());
        put(0x210, &0x6000u64.to_le_bytes());
        put(0x220, &0x40u32.to_le_bytes());
        let read = |at: usize, out: &mut [u8]| {
            let from = at - base;
            image.get(from..from + out.len()).map(|b| out.copy_from_slice(b)).is_some()
        };
        assert_eq!(template(base, read), Some(Template { start: 0x5000, len: 0x123, zeros: 0x40, index_at: 0x6000 }));
        assert_eq!(template(base, |_, _| false), None);
    }
}
