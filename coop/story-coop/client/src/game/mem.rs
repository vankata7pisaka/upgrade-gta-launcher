//! Reading the title's memory from inside the process (Agent A).
//!
//! The title is larp's `larp-image-<hash>.dll`, relocated: every address is `base + RVA`
//! (docs/findings/a65-larp-deep-dive.md). Reads follow larp's own rule for 1.0.2.1 (`vehicle.rs`
//! `ptr_ok`): a pointer is read through only when it lies in the user address range and is aligned; the
//! globals themselves sit in the image's `.data`, which is always mapped while the title runs.

use std::sync::atomic::{AtomicUsize, Ordering};

static BASE: AtomicUsize = AtomicUsize::new(0);

/// Preferred image base of build 1.0.2.1 (game-facts.md addresses are given against it).
pub const PREFERRED: usize = 0x1_4000_0000;
/// World sectors are 32 m (`Packed` positions: f32 x, y, z + i16 sector x, y; xVIce teleport.rs).
pub const SECTOR: f64 = 32.0;

/// The title image's base, or 0 before the core has set it (B92, [`set_base`]).
pub fn base() -> usize {
    let b = BASE.load(Ordering::Acquire);
    if b != 0 {
        return b;
    }
    let found = find_image();
    if found != 0 {
        BASE.store(found, Ordering::Release);
    }
    found
}

/// Lets the core hand over the base it found itself (title-main thread attach).
pub fn set_base(base: usize) {
    BASE.store(base, Ordering::Release);
}

/// True for an address that can hold a title object: user range, 8-byte aligned (larp `ptr_ok`).
pub fn ptr_ok(p: usize) -> bool {
    (0x1_0000..0x7fff_ffff_0000).contains(&p) && p.is_multiple_of(8)
}

/// Reads a `T` at `addr`. The caller makes sure `addr` is inside a live object (a `.data` global of the
/// image, or a `ptr_ok` object pointer plus a known offset).
///
/// On Windows the read goes through `ReadProcessMemory` on our own process, so a pointer the title freed a
/// moment ago gives zeros instead of an access violation: the tick reads from ReVIved's own thread until it
/// moves onto the game thread (A71), and xVIce's teleport reads the same way. Costs about a microsecond.
///
/// # Safety
/// `T` must be plain data (every bit pattern valid, all zeros included). Off Windows (tests) `addr` must
/// be readable for `size_of::<T>()` bytes.
pub unsafe fn read<T: Copy>(addr: usize) -> T {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let mut out = std::mem::MaybeUninit::<T>::zeroed();
        let mut got = 0usize;
        // SAFETY: our own process and our own buffer; an unreadable page makes the call fail.
        let ok = unsafe {
            ReadProcessMemory(GetCurrentProcess(), addr as *const _, out.as_mut_ptr().cast(), size_of::<T>(), &mut got)
        };
        if ok == 0 || got != size_of::<T>() {
            // SAFETY: the caller's promise that zeros are a valid T.
            return unsafe { std::mem::MaybeUninit::<T>::zeroed().assume_init() };
        }
        // SAFETY: fully written by the read.
        unsafe { out.assume_init() }
    }
    #[cfg(not(windows))]
    // SAFETY: the caller's promise; unaligned read so packed fields are fine.
    unsafe {
        (addr as *const T).read_unaligned()
    }
}

/// A global of the image at `rva` (an RVA, not a VA at the preferred base).
pub fn global<T: Copy>(rva: usize) -> Option<T> {
    let b = base();
    if b == 0 {
        return None;
    }
    // SAFETY: `.data` of the mapped image.
    Some(unsafe { read::<T>(b + rva) })
}

/// A pointer global, checked with [`ptr_ok`].
pub fn global_ptr(rva: usize) -> Option<usize> {
    global::<u64>(rva).map(|p| p as usize).filter(|&p| ptr_ok(p))
}

/// A world position stored packed: f32 x, y, z, then i16 sector x, y at +0x0c / +0x0e.
///
/// # Safety
/// `at` must be readable for 16 bytes.
pub unsafe fn packed_position(at: usize) -> [f64; 3] {
    // SAFETY: the caller's promise.
    let (x, y, z, sx, sy) = unsafe {
        (read::<f32>(at), read::<f32>(at + 4), read::<f32>(at + 8), read::<i16>(at + 12), read::<i16>(at + 14))
    };
    [x as f64 + SECTOR * sx as f64, y as f64 + SECTOR * sy as f64, z as f64]
}

/// Reads `out.len()` bytes at `addr`: false (and `out` unspecified) if any of it is unreadable.
/// Fault-safe on Windows like [`read`]; off Windows the caller must pass readable memory.
pub fn read_into(addr: usize, out: &mut [u8]) -> bool {
    if addr < 0x1_0000 {
        return false;
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let mut got = 0usize;
        // SAFETY: our own process and buffer.
        let ok = unsafe { ReadProcessMemory(GetCurrentProcess(), addr as *const _, out.as_mut_ptr().cast(), out.len(), &mut got) };
        ok != 0 && got == out.len()
    }
    #[cfg(not(windows))]
    {
        // SAFETY: the caller's promise (tests only).
        unsafe { std::ptr::copy_nonoverlapping(addr as *const u8, out.as_mut_ptr(), out.len()) };
        true
    }
}

