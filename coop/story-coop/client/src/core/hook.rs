//! Entry hooks in the title's code (B92: the callhook port). Ported from larp
//! (`larp-loader/src/callhook.rs` `hook_entry` and `tls.rs` `near_block`), which ports it from Darner
//! (TrustNo1, GPL-3.0); only the entry hook is here, with `String` errors instead of anyhow.
//!
//! A function entry whose first bytes are `prologue` (whole, position-independent instructions,
//! at least 5 bytes) becomes a jump to a thunk on a page of ours within rel32 reach. The thunk saves every
//! volatile register, the flags and xmm0-5, calls `before` with the saved registers, restores
//! everything, runs the prologue and jumps on into the function: the title sees the same registers,
//! flags and stack as without it. **Refuses, changing nothing, unless the bytes there are `prologue`.**

use std::ffi::c_void;

use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows_sys::Win32::System::Memory::{VirtualAlloc, VirtualProtect, MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_READWRITE};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// The general registers as the thunk saved them, lowest address first; `ret` is the return address.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct Regs {
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rax: u64,
    pub flags: u64,
    pub ret: u64,
}

pub type Before = unsafe extern "C" fn(*mut Regs);

fn before_thunk(before: usize, replaced: &[u8], resume: usize) -> Vec<u8> {
    let mut c = vec![0x9C, 0x50, 0x51, 0x52, 0x41, 0x50, 0x41, 0x51, 0x41, 0x52, 0x41, 0x53];
    c.extend([0x48, 0x81, 0xEC, 0x88, 0, 0, 0]); // sub rsp, 0x88
    for x in 0..6u8 {
        c.extend([0xF3, 0x0F, 0x7F, 0x44 | x << 3, 0x24, 0x20 + 0x10 * x]); // movdqu [rsp+..], xmmN
    }
    c.extend([0x48, 0x8D, 0x8C, 0x24, 0x88, 0, 0, 0]); // lea rcx, [rsp+0x88]
    c.extend([0x48, 0xB8]);
    c.extend((before as u64).to_le_bytes()); // mov rax, before
    c.extend([0xFF, 0xD0]); // call rax
    for x in 0..6u8 {
        c.extend([0xF3, 0x0F, 0x6F, 0x44 | x << 3, 0x24, 0x20 + 0x10 * x]); // movdqu xmmN, [rsp+..]
    }
    c.extend([0x48, 0x81, 0xC4, 0x88, 0, 0, 0]); // add rsp, 0x88
    c.extend([0x41, 0x5B, 0x41, 0x5A, 0x41, 0x59, 0x41, 0x58, 0x5A, 0x59, 0x58, 0x9D]);
    c.extend(replaced);
    c.extend([0xFF, 0x25, 0, 0, 0, 0]); // jmp [rip]
    c.extend((resume as u64).to_le_bytes());
    c
}

/// A fresh page of ours within rel32 reach of `near_to` (leaked: title code calls into it).
fn near(near_to: usize) -> Result<*mut u8, String> {
    const GRANULE: usize = 0x1_0000;
    let above = (near_to + 1).next_multiple_of(GRANULE);
    for k in 0..(1usize << 14) {
        for hint in [near_to.checked_sub(GRANULE + k * GRANULE), Some(above + k * GRANULE)] {
            let Some(hint) = hint else { continue };
            // SAFETY: a fresh allocation at a free address, or null.
            let p = unsafe { VirtualAlloc(hint as *const c_void, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) };
            if !p.is_null() {
                return Ok(p.cast());
            }
        }
    }
    Err("no free page near the hook site".into())
}

pub fn place(near_to: usize, code: &[u8]) -> Result<usize, String> {
    let page = near(near_to)?;
    // SAFETY: our fresh 4096-byte page; the thunk is ~150 bytes.
    unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), page, code.len()) };
    let mut old = 0;
    // SAFETY: our page.
    if unsafe { VirtualProtect(page as _, 4096, PAGE_EXECUTE_READ, &mut old) } == 0 {
        return Err(format!("VirtualProtect(thunk) failed: {}", std::io::Error::last_os_error()));
    }
    Ok(page as usize)
}

fn rel32(from_end: usize, to: usize) -> Result<[u8; 4], String> {
    i32::try_from(to as i64 - from_end as i64).map(i32::to_le_bytes).map_err(|_| "thunk out of rel32 reach".to_string())
}

/// Hooks the function entry at `entry` (see the module).
///
/// # Safety
/// `entry` is mapped title code; no thread is executing its first `prologue.len()` bytes, and no code
/// jumps into the middle of them.
pub unsafe fn hook_entry(entry: usize, prologue: &[u8], before: Before) -> Result<(), String> {
    if prologue.len() < 5 {
        return Err("prologue too short for a jump".into());
    }
    // SAFETY: the caller's mapped code.
    let found = unsafe { std::slice::from_raw_parts(entry as *const u8, prologue.len()) };
    if found != prologue {
        return Err(format!("bytes at {entry:#x} are {found:02x?}, expected {prologue:02x?}"));
    }
    let thunk = place(entry, &before_thunk(before as usize, prologue, entry + prologue.len()))?;
    let mut jump = vec![0xE9];
    jump.extend(rel32(entry + 5, thunk)?);
    jump.resize(prologue.len(), 0x90);
    let mut old = 0;
    // SAFETY: the caller's code range; restored after the write.
    unsafe {
        if VirtualProtect(entry as _, jump.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return Err(format!("VirtualProtect(code) failed: {}", std::io::Error::last_os_error()));
        }
        std::ptr::copy_nonoverlapping(jump.as_ptr(), entry as *mut u8, jump.len());
        VirtualProtect(entry as _, jump.len(), old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), entry as _, jump.len());
    }
    Ok(())
}

/// Aims the `jmp rel32` that is at `at` somewhere else, in one store: other threads may be running it.
///
/// # Safety
/// `at` is mapped code holding a five-byte jump whose bytes lie within one 8-byte word or cache line.
pub unsafe fn aim_jump(at: usize, to: usize) -> Result<(), String> {
    let to = i32::from_le_bytes(rel32(at + 5, to)?);
    if (at + 1) % 64 > 60 {
        return Err("the jump crosses a cache line".into());
    }
    let mut old = 0;
    // SAFETY: the caller's code; its protection is put back after the write.
    unsafe {
        if VirtualProtect(at as _, 5, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return Err(format!("VirtualProtect(jump) failed: {}", std::io::Error::last_os_error()));
        }
        std::arch::asm!("mov dword ptr [{}], {:e}", in(reg) at + 1, in(reg) to, options(nostack, preserves_flags));
        VirtualProtect(at as _, 5, old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), at as _, 5);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thunk_shape() {
        let t = before_thunk(0x1122_3344_5566_7788, &[0x41, 0x57, 0x41, 0x56, 0x56], 0x1_4000_1000);
        assert_eq!(&t[..12], &[0x9C, 0x50, 0x51, 0x52, 0x41, 0x50, 0x41, 0x51, 0x41, 0x52, 0x41, 0x53]);
        assert!(t.windows(8).any(|w| w == 0x1122_3344_5566_7788u64.to_le_bytes()));
        assert_eq!(&t[t.len() - 8..], &0x1_4000_1000u64.to_le_bytes());
        assert!(t.windows(5).any(|w| w == [0x41, 0x57, 0x41, 0x56, 0x56]), "prologue replayed");
    }
}
