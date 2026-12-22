//! Temporarily return to plain presents if FSR interpolation and the real
//! frame are both waiting behind sustained GPU memory pressure. Leave the
//! upscaler and the user's requested multiplier alone.
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Recovery {
    last: Option<Instant>,
    slow: u32,
    clean: u32,
    paused: bool,
    attempts: u32,
}

impl Recovery {
    fn step(&mut self, dt: Duration, headroom_mb: Option<u64>) -> bool {
        // A load, breakpoint or alt-tab is not a sequence of slow frames.
        if dt > Duration::from_secs(2) {
            self.slow = 0;
            self.clean = 0;
            return self.paused;
        }
        if !self.paused {
            let tight = headroom_mb.is_some_and(|room| room < 192);
            let slow = dt >= Duration::from_millis(85) || (tight && dt >= Duration::from_millis(60));
            self.slow = if slow { self.slow + 1 } else { self.slow.saturating_sub(2) };
            if self.slow >= 12 {
                self.paused = true;
                self.attempts = (self.attempts + 1).min(4);
                self.slow = 0;
                self.clean = 0;
            }
        } else {
            // Room for the AMD context, the layer's input buffers and a
            // streaming burst. After a second collapse, wait longer.
            if headroom_mb.is_some_and(|room| room < 512) || dt > Duration::from_millis(100) {
                self.clean = 0;
            } else if dt <= Duration::from_millis(46) {
                self.clean += 1;
            } else {
                self.clean = self.clean.saturating_sub(3);
            }
            if self.clean >= 240 * self.attempts {
                self.paused = false;
                self.clean = 0;
            }
        }
        self.paused
    }
}

pub(super) fn suspend(requested: bool) -> bool {
    static STATE: OnceLock<Mutex<Recovery>> = OnceLock::new();
    if !crate::cardmem::fsr_guard() {
        return false;
    }
    let mut state = STATE.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    if !requested {
        *state = Recovery::default();
        return false;
    }
    let now = Instant::now();
    let Some(last) = state.last.replace(now) else { return false };
    let dt = now.saturating_duration_since(last);
    let room = crate::cardmem::figures().map(|f| f.budget.saturating_sub(f.used) >> 20);
    let was = state.paused;
    let pause = state.step(dt, room);
    if was != pause {
        tracing::info!(pause, headroom_mb = ?room, frame_ms = dt.as_millis() as u64,
            attempts = state.attempts, "FSR interpolation recovery: changing generation at present");
    }
    pause
}

#[cfg(test)]
mod tests {
    use super::*;
    fn run(s: &mut Recovery, n: u32, ms: u64, room: u64) {
        for _ in 0..n { s.step(Duration::from_millis(ms), Some(room)); }
    }

    #[test]
    fn regular_gameplay_and_isolated_hitches_leave_generation_on() {
        let mut s = Recovery::default();
        for _ in 0..1800 {
            run(&mut s, 29, 34, 120);
            run(&mut s, 1, 330, 0);
            assert!(!s.paused);
        }
        run(&mut s, 1200, 62, 700);
        assert!(!s.paused);
    }

    #[test]
    fn sustained_stall_recovers_only_with_stable_frames_and_free_memory() {
        let mut s = Recovery::default();
        run(&mut s, 11, 327, 50);
        assert!(!s.paused);
        run(&mut s, 1, 327, 50);
        assert!(s.paused);
        run(&mut s, 1000, 33, 190);
        run(&mut s, 600, 80, 650);
        run(&mut s, 239, 35, 650);
        assert!(s.paused);
        run(&mut s, 1, 35, 650);
        assert!(!s.paused);
        run(&mut s, 12, 63, 0);
        run(&mut s, 479, 34, 600);
        assert!(s.paused);
        run(&mut s, 1, 34, 600);
        assert!(!s.paused);
    }

    #[test]
    fn severe_stall_after_paging_can_outlive_the_budget_overrun() {
        let mut s = Recovery::default();
        run(&mut s, 10, 125, 600);
        run(&mut s, 1, 3000, 600);
        run(&mut s, 2, 125, 600);
        assert!(!s.paused);
        run(&mut s, 10, 125, 600);
        assert!(s.paused);
    }
}
