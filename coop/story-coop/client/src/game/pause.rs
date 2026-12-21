//! The game goes on while its pause menu (or another pausing UI app such as the map) is open,
//! for as long as another player is connected: paused, this player and (on the host) everybody's
//! traffic stood still for the others, and this world fell behind theirs. When playing alone (not
//! connected, or hosting solo with no friend in the session), pause stops the world as usual.
//!
//! How 1.0.2.1 pauses on menus:
//! 1. The pause menu UIApp (`PauseScreen`, vtable `0x61B2670`): its enter/resume helper
//!    (`0x2356950`) checks the three pause flags and, if none are set, marks `this + 0xCC = 1`
//!    and calls `0x2356A40` to acquire a type-1 pause token (`0x22269B0`, stored at `this + 0xB8`),
//!    which sets `SYS_PAUSE` (`0x7446278`). Patching the `jne` at `0x2356980` (`0x75` -> `0xEB`)
//!    skips both `this + 0xCC = 1` and the token acquisition cleanly, just as when the game itself
//!    declines to pause; its UI, audio and exit paths keep working without touching any token.
//! 2. Any other UIApp with flag `0x400` (`PAUSES_GAME`, e.g. standalone menus): `0x22FE3F0` calls
//!    `0x5EA9A80` on enter to acquire a type-1 pause token into `*(this + 0x08) + 0x20`. Patching
//!    its entry byte (`0x56` `push rsi` -> `0xC3` `ret`) skips that acquisition; `0x22FD570` checks
//!    for null on close and skips release cleanly.
//! 3. Legacy menu pause (`0x878890` -> `0x2226A70`, setting `0x7446279` -> `MENU_PAUSE` `0xABBE2E1`
//!    and `0x74517C0`): its immediate `1` at `0x2226A76` is changed to `0`.
//!
//! Streaming pauses (`0x23D5150`, token type 2), system/save/focus pauses (`0x28BB490`, `0x292F8B0`,
//! `0x2AFE820`), and script pauses (`0xABBE2E0`) are untouched.
//!
//! If another player joins while the pause menu is already open, [`release_held_if_pending`]
//! (called on the game thread from `dedicated::callback`) releases any token held by `PauseScreen`
//! or a `PAUSES_GAME` UIApp through the game's own mutex-protected `0x59A31D0`, so the world
//! resumes immediately with the menu still open.
//!
//! While the world runs behind an open menu, `dedicated::callback` calls `hands_off()` whenever
//! [`menu_open`] reports that `PauseScreen`, a `PAUSES_GAME` UIApp, or the legacy menu flag is up.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};

use super::mem;

/// Legacy "ask for a pause": `mov byte ptr [rip + 0x521F802], 1; ret`.
const ASK: usize = 0x0222_6A70;
const ASK_CODE: [u8; 8] = [0xC6, 0x05, 0x02, 0xF8, 0x21, 0x05, 0x01, 0xC3];
/// Where in `ASK` the immediate `1` is.
const ASK_VALUE: usize = 6;
/// The byte `ASK` sets.
const ASKED: usize = 0x0744_6279;
/// In the legacy menu-follow function (`0x878890`): the call of `ASK`, and the write of `OPEN`.
const CALL: usize = 0x0087_892C;
const CALL_CODE: [u8; 5] = [0xE8, 0x3F, 0xE1, 0x9A, 0x01];
const NOTE: usize = 0x0087_8967;
const NOTE_CODE: [u8; 7] = [0x40, 0x88, 0x3D, 0x52, 0x8E, 0xBD, 0x06];
/// Legacy pause-menu-open byte.
const OPEN: usize = 0x0745_17C0;

/// In `PauseScreen` enter/resume (`0x2356950`): `cmp [MENU_PAUSE], 0; jne +0x0f; mov rcx, rsi; mov [rsi+0xcc], 1; call 0x2356a40`.
const PAUSE_ENTER: usize = 0x0235_6979;
const PAUSE_ENTER_CODE: [u8; 24] = [
    0x80, 0x3D, 0x61, 0x79, 0x86, 0x08, 0x00, // cmp byte ptr [0xABBE2E1], 0
    0x75, 0x0F, // jne +0x0f (patched: 0xEB = jmp +0x0f)
    0x48, 0x89, 0xF1, // mov rcx, rsi
    0xC6, 0x86, 0xCC, 0x00, 0x00, 0x00, 0x01, // mov byte ptr [rsi + 0xCC], 1
    0xE8, 0xAF, 0x00, 0x00, 0x00, // call 0x2356A40
];
/// Offset of the `jne` opcode (`0x75` <-> `0xEB`) inside `PAUSE_ENTER_CODE`.
const PAUSE_ENTER_BRANCH: usize = 7;

