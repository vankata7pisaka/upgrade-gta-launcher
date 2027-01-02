//! Vodka Continued has switches of its own on keys that open menus here: F5 (driving with the on-foot keys, which leaves
//! a car standing) and F8 (camera auto-centre). It takes them from the window's `WM_KEYDOWN` and ignores a held key's
//! repeats, so a press is passed on marked as a repeat. The menus read the keyboard itself and still see it.

use std::sync::atomic::{AtomicIsize, Ordering};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, DefWindowProcW, GetForegroundWindow, SetWindowLongPtrW, GWLP_WNDPROC, WM_KEYDOWN,
};

const REPEAT: LPARAM = 1 << 30;
static NEXT: AtomicIsize = AtomicIsize::new(0);

fn passed_on(msg: u32, key: WPARAM, l: LPARAM) -> LPARAM {
    if msg == WM_KEYDOWN && matches!(key, 0x74 | 0x77) { l | REPEAT } else { l }
}

unsafe extern "system" fn filter(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let l = passed_on(msg, w, l);
    match NEXT.load(Ordering::Acquire) {
        // SAFETY: a message in the instant before the old procedure is stored.
        0 => unsafe { DefWindowProcW(h, msg, w, l) },
        // SAFETY: the procedure this window had before ours.
        next => unsafe { CallWindowProcW(std::mem::transmute(next), h, msg, w, l) },
    }
}

/// True in the one runner that has these switches.
pub fn needed() -> bool {
    std::env::current_exe().is_ok_and(|p| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("vodka-continued.exe")))
}

/// Once, while the game's window is in front.
pub fn install() -> Result<(), std::io::Error> {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW;
    // SAFETY: the foreground window, which the caller checked is this process's; our procedure stays loaded with the game.
    unsafe {
        let window = GetForegroundWindow();
        NEXT.store(GetWindowLongPtrW(window, GWLP_WNDPROC), Ordering::Release);
        if NEXT.load(Ordering::Acquire) == 0 || SetWindowLongPtrW(window, GWLP_WNDPROC, filter as *const () as isize) == 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_f5_and_f8_presses_change() {
        assert_eq!(passed_on(WM_KEYDOWN, 0x74, 1), 1 | REPEAT);
        assert_eq!(passed_on(WM_KEYDOWN, 0x77, 1), 1 | REPEAT);
        assert_eq!(passed_on(WM_KEYDOWN, 0x57, 1), 1);
        assert_eq!(passed_on(WM_KEYDOWN + 1, 0x74, 1), 1);
    }
}
