//! A121 split screen: `pad` / `REVIVED_PAD` picks which XInput controller this game reads, so two games on one
//! PC each get their own. larp polls all four XInput slots in every game it runs (larp-hle
//! `modules/gameinput.rs`) and has no switch for that, so this swaps larp.exe's own imports of `XInputGetState`
//! and `XInputSetState` (by name from `xinput1_4.dll`; checked on the tester's larp.exe, SHA-256 ac64bea2…)
//! for ones that show only the chosen controller, as slot 0, and no controller in slots 1-3.
//!
//! - `pad = "0"` .. `"3"`: that XInput slot only (the launcher calls them Controller 1-4).
//! - `pad = "none"`: no controllers at all (the mouse & keyboard game).
//! - unset or `"all"`: larp's imports are left alone.
//!
//! Auto-continue (0.0.67): a controller game starts at the title screen, where nobody is looking (game 1 has the
//! player's attention). Until it is first in the world, A is pressed on its controller for 0.15 s every 2 s,
//! as the runner taps Enter (= A) into its games; `set_auto_continue(false)` (the entry, on reaching the world)
//! ends it for good. Only when the real controller answers: no pad is ever faked.
//!
//! PlayStation pads larp reads over HID are not covered; the launcher sets `LARP_DUALSENSE=0` in split screen.
//! Only pointers in larp.exe's import table change; the title's code is not touched.

/// Which controllers this game sees.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pad {
    /// None (mouse & keyboard).
    None,
    /// Only this XInput slot (0-3), shown to larp as slot 0.
    Slot(u32),
}

/// `""`/`"all"` -> `None` (untouched), `"none"` -> no pads, `"0"`..`"3"` -> that slot.
pub fn parse(v: &str) -> Result<Option<Pad>, String> {
    match v.trim().to_ascii_lowercase().as_str() {
        "" | "all" => Ok(None),
        "none" | "mnk" => Ok(Some(Pad::None)),
        s => match s.parse::<u32>() {
            Ok(n) if n < 4 => Ok(Some(Pad::Slot(n))),
            _ => Err(format!("{v:?} is not none, all or 0-3")),
        },
    }
}

/// Where `names` imported from a DLL whose name starts with `dll_prefix` (any case) sit in the import address
/// table: (name, RVA of the IAT slot). `image` is a mapped PE32+ image (offsets are RVAs).
pub fn find_imports(image: &[u8], dll_prefix: &str, names: &[&str]) -> Vec<(String, usize)> {
    let u16_at = |o: usize| image.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let u32_at = |o: usize| image.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let u64_at = |o: usize| image.get(o..o + 8).map(|b| u64::from_le_bytes(b.try_into().unwrap()));
    let cstr = |o: usize| -> Option<String> {
        let tail = image.get(o..)?;
        let end = tail.iter().position(|&b| b == 0)?;
        Some(String::from_utf8_lossy(&tail[..end]).into_owned())
    };
    let mut out = Vec::new();
    let Some(nt) = u32_at(0x3c).map(|v| v as usize) else { return out };
    if u32_at(nt) != Some(0x4550) || u16_at(nt + 24) != Some(0x20b) {
        return out; // not "PE\0\0" with a PE32+ optional header
    }
    // Data directory 1 (imports) of a PE32+ optional header: optional header (nt + 24) + 0x70 + 8.
    let Some(imports) = u32_at(nt + 24 + 0x78).map(|v| v as usize) else { return out };
    if imports == 0 {
        return out;
    }
    let prefix = dll_prefix.to_ascii_lowercase();
    for d in (imports..).step_by(20).take(4096) {
        let (Some(names_rva), Some(name), Some(iat)) = (u32_at(d), u32_at(d + 12), u32_at(d + 16)) else { break };
        if name == 0 && iat == 0 {
            break;
        }
        if !cstr(name as usize).is_some_and(|n| n.to_ascii_lowercase().starts_with(&prefix)) {
            continue;
        }
        let lookup = if names_rva != 0 { names_rva } else { iat } as usize;
        for i in 0..4096usize {
            let Some(entry) = u64_at(lookup + i * 8) else { break };
            if entry == 0 {
                break;
            }
            if entry & (1 << 63) != 0 {
                continue; // by ordinal
            }
            if let Some(n) = cstr(entry as usize + 2).filter(|n| names.contains(&n.as_str())) {
                out.push((n, iat as usize + i * 8));
            }
        }
    }
    out
}

