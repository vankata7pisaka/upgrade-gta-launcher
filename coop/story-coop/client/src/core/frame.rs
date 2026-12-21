//! B92: the game-thread tick, step 1: **is `look_pull` a once-per-frame function on the game thread?**
//! `REVIVED_GAME_THREAD=1` hooks its entry (A65: larp hooks it only with `LARP_MOUSE_CAMERA` =
//! direct/1/native, which the runner never sets) with a routine that only counts calls and notes the
//! calling thread. The log line every 5 s compares the rate with larp's frame rate (~30 fps on Series
//! S). Step 2 (B92): the session tick runs here by default (frame mode), see `core::tick::hook_modes`.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use windows_sys::Win32::System::Threading::GetCurrentThreadId;

use super::hook::{hook_entry, Regs};
use super::tick::{frame_step, Ticker};
use crate::game::real::RealGame;

/// Set in frame mode (the default; off with REVIVED_TICK_ON_FRAME=0): the session tick runs from the hook (B92).
static TICKER: OnceLock<(Arc<Mutex<Ticker<RealGame>>>, Instant)> = OnceLock::new();

/// Frame mode on: the hook ticks `ticker`, timing from `epoch` like revived-main.
pub fn set_ticker(ticker: Arc<Mutex<Ticker<RealGame>>>, epoch: Instant) {
    let _ = TICKER.set((ticker, epoch));
}

/// `look_pull` entry (RVA) and its prologue in build 1.0.2.1 (larp-hle `mousehook.rs`).
pub const LOOK_PULL: usize = 0x00e4_e3d0;
pub const LOOK_PULL_PROLOGUE: [u8; 8] = [0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53];

pub static CALLS: AtomicU64 = AtomicU64::new(0);
pub static THREAD: AtomicU32 = AtomicU32::new(0);
pub static OTHER_THREAD_CALLS: AtomicU64 = AtomicU64::new(0);

unsafe extern "C" fn look_entered(_: *mut Regs) {
    CALLS.fetch_add(1, Ordering::Relaxed);
    // SAFETY: plain call.
    let me = unsafe { GetCurrentThreadId() };
    if let Err(first) = THREAD.compare_exchange(0, me, Ordering::Relaxed, Ordering::Relaxed) {
        if first != me {
            OTHER_THREAD_CALLS.fetch_add(1, Ordering::Relaxed);
        }
    }
    if let Some((t, epoch)) = TICKER.get() {
        frame_step(t, epoch.elapsed().as_micros() as u64);
    }
    if crate::game::puppet::FRAME_WRITES.load(Ordering::Relaxed) {
        crate::game::puppet::on_frame();
    }
}

/// Installs the counting hook. Call as soon as the title image is mapped, before title code runs.
pub fn install(base: usize) -> Result<(), String> {
    // SAFETY: mapped title code, hooked before the title runs (we see the image within 10 ms of its
    // mapping; the title starts after larp's own setup); the prologue is checked first.
    unsafe { hook_entry(base + LOOK_PULL, &LOOK_PULL_PROLOGUE, look_entered) }
}
