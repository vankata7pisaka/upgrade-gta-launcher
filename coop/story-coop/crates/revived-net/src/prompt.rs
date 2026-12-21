//! What keeps a packet from waiting on this PC: the threads that pass it on look often, and are run when they want to.

use std::time::Duration;

/// How long such a thread sleeps between two looks. Windows wakes a thread that asks for 1 ms after 2, one that asks for
/// this after half of one, and a packet waits for five such threads on its way from one game to the other.
pub const NAP: Duration = Duration::from_micros(500);

/// The calling thread is run ahead of the game's own. With every core busy (shaders being made, a district being loaded)
/// a nap of 1 ms took 10 to 95 ms at the usual priority, and 2 ms with this. Only for threads that do next to nothing.
pub fn run_promptly() {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentThread() -> isize;
            fn SetThreadPriority(thread: isize, priority: i32) -> i32;
        }
        const ABOVE_NORMAL: i32 = 1;
        // SAFETY: the calling thread's own pseudo handle, and a number. Refused, it stays as it was.
        unsafe { SetThreadPriority(GetCurrentThread(), ABOVE_NORMAL) };
    }
}