/// Generic UIApp `PAUSES_GAME` (`0x400`) token acquirer (`0x5EA9A80`).
const UIAPP_PAUSE: usize = 0x05EA_9A80;
const UIAPP_PAUSE_CODE: [u8; 17] = [
    0x56, // push rsi (patched: 0xC3 = ret)
    0x48, 0x83, 0xEC, 0x20, // sub rsp, 0x20
    0xF6, 0x41, 0x1D, 0x04, // test byte ptr [rcx + 0x1D], 0x4
    0x75, 0x06, // jne +6
    0x48, 0x83, 0xC4, 0x20, 0x5E, 0xC3, // add rsp, 0x20; pop rsi; ret
];

/// Mutex-protected pause-token release: `void release_pause_token(void **slot)`.
const RELEASE_TOKEN: usize = 0x059A_31D0;
const RELEASE_TOKEN_CODE: [u8; 16] = [
    0x56, 0x57, 0x48, 0x83, 0xEC, 0x28, 0x48, 0x8D, 0x3D, 0xA3, 0x30, 0xAA, 0x01, 0x48, 0x89, 0xCE,
];

/// `UIAppManager *get_uiapp_manager()`: `mov rax, [0x999ABD8]; ret`.
const GET_UIAPP_MGR: usize = 0x05EA_99F0;
const GET_UIAPP_MGR_CODE: [u8; 8] = [0x48, 0x8B, 0x05, 0xE1, 0x11, 0xAF, 0x03, 0xC3];
const UIAPP_MGR: usize = 0x0999_ABD8;

/// Standard `UIAppEntry::GetApp` (`vtable + 0x28`): `lea rax, [rcx + 0x18]; ret`.
const ENTRY_TO_APP: usize = 0x04DF_8430;
const ENTRY_TO_APP_CODE: [u8; 5] = [0x48, 0x8D, 0x41, 0x18, 0xC3];

/// `PauseScreen` vtable (slot 12 = `OnExit`, slot 13 = `OnEnter`).
const PAUSE_SCREEN_VTABLE: usize = 0x061B_2670;
const PAUSE_SCREEN_ON_EXIT: usize = 0x0235_6440;
const PAUSE_SCREEN_ON_ENTER: usize = 0x0235_6470;

/// Offsets inside `UIAppManager`, `UIAppEntry`, `UIApp`, and `PauseScreen`.
const MGR_ENTRIES: usize = 0x20;
const MGR_COUNT: usize = 0x28;
const ENTRY_SIZE: usize = 16;
const ENTRY_PTR_OFF: usize = 8;
const ENTRY_GET_APP_VT_OFF: usize = 0x28;
const ENTRY_APP_OFF: usize = 0x18;
const APP_STATE_PTR: usize = 0x08;
const APP_FLAGS: usize = 0x1C;
const APP_STATE: usize = 0x22;
const APP_STATE_ACTIVE: u8 = 2;
const APP_STATE_EXITING: u8 = 3;
const FLAG_PAUSES_GAME: u32 = 0x400;
const PAUSE_SCREEN_TOKEN: usize = 0xB8;
const PAUSE_SCREEN_DID_PAUSE: usize = 0xCC;
const UIAPP_STATE_TOKEN: usize = 0x20;

/// Base of the validated title image (0: not initialised, nothing is changed).
static BASE: AtomicUsize = AtomicUsize::new(0);
/// `1` = pause works normally (original bytes); `0` = pause suppressed (world keeps running).
static WRITES: AtomicU8 = AtomicU8::new(1);
/// Set when `keep_running(true)` is enabled so the game thread releases any already-held menu pause token.
static RELEASE_PENDING: AtomicBool = AtomicBool::new(false);

