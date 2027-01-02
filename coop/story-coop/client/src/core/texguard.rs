//! A streamed texture that is gone: the title's table of streamed textures now and then still names one whose memory was
//! given back, and goes on to change the levels its view shows. larp's replacement of that function
//! (`desc_rewrite_texture_srv_mip_range`, title+0x4ECC510) reads the view's texture without asking whether there is one,
//! and the game ends (`vodka-continued.exe+0xC1CB`, read of 0x42; the title's own code would fault alike). Seen three
//! times at the pawn shop at (-6365, 3889). Such a view has no descriptor to rewrite either, so the call is left out.
//!
//! Only larp's own `jmp` at the function's entry is aimed anew, so nothing here depends on which larp it is.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use super::hook;

const REWRITE_VIEW: usize = 0x4EC_C510;

/// Calls left out.
pub static SKIPPED: AtomicU64 = AtomicU64::new(0);
/// The view of the last one.
pub static LAST: AtomicU64 = AtomicU64::new(0);

type Rewrite = extern "system" fn(u64, u64, u64) -> u64;
/// larp's function, set before anything can reach [`rewrite`].
static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Can this be the address of a title object at all?
fn address(p: u64) -> bool {
    (0x1_0000..0x7FFF_FFFF_0000).contains(&p) && p % 8 == 0
}

/// In front of `rewrite(view, first level, mode)`. The 0 it returns for a call left out is looked at by no caller.
extern "system" fn rewrite(view: u64, first: u64, mode: u64) -> u64 {
    // SAFETY: the title's view, whose texture (+8) the function itself reads first.
    if !address(view) || !address(unsafe { std::ptr::read_volatile((view as usize + 8) as *const u64) }) {
        LAST.store(view, Ordering::Relaxed);
        SKIPPED.fetch_add(1, Ordering::Relaxed);
        return 0;
    }
    // SAFETY: larp's function of this signature, stored before the jump was aimed here.
    let larps = unsafe { std::mem::transmute::<usize, Rewrite>(NEXT.load(Ordering::Acquire)) };
    larps(view, first, mode)
}

/// Where a `jmp rel32` at `at` goes, or None while larp has not put one there.
fn jump_target(at: usize, code: [u8; 5]) -> Option<usize> {
    (code[0] == 0xE9).then(|| (at + 5).wrapping_add_signed(i32::from_le_bytes([code[1], code[2], code[3], code[4]]) as isize))
}

/// Puts [`rewrite`] in front of larp's function. Ok(false): larp's jump is not there yet.
///
/// # Safety
/// `base` is the mapped title image.
pub unsafe fn install(base: usize) -> Result<bool, String> {
    let entry = base + REWRITE_VIEW;
    // SAFETY: the caller's mapped title code.
    let Some(next) = jump_target(entry, unsafe { std::ptr::read_unaligned(entry as *const [u8; 5]) }) else { return Ok(false) };
    let mut relay = vec![0xFF, 0x25, 0, 0, 0, 0]; // jmp [rip]
    relay.extend((rewrite as *const () as u64).to_le_bytes());
    let relay = hook::place(entry, &relay)?;
    NEXT.store(next, Ordering::Release);
    // SAFETY: larp's jump, whose four bytes lie within one 8-byte word (+0x511..=+0x514).
    unsafe { hook::aim_jump(entry, relay)? };
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "system" fn larps(view: u64, first: u64, mode: u64) -> u64 {
        view ^ first << 8 ^ mode
    }

    #[test]
    fn passes_views_with_a_texture_and_leaves_out_the_rest() {
        NEXT.store(larps as *const () as usize, Ordering::Release);
        let texture = [0u64; 12];
        let view = |t: u64| [0, t, 0, 7u64];
        let (live, empty, odd, float) = (view(texture.as_ptr() as u64), view(0), view(texture.as_ptr() as u64 + 3), view(0x3f80_0000));
        let at = |v: &[u64; 4]| v.as_ptr() as u64;
        assert_eq!(rewrite(at(&live), 15, 2), larps(at(&live), 15, 2));
        assert_eq!(SKIPPED.load(Ordering::Relaxed), 0);
        assert_eq!([rewrite(at(&empty), 15, 2), rewrite(at(&odd), 3, 2), rewrite(0, 3, 2)], [0, 0, 0]);
        assert_eq!(SKIPPED.load(Ordering::Relaxed), 3);
        assert_eq!(LAST.load(Ordering::Relaxed), 0);
        // A number that could be an address is passed on: only what cannot be one is left out.
        assert_eq!(rewrite(at(&float), 0, 0), larps(at(&float), 0, 0));
    }

    #[test]
    fn follows_only_a_jump() {
        assert_eq!(jump_target(0x1000, [0xE9, 0xFB, 0x0F, 0, 0]), Some(0x2000));
        assert_eq!(jump_target(0x1000, [0xE9, 0xFB, 0xFF, 0xFF, 0xFF]), Some(0x1000));
        assert_eq!(jump_target(0x1000, [0x41, 0x56, 0x56, 0x57, 0x55]), None);
    }
}