#[cfg(windows)]
mod win {
    use super::Pad;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Memory::{VirtualProtect, PAGE_READWRITE};
    use windows_sys::Win32::System::ProcessStatus::{GetModuleInformation, MODULEINFO};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    const NOT_CONNECTED: u32 = 1167; // ERROR_DEVICE_NOT_CONNECTED
    const NO_PAD: u32 = u32::MAX;
    type GetState = unsafe extern "system" fn(u32, *mut c_void) -> u32;
    type SetState = unsafe extern "system" fn(u32, *mut c_void) -> u32;

    static CHOICE: AtomicU32 = AtomicU32::new(NO_PAD);
    static REAL_GET: AtomicUsize = AtomicUsize::new(0);
    static REAL_SET: AtomicUsize = AtomicUsize::new(0);
    /// Calls larp made, and how many found the chosen controller there.
    pub static ASKED: AtomicU64 = AtomicU64::new(0);
    pub static ANSWERED: AtomicU64 = AtomicU64::new(0);
    /// Auto-continue: 0 = off, else the tick count (ms) it was turned on at.
    static AUTO_SINCE: AtomicU64 = AtomicU64::new(0);
    /// Presses made, for the log.
    pub static AUTO_PRESSES: AtomicU64 = AtomicU64::new(0);
    const XINPUT_GAMEPAD_A: u16 = 0x1000;

    /// Presses A now and then until turned off (see the module notes). Off is for good.
    pub fn set_auto_continue(on: bool) {
        if on {
            // SAFETY: no arguments.
            let now = unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() };
            let _ = AUTO_SINCE.compare_exchange(0, now.max(1), Relaxed, Relaxed);
        } else {
            AUTO_SINCE.store(u64::MAX, Relaxed);
        }
    }

    /// Whether A is held by auto-continue right now: 0.15 s of every 2 s, from 10 s after it was turned on.
    fn auto_a() -> bool {
        let since = AUTO_SINCE.load(Relaxed);
        if since == 0 || since == u64::MAX {
            return false;
        }
        // SAFETY: no arguments.
        let t = unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() }.saturating_sub(since);
        t >= 10_000 && t % 2000 < 150
    }

    unsafe extern "system" fn get_state(slot: u32, state: *mut c_void) -> u32 {
        ASKED.fetch_add(1, Relaxed);
        let (choice, real) = (CHOICE.load(Relaxed), REAL_GET.load(Relaxed));
        if slot != 0 || choice == NO_PAD || real == 0 {
            return NOT_CONNECTED;
        }
        // SAFETY: the address larp's import table held for XInputGetState.
        let r = unsafe { std::mem::transmute::<usize, GetState>(real)(choice, state) };
        if r == 0 {
            ANSWERED.fetch_add(1, Relaxed);
            if auto_a() && !state.is_null() {
                // XINPUT_STATE: u32 dwPacketNumber, then XINPUT_GAMEPAD with u16 wButtons first.
                // SAFETY: larp's XINPUT_STATE, just filled by XInputGetState.
                unsafe {
                    let buttons = (state as *mut u8).add(4) as *mut u16;
                    if buttons.read_unaligned() & XINPUT_GAMEPAD_A == 0 {
                        buttons.write_unaligned(buttons.read_unaligned() | XINPUT_GAMEPAD_A);
                        let packet = state as *mut u32;
                        packet.write_unaligned(packet.read_unaligned().wrapping_add(0x4000_0000));
                        AUTO_PRESSES.fetch_add(1, Relaxed);
                    }
                }
            }
        }
        r
    }

    unsafe extern "system" fn set_state(slot: u32, vibration: *mut c_void) -> u32 {
        let (choice, real) = (CHOICE.load(Relaxed), REAL_SET.load(Relaxed));
        if slot != 0 || choice == NO_PAD || real == 0 {
            return NOT_CONNECTED;
        }
        // SAFETY: the address larp's import table held for XInputSetState.
        unsafe { std::mem::transmute::<usize, SetState>(real)(choice, vibration) }
    }

    /// Swaps larp.exe's XInput imports. Returns what it did, for the log.
    pub fn install(pad: Pad) -> Result<String, String> {
        CHOICE.store(match pad { Pad::None => NO_PAD, Pad::Slot(n) => n }, Relaxed);
        // SAFETY: the process's own exe, mapped for as long as the process runs.
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        let mut info: MODULEINFO = unsafe { std::mem::zeroed() };
        // SAFETY: our process and module, room for the info.
        if unsafe { GetModuleInformation(GetCurrentProcess(), base as _, &mut info, std::mem::size_of::<MODULEINFO>() as u32) } == 0 {
            return Err("can't read larp.exe's module size".into());
        }
        // SAFETY: the mapped image, SizeOfImage bytes from its base (headers and sections are readable).
        let image = unsafe { std::slice::from_raw_parts(base as *const u8, info.SizeOfImage as usize) };
        let found = super::find_imports(image, "xinput", &["XInputGetState", "XInputSetState"]);
        if !found.iter().any(|(n, _)| n == "XInputGetState") {
            return Err(format!("larp.exe imports no XInputGetState (found {found:?})"));
        }
        for (name, rva) in &found {
            let slot = (base + rva) as *mut usize;
            let (ours, real) = if name == "XInputGetState" { (get_state as GetState as usize, &REAL_GET) } else { (set_state as SetState as usize, &REAL_SET) };
            let mut old = 0u32;
            // SAFETY: one pointer-sized, aligned slot of larp.exe's import table; protection restored after.
            unsafe {
                if VirtualProtect(slot as *const c_void, 8, PAGE_READWRITE, &mut old) == 0 {
                    return Err(format!("can't unprotect the {name} import"));
                }
                real.store(slot.read(), Relaxed);
                slot.write(ours);
                VirtualProtect(slot as *const c_void, 8, old, &mut old);
            }
        }
        Ok(match pad {
            Pad::None => format!("controllers: none for this game (mouse & keyboard); {} XInput imports swapped", found.len()),
            Pad::Slot(n) => format!("controllers: only Controller {} (XInput slot {n}), as slot 0; {} XInput imports swapped", n + 1, found.len()),
        })
    }
}