/// Finds and verifies every pause site in the title mapped at `base`. Refuses a title whose code differs.
///
/// # Safety
/// `base` is the base of the mapped title image.
pub unsafe fn init(base: usize) -> Result<(), String> {
    let checks: [(usize, &[u8]); 8] = [
        (ASK, &ASK_CODE),
        (CALL, &CALL_CODE),
        (NOTE, &NOTE_CODE),
        (PAUSE_ENTER, &PAUSE_ENTER_CODE),
        (UIAPP_PAUSE, &UIAPP_PAUSE_CODE),
        (RELEASE_TOKEN, &RELEASE_TOKEN_CODE),
        (GET_UIAPP_MGR, &GET_UIAPP_MGR_CODE),
        (ENTRY_TO_APP, &ENTRY_TO_APP_CODE),
    ];
    for (at, code) in checks {
        // SAFETY: inside the image, as the caller says.
        let found = unsafe { std::slice::from_raw_parts((base + at) as *const u8, code.len()) };
        if found != code {
            return Err(format!("the title's code at {at:#x} is {found:02x?}, expected {code:02x?}"));
        }
    }
    // Verify PauseScreen's vtable slots 12 (OnExit) and 13 (OnEnter).
    // SAFETY: inside `.rdata` of the mapped title image.
    let on_exit = unsafe { ((base + PAUSE_SCREEN_VTABLE + 12 * 8) as *const usize).read_unaligned() };
    let on_enter = unsafe { ((base + PAUSE_SCREEN_VTABLE + 13 * 8) as *const usize).read_unaligned() };
    if on_exit != base + PAUSE_SCREEN_ON_EXIT || on_enter != base + PAUSE_SCREEN_ON_ENTER {
        return Err(format!(
            "PauseScreen vtable at {PAUSE_SCREEN_VTABLE:#x} has ({on_exit:#x}, {on_enter:#x}), expected ({:#x}, {:#x})",
            base + PAUSE_SCREEN_ON_EXIT,
            base + PAUSE_SCREEN_ON_ENTER
        ));
    }
    WRITES.store(1, Ordering::Release);
    RELEASE_PENDING.store(false, Ordering::Release);
    BASE.store(base, Ordering::Release);
    Ok(())
}

/// The pause menu pauses the game (`false`: as it does by itself) or not (`true`: world keeps running).
/// Returns whether that state changed.
pub fn keep_running(on: bool) -> bool {
    let base = BASE.load(Ordering::Acquire);
    let want = u8::from(!on);
    if base == 0 || WRITES.load(Ordering::Acquire) == want {
        return false;
    }
    let patches: [(usize, u8, u8); 3] = [
        (base + ASK + ASK_VALUE, 0x01, 0x00),
        (base + PAUSE_ENTER + PAUSE_ENTER_BRANCH, 0x75, 0xEB),
        (base + UIAPP_PAUSE, 0x56, 0xC3),
    ];
    let mut applied = 0usize;
    for &(addr, orig, patched) in &patches {
        let byte = if on { patched } else { orig };
        // SAFETY: bytes verified in `init`.
        if !unsafe { write_code(addr, byte) } {
            // Roll back any bytes already changed so we never leave a half-patched state.
            for &(prev_addr, prev_orig, prev_patched) in &patches[..applied] {
                let rollback = if on { prev_orig } else { prev_patched };
                // SAFETY: already unprotected and written above.
                let _ = unsafe { write_code(prev_addr, rollback) };
            }
            return false;
        }
        applied += 1;
    }
    WRITES.store(want, Ordering::Release);
    if on {
        // Legacy menu flag already set when another player joined.
        // SAFETY: a byte in the image's `.data`.
        unsafe { ((base + ASKED) as *mut u8).write_volatile(0) };
        // Ask the game thread to release any pause token already held by an open PauseScreen/UIApp.
        RELEASE_PENDING.store(true, Ordering::Release);
    } else {
        RELEASE_PENDING.store(false, Ordering::Release);
    }
    true
}