/// Writes `bytes` at `addr`: **the only way ReVIved writes game memory** (A68 puppets, behind their
/// switch). On Windows through `WriteProcessMemory` of our own process, so a page that is gone is a
/// failed call (false), not a fault. Off Windows (tests) a plain copy.
///
/// # Safety
/// `addr` must be a field of a live game object that the caller means to change.
pub unsafe fn write_bytes(addr: usize, bytes: &[u8]) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Diagnostics::Debug::WriteProcessMemory;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let mut put = 0usize;
        // SAFETY: our own process; an unwritable page makes the call fail.
        let ok = unsafe { WriteProcessMemory(GetCurrentProcess(), addr as *const _, bytes.as_ptr().cast(), bytes.len(), &mut put) };
        ok != 0 && put == bytes.len()
    }
    #[cfg(not(windows))]
    {
        // SAFETY: the caller's promise.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), addr as *mut u8, bytes.len()) };
        true
    }
}

/// Writes `bytes` at `addr` with a plain store, **only** if every page it touches is committed,
/// plain read-write (no guard, no write-copy, no execute) right now: false otherwise, and nothing is
/// written. A68: `WriteProcessMemory` took ~13 ms per write on the pages holding a ped's physics
/// copies (a68-05), against ~3 µs per write on the ped's own record; the plain store is as fast as
/// any memory write. The page check is a `VirtualQuery` (~1 µs). Off Windows: a plain copy.
///
/// # Safety
/// `addr` must be a field of a live game object that the caller means to change. (A page freed between
/// the check and the store would fault; the window is a few instructions.)
pub unsafe fn write_fast(addr: usize, bytes: &[u8]) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Memory::{VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_READWRITE};
        let end = addr + bytes.len();
        let mut at = addr;
        while at < end {
            let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
            // SAFETY: a query of our own address space.
            if unsafe { VirtualQuery(at as *const _, &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) } == 0 {
                return false;
            }
            if info.State != MEM_COMMIT || info.Protect != PAGE_READWRITE {
                return false;
            }
            at = info.BaseAddress as usize + info.RegionSize;
        }
    }
    // SAFETY: checked above (Windows) / the caller's promise (tests).
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), addr as *mut u8, bytes.len()) };
    true
}

/// A world position in the packed form (`packed_position`'s inverse): whole 32 m sectors in the two
/// i16, the rest in the floats (|local| <= 16 m), as xVIce's teleport does.
pub fn pack(world: [f64; 3]) -> [u8; 16] {
    let mut b = [0u8; 16];
    for i in 0..2 {
        let sector = (world[i] / SECTOR).round().clamp(-32768.0, 32767.0);
        b[i * 4..i * 4 + 4].copy_from_slice(&((world[i] - sector * SECTOR) as f32).to_le_bytes());
        b[12 + i * 2..14 + i * 2].copy_from_slice(&(sector as i16).to_le_bytes());
    }
    b[8..12].copy_from_slice(&(world[2] as f32).to_le_bytes());
    b
}

/// A row of three f32.
///
/// # Safety
/// `at` must be readable for 12 bytes.
pub unsafe fn vec3(at: usize) -> [f32; 3] {
    // SAFETY: the caller's promise.
    unsafe { [read::<f32>(at), read::<f32>(at + 4), read::<f32>(at + 8)] }
}

/// The core finds the image (`larp-image-*.dll`) and hands it over with [`set_base`] (core `entry`);
/// until then there is no base.
fn find_image() -> usize {
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_position_adds_sectors() {
        let mut b = [0u8; 16];
        b[0..4].copy_from_slice(&(-14.04f32).to_le_bytes());
        b[4..8].copy_from_slice(&(-24.482f32).to_le_bytes());
        b[8..12].copy_from_slice(&6.997f32.to_le_bytes());
        b[12..14].copy_from_slice(&(-73i16).to_le_bytes());
        b[14..16].copy_from_slice(&(-172i16).to_le_bytes());
        // SAFETY: a local buffer.
        let p = unsafe { packed_position(b.as_ptr() as usize) };
        assert!((p[0] - -2350.04).abs() < 0.01 && (p[1] - -5528.482).abs() < 0.01 && (p[2] - 6.997).abs() < 0.001);
    }

    #[test]
    fn pack_round_trips() {
        for w in [[-2350.04, -5528.482, 7.0], [15.9, -16.1, -1.0], [0.0, 0.0, 0.0], [1_000_000.0, -3.0, 500.0]] {
            let b = pack(w);
            // SAFETY: a local buffer.
            let back = unsafe { packed_position(b.as_ptr() as usize) };
            for i in 0..3 {
                assert!((back[i] - w[i]).abs() < 0.01, "{w:?} -> {back:?}");
            }
            let local = f32::from_le_bytes(b[0..4].try_into().unwrap());
            assert!(local.abs() <= 16.0);
        }
    }

    #[test]
    fn ptr_ok_range() {
        assert!(!ptr_ok(0));
        assert!(!ptr_ok(0x1001));
        assert!(ptr_ok(0x1_0003_0100));
        assert!(!ptr_ok(0xffff_8000_0000_0000));
    }
}