#[cfg(windows)]
pub use win::{install, set_auto_continue, ANSWERED, ASKED, AUTO_PRESSES};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses() {
        assert_eq!(parse(""), Ok(None));
        assert_eq!(parse("ALL"), Ok(None));
        assert_eq!(parse("none"), Ok(Some(Pad::None)));
        assert_eq!(parse(" 3 "), Ok(Some(Pad::Slot(3))));
        assert!(parse("4").is_err() && parse("x").is_err());
    }

    /// A tiny mapped PE32+ image importing XInputSetState, XInputGetState and an ordinal from XINPUT1_4.dll,
    /// and Sleep from KERNEL32.dll.
    fn image() -> Vec<u8> {
        let mut m = vec![0u8; 0x1000];
        let w16 = |m: &mut Vec<u8>, o: usize, v: u16| m[o..o + 2].copy_from_slice(&v.to_le_bytes());
        let w32 = |m: &mut Vec<u8>, o: usize, v: u32| m[o..o + 4].copy_from_slice(&v.to_le_bytes());
        let w64 = |m: &mut Vec<u8>, o: usize, v: u64| m[o..o + 8].copy_from_slice(&v.to_le_bytes());
        let ws = |m: &mut Vec<u8>, o: usize, s: &str| m[o..o + s.len()].copy_from_slice(s.as_bytes());
        w32(&mut m, 0x3c, 0x80);
        w32(&mut m, 0x80, 0x4550);
        w16(&mut m, 0x80 + 24, 0x20b);
        w32(&mut m, 0x80 + 24 + 0x78, 0x200);
        // descriptor 0: KERNEL32.dll
        w32(&mut m, 0x200, 0x300);
        w32(&mut m, 0x200 + 12, 0x500);
        w32(&mut m, 0x200 + 16, 0x340);
        // descriptor 1: XINPUT1_4.dll
        w32(&mut m, 0x214, 0x380);
        w32(&mut m, 0x214 + 12, 0x520);
        w32(&mut m, 0x214 + 16, 0x3c0);
        ws(&mut m, 0x500, "KERNEL32.dll");
        ws(&mut m, 0x520, "XINPUT1_4.dll");
        w64(&mut m, 0x300, 0x600);
        ws(&mut m, 0x602, "Sleep");
        w64(&mut m, 0x380, 0x620);
        w64(&mut m, 0x388, 1 << 63 | 100);
        w64(&mut m, 0x390, 0x640);
        ws(&mut m, 0x622, "XInputSetState");
        ws(&mut m, 0x642, "XInputGetState");
        m
    }

    #[test]
    fn finds_xinput_imports() {
        let m = image();
        let f = find_imports(&m, "xinput", &["XInputGetState", "XInputSetState"]);
        assert_eq!(f, vec![("XInputSetState".to_string(), 0x3c0), ("XInputGetState".to_string(), 0x3d0)]);
        assert!(find_imports(&m, "user32", &["XInputGetState"]).is_empty());
        assert!(find_imports(&m[..0x100], "xinput", &["XInputGetState"]).is_empty());
        assert!(find_imports(&[0u8; 0x40], "xinput", &["XInputGetState"]).is_empty());
    }
}