/// Visits every `UIApp` object (`entry + 0x18`) registered in `UIAppManager` (`[base + UIAPP_MGR]`).
fn for_each_uiapp(base: usize, mut f: impl FnMut(usize)) {
    // SAFETY: `.data` global pointer in the validated image; `mem::read` is fault-safe on Windows.
    let mgr = unsafe { mem::read::<usize>(base + UIAPP_MGR) };
    if !mem::ptr_ok(mgr) {
        return;
    }
    let count = (unsafe { mem::read::<u16>(mgr + MGR_COUNT) } as usize).min(256);
    let entries = unsafe { mem::read::<usize>(mgr + MGR_ENTRIES) };
    if count == 0 || !mem::ptr_ok(entries) {
        return;
    }
    let expected_get_app = base + ENTRY_TO_APP;
    for i in 0..count {
        let entry = unsafe { mem::read::<usize>(entries + i * ENTRY_SIZE + ENTRY_PTR_OFF) };
        if !mem::ptr_ok(entry) {
            continue;
        }
        let vt = unsafe { mem::read::<usize>(entry) };
        if !mem::ptr_ok(vt) {
            continue;
        }
        if unsafe { mem::read::<usize>(vt + ENTRY_GET_APP_VT_OFF) } != expected_get_app {
            continue;
        }
        f(entry + ENTRY_APP_OFF);
    }
}

/// If `keep_running(true)` was just turned on while a pause menu was already open (a friend joined
/// while you were paused alone), releases any pause tokens currently held by `PauseScreen` or a
/// `PAUSES_GAME` UIApp so the world starts running again with the menu still open.
///
/// Must be called on the game thread (`dedicated::callback`).
pub fn release_held_if_pending() {
    let base = BASE.load(Ordering::Acquire);
    if base == 0 || WRITES.load(Ordering::Acquire) != 0 || !RELEASE_PENDING.swap(false, Ordering::AcqRel) {
        return;
    }
    // SAFETY: `RELEASE_TOKEN` signature verified in `init`.
    let release: unsafe extern "C" fn(*mut usize) = unsafe { std::mem::transmute(base + RELEASE_TOKEN) };
    let pause_vt = base + PAUSE_SCREEN_VTABLE;
    for_each_uiapp(base, |app| {
        let vt = unsafe { mem::read::<usize>(app) };
        if vt == pause_vt {
            if unsafe { mem::read::<usize>(app + PAUSE_SCREEN_TOKEN) } != 0 {
                // SAFETY: `app + PAUSE_SCREEN_TOKEN` is `PauseScreen`'s pause token slot; `release`
                // takes the pause-token mutex, frees the token, and zeroes the slot.
                unsafe { release((app + PAUSE_SCREEN_TOKEN) as *mut usize) };
            }
            // Clear `did_pause` so `OnSuspend` / `OnExit` won't hand off or double-release.
            // SAFETY: live `PauseScreen` object on the game thread.
            unsafe { ((app + PAUSE_SCREEN_DID_PAUSE) as *mut u8).write_volatile(0) };
        }
        let flags = unsafe { mem::read::<u32>(app + APP_FLAGS) };
        if (flags & FLAG_PAUSES_GAME) != 0 {
            let state = unsafe { mem::read::<usize>(app + APP_STATE_PTR) };
            if mem::ptr_ok(state) && unsafe { mem::read::<usize>(state + UIAPP_STATE_TOKEN) } != 0 {
                // SAFETY: `state + UIAPP_STATE_TOKEN` is the UIApp's pause token slot.
                unsafe { release((state + UIAPP_STATE_TOKEN) as *mut usize) };
            }
        }
    });
}

/// A menu whose pause we suppressed is open and the game goes on behind it: what the player presses
/// is meant for the menu, so `dedicated::hands_off` must hold back world controls.
pub fn menu_open() -> bool {
    let base = BASE.load(Ordering::Acquire);
    if base == 0 || WRITES.load(Ordering::Acquire) != 0 {
        return false;
    }
    // Legacy pause-menu-open byte.
    // SAFETY: a byte in `.data` of the image checked in `init`.
    if unsafe { ((base + OPEN) as *const u8).read_volatile() } == 1 {
        return true;
    }
    let pause_vt = base + PAUSE_SCREEN_VTABLE;
    let mut open = false;
    for_each_uiapp(base, |app| {
        if open {
            return;
        }
        let state = unsafe { mem::read::<u8>(app + APP_STATE) };
        if state != APP_STATE_ACTIVE && state != APP_STATE_EXITING {
            return;
        }
        let vt = unsafe { mem::read::<usize>(app) };
        let flags = unsafe { mem::read::<u32>(app + APP_FLAGS) };
        // PauseScreen stays in state 2 even while suspended by a sub-screen (e.g. Settings/Map),
        // so checking its state covers the pause menu and all its sub-screens without false positives.
        if vt == pause_vt || (flags & FLAG_PAUSES_GAME) != 0 {
            open = true;
        }
    });
    open
}

/// Writes one byte of code. One byte is written whole: a thread that runs it meanwhile sees the old or the new one.
///
/// # Safety
/// `at` is mapped code.
#[cfg(windows)]
unsafe fn write_code(at: usize, byte: u8) -> bool {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{VirtualProtect, PAGE_EXECUTE_READWRITE};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut old = 0;
    // SAFETY: the caller's mapped byte; its protection is put back.
    unsafe {
        if VirtualProtect(at as _, 1, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return false;
        }
        (at as *mut u8).write_volatile(byte);
        VirtualProtect(at as _, 1, old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), at as _, 1);
    }
    true
}

#[cfg(not(windows))]
unsafe fn write_code(_: usize, _: u8) -> bool {
    false
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READ,
        PAGE_READWRITE,
    };

    /// Tests all three pause patches, `menu_open` (via `UIAppManager` and legacy flag), and
    /// `release_held_if_pending` (when another player joins while paused) on real executable pages.
    #[test]
    fn pause_patches_menu_detection_and_live_unpause() {
        let page = |rva: usize| rva & !0xfff;
        let size = page(UIAPP_MGR) + 0x1000;
        // SAFETY: memory of our own: reserved as a whole, the pages used are committed, freed at end.
        unsafe {
            let base = VirtualAlloc(std::ptr::null(), size, MEM_RESERVE, PAGE_READWRITE) as usize;
            assert_ne!(base, 0);
            let commit_rvas = [
                ASK,
                CALL,
                ASKED,
                OPEN,
                PAUSE_ENTER,
                UIAPP_PAUSE,
                RELEASE_TOKEN,
                GET_UIAPP_MGR,
                ENTRY_TO_APP,
                PAUSE_SCREEN_VTABLE,
                UIAPP_MGR,
            ];
            for at in commit_rvas {
                assert!(!VirtualAlloc((base + page(at)) as _, 0x1000, MEM_COMMIT, PAGE_READWRITE).is_null());
            }

            assert!(init(base).is_err(), "some other title");
            assert!(!keep_running(true), "and nothing is written to it");

            let sites: [(usize, &[u8]); 8] = [
                (ASK, &ASK_CODE),
                (CALL, &CALL_CODE),
                (NOTE, &NOTE_CODE),
                (PAUSE_ENTER, &PAUSE_ENTER_CODE),
                (UIAPP_PAUSE, &UIAPP_PAUSE_CODE),
                (RELEASE_TOKEN, &RELEASE_TOKEN_CODE),
                (GET_UIAPP_MGR, &GET_UIAPP_MGR_CODE),
                (ENTRY_TO_APP, &ENTRY_TO_APP_CODE),
            ];
            for (at, code) in sites {
                std::ptr::copy_nonoverlapping(code.as_ptr(), (base + at) as *mut u8, code.len());
            }
            ((base + PAUSE_SCREEN_VTABLE + 12 * 8) as *mut usize).write(base + PAUSE_SCREEN_ON_EXIT);
            ((base + PAUSE_SCREEN_VTABLE + 13 * 8) as *mut usize).write(base + PAUSE_SCREEN_ON_ENTER);

            let mut old = 0;
            for exec_rva in [ASK, PAUSE_ENTER, UIAPP_PAUSE] {
                assert_ne!(
                    VirtualProtect((base + page(exec_rva)) as _, 0x1000, PAGE_EXECUTE_READ, &mut old),
                    0
                );
            }

            init(base).unwrap();

            // 1) Alone (keep_running = false): ASK sets ASKED = 1, UIAPP_PAUSE & PAUSE_ENTER are original.
            let ask: extern "system" fn() = std::mem::transmute(base + ASK);
            let asked = (base + ASKED) as *mut u8;
            ask();
            assert_eq!(asked.read_volatile(), 1, "alone it pauses");
            assert_eq!(*((base + PAUSE_ENTER + PAUSE_ENTER_BRANCH) as *const u8), 0x75);
            assert_eq!(*((base + UIAPP_PAUSE) as *const u8), 0x56);

            // Build a fake UIAppManager with a PauseScreen entry and a PAUSES_GAME UIApp entry.
            #[repr(C, align(8))]
            struct FakeEntryVtable([usize; 6]);
            let entry_vt = FakeEntryVtable([0, 0, 0, 0, 0, base + ENTRY_TO_APP]);

            #[repr(C, align(8))]
            struct FakeAppEntry {
                vt: usize,
                _pad: [usize; 2],
                app: [u8; 0xD0],
            }
            let mut pause_entry = FakeAppEntry {
                vt: &entry_vt as *const _ as usize,
                _pad: [0; 2],
                app: [0; 0xD0],
            };
            // PauseScreen vtable at app + 0, state = 2 (active) at app + 0x22, token = 0x1234 at app + 0xB8, did_pause = 1 at app + 0xCC.
            (pause_entry.app.as_mut_ptr() as *mut usize).write(base + PAUSE_SCREEN_VTABLE);
            pause_entry.app[APP_STATE] = APP_STATE_ACTIVE;
            (pause_entry.app.as_mut_ptr().add(PAUSE_SCREEN_TOKEN) as *mut usize).write(0x1234);
            pause_entry.app[PAUSE_SCREEN_DID_PAUSE] = 1;

            #[repr(C, align(8))]
            struct FakeUiState([usize; 6]);
            let mut ui_state = FakeUiState([0, 0, 0, 0, 0x5678, 0]); // +0x20 = 0x5678
            let mut other_entry = FakeAppEntry {
                vt: &entry_vt as *const _ as usize,
                _pad: [0; 2],
                app: [0; 0xD0],
            };
            (other_entry.app.as_mut_ptr().add(APP_STATE_PTR) as *mut usize).write(&mut ui_state as *mut _ as usize);
            (other_entry.app.as_mut_ptr().add(APP_FLAGS) as *mut u32).write(FLAG_PAUSES_GAME);
            other_entry.app[APP_STATE] = 1; // closed

            #[repr(C, align(8))]
            struct MgrEntry {
                hash: u32,
                pad: u32,
                ptr: usize,
            }
            let entries = [
                MgrEntry { hash: 0x01C4_6AD2, pad: 0, ptr: &mut pause_entry as *mut _ as usize },
                MgrEntry { hash: 0xDEAD_BEEF, pad: 0, ptr: &mut other_entry as *mut _ as usize },
            ];
            #[repr(C, align(8))]
            struct FakeMgr {
                _pad: [u8; MGR_ENTRIES],
                entries: usize,
                count: u16,
            }
            let mgr = FakeMgr {
                _pad: [0; MGR_ENTRIES],
                entries: entries.as_ptr() as usize,
                count: entries.len() as u16,
            };
            ((base + UIAPP_MGR) as *mut usize).write(&mgr as *const _ as usize);

            // While paused alone, menu_open() is false (game handles its own controls).
            assert!(!menu_open(), "paused alone: title handles controls itself");

            // 2) Friend joins (keep_running = true): all 3 sites patched, menu_open() detects PauseScreen!
            assert!(keep_running(true));
            assert_eq!(asked.read_volatile(), 0);
            assert_eq!(*((base + PAUSE_ENTER + PAUSE_ENTER_BRANCH) as *const u8), 0xEB);
            assert_eq!(*((base + UIAPP_PAUSE) as *const u8), 0xC3);
            assert!(!keep_running(true), "idempotent");
            ask();
            assert_eq!(asked.read_volatile(), 0);
            // Calling UIAPP_PAUSE now returns immediately without touching rcx.
            let uiapp_pause: extern "C" fn(usize) = std::mem::transmute(base + UIAPP_PAUSE);
            uiapp_pause(0);
            assert!(menu_open(), "PauseScreen active -> hands_off needed");

            // Close PauseScreen -> menu_open() becomes false.
            pause_entry.app.as_mut_ptr().add(APP_STATE).write_volatile(1);
            assert!(!menu_open(), "PauseScreen closed -> controls restored");

            // Open the PAUSES_GAME UIApp -> menu_open() becomes true.
            other_entry.app.as_mut_ptr().add(APP_STATE).write_volatile(APP_STATE_ACTIVE);
            assert!(menu_open(), "PAUSES_GAME UIApp active -> hands_off needed");
            other_entry.app.as_mut_ptr().add(APP_STATE).write_volatile(1);
            assert!(!menu_open());

            // Legacy OPEN byte still works too.
            let open = (base + OPEN) as *mut u8;
            open.write_volatile(1);
            assert!(menu_open());
            open.write_volatile(0);
            assert!(!menu_open());

            // Test release_held_if_pending() by replacing RELEASE_TOKEN with a tiny stub: `mov qword ptr [rcx], 0; ret`.
            let stub: [u8; 8] = [0x48, 0xC7, 0x01, 0x00, 0x00, 0x00, 0x00, 0xC3];
            assert_ne!(
                VirtualProtect((base + page(RELEASE_TOKEN)) as _, 0x1000, PAGE_READWRITE, &mut old),
                0
            );
            std::ptr::copy_nonoverlapping(stub.as_ptr(), (base + RELEASE_TOKEN) as *mut u8, stub.len());
            assert_ne!(
                VirtualProtect((base + page(RELEASE_TOKEN)) as _, 0x1000, PAGE_EXECUTE_READ, &mut old),
                0
            );
            release_held_if_pending();
            assert_eq!(
                (pause_entry.app.as_ptr().add(PAUSE_SCREEN_TOKEN) as *const usize).read(),
                0,
                "PauseScreen token released"
            );
            assert_eq!(pause_entry.app[PAUSE_SCREEN_DID_PAUSE], 0, "did_pause cleared");
            assert_eq!(ui_state.0[4], 0, "UIApp token released");

            // 3) Friend leaves (keep_running = false): all 3 sites restored.
            assert!(keep_running(false));
            assert_eq!(*((base + PAUSE_ENTER + PAUSE_ENTER_BRANCH) as *const u8), 0x75);
            assert_eq!(*((base + UIAPP_PAUSE) as *const u8), 0x56);
            ask();
            assert_eq!(asked.read_volatile(), 1, "alone again: pauses as before");

            BASE.store(0, Ordering::Release);
            WRITES.store(1, Ordering::Release);
            RELEASE_PENDING.store(false, Ordering::Release);
            VirtualFree(base as _, 0, MEM_RELEASE);
        }
    }

    /// Against the game's own image:
    /// `REVIVED_IMAGE=<larp-image-b99f….dll> cargo test --release -p revived --lib -- --ignored expected`.
    #[test]
    #[ignore = "needs the game's image (REVIVED_IMAGE)"]
    fn pause_sites_are_where_expected() {
        let image = std::fs::read(std::env::var("REVIVED_IMAGE").expect("REVIVED_IMAGE")).unwrap();
        let u32_at = |o: usize| u32::from_le_bytes(image[o..o + 4].try_into().unwrap()) as usize;
        let u16_at = |o: usize| u16::from_le_bytes(image[o..o + 2].try_into().unwrap()) as usize;
        let pe = u32_at(0x3c);
        let sections = pe + 24 + u16_at(pe + 20);
        let read = |rva: usize, out: &mut [u8]| {
            (0..u16_at(pe + 6)).map(|i| sections + 40 * i).any(|s| {
                let (va, size, raw) = (u32_at(s + 12), u32_at(s + 16), u32_at(s + 20));
                let inside = (va..va + size).contains(&rva);
                if inside {
                    out.copy_from_slice(&image[raw + rva - va..][..out.len()]);
                }
                inside
            })
        };
        let checks: [(usize, &[u8]); 8] = [
            (ASK, &ASK_CODE),
            (CALL, &CALL_CODE),
            (NOTE, &NOTE_CODE),
            (PAUSE_ENTER, &PAUSE_ENTER_CODE),
            (UIAPP_PAUSE, &UIAPP_PAUSE_CODE),
            (RELEASE_TOKEN, &RELEASE_TOKEN_CODE),
            (GET_UIAPP_MGR, &GET_UIAPP_MGR_CODE),
            (ENTRY_TO_APP, &ENTRY_TO_APP_CODE),
        ];
        for (at, expected) in checks {
            let mut got = vec![0u8; expected.len()];
            assert!(read(at, &mut got), "rva {at:#x} outside sections");
            assert_eq!(got, expected, "bytes mismatch at {at:#x}");
        }
        let mut slot = [0u8; 8];
        assert!(read(PAUSE_SCREEN_VTABLE + 12 * 8, &mut slot));
        assert_eq!(u64::from_le_bytes(slot) as usize, mem::PREFERRED + PAUSE_SCREEN_ON_EXIT);
        assert!(read(PAUSE_SCREEN_VTABLE + 13 * 8, &mut slot));
        assert_eq!(u64::from_le_bytes(slot) as usize, mem::PREFERRED + PAUSE_SCREEN_ON_ENTER);
    }
}
