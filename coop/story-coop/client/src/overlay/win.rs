//! The overlay window (A67 v0): see `super` for why a window. GDI only, ~30 fps, its own thread.
//!
//! - **Owned by larp's window**: always just above it, hidden with it, and not a candidate for
//!   `Process.MainWindowHandle` (the runner focuses and screenshots larp through that).
//! - **Click-through, never active**: `WS_EX_TRANSPARENT | WS_EX_NOACTIVATE`, `HTTRANSPARENT`, so
//!   input and focus stay with the game.
//! - **See-through**: black is the colour key; text gets a near-black shadow, which stays visible.
//! - Shown only while a window of this process is in front (alt-tab hides it).

use std::ffi::c_void;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use windows_sys::Win32::Foundation::{BOOL, COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, TRUE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, ClientToScreen, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreateSolidBrush, DeleteDC, DeleteObject,
    DrawTextW, FillRect, GetDC, GetStockObject, Polygon, ReleaseDC, SelectObject, SetBkMode, SetTextColor, ANTIALIASED_QUALITY,
    BLACK_BRUSH, DEFAULT_CHARSET, DT_CENTER, DT_LEFT, DT_NOCLIP, DT_SINGLELINE, DT_TOP, FW_BOLD, FW_NORMAL, HBITMAP, HDC, HFONT,
    NULL_PEN, OUT_DEFAULT_PRECIS, SRCCOPY, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, EnumWindows, GetClassNameW, GetClientRect, GetForegroundWindow, GetWindow,
    GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, PeekMessageW, RegisterClassExW, SetLayeredWindowAttributes,
    SetWindowPos, ShowWindow, TranslateMessage, GW_OWNER, HTTRANSPARENT, LWA_COLORKEY, MSG, PM_REMOVE, SWP_NOACTIVATE,
    SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, WM_NCHITTEST, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TRANSPARENT, WS_POPUP,
};

use super::{layout, Edge, Frame, Item};

const CLASS: &str = "ReVIvedOverlay";
const FRAME_MS: u64 = 33;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

const KEY: COLORREF = rgb(0, 0, 0);
const SHADOW: COLORREF = rgb(14, 14, 14);
const NAME: COLORREF = rgb(255, 255, 255);
const NAME_FADED: COLORREF = rgb(170, 170, 170);
const DIST: COLORREF = rgb(120, 220, 255);
const HUD: COLORREF = rgb(230, 230, 230);
const MARK: COLORREF = rgb(255, 200, 40);

unsafe extern "system" fn wndproc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_NCHITTEST {
        return HTTRANSPARENT as LRESULT;
    }
    // SAFETY: the default handler for our own window.
    unsafe { DefWindowProcW(h, msg, w, l) }
}

struct Find {
    pid: u32,
    best: HWND,
    area: i64,
}

unsafe extern "system" fn enum_cb(h: HWND, l: LPARAM) -> BOOL {
    // SAFETY: `l` is the `Find` passed to EnumWindows below.
    let f = unsafe { &mut *(l as *mut Find) };
    let mut pid = 0;
    // SAFETY: a window handle from EnumWindows.
    unsafe { GetWindowThreadProcessId(h, &mut pid) };
    // SAFETY: as above.
    if pid != f.pid || unsafe { IsWindowVisible(h) } == 0 || !unsafe { GetWindow(h, GW_OWNER) }.is_null() {
        return TRUE;
    }
    let mut cls = [0u16; 64];
    // SAFETY: our buffer.
    let n = unsafe { GetClassNameW(h, cls.as_mut_ptr(), cls.len() as i32) } as usize;
    if String::from_utf16_lossy(&cls[..n]) == CLASS {
        return TRUE;
    }
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    // SAFETY: as above.
    unsafe { GetClientRect(h, &mut r) };
    let area = (r.right - r.left) as i64 * (r.bottom - r.top) as i64;
    if area > f.area {
        f.area = area;
        f.best = h;
    }
    TRUE
}

/// larp's game window: the largest visible unowned top-level window of this process.
fn larp_window() -> Option<HWND> {
    // SAFETY: plain call.
    let mut f = Find { pid: unsafe { GetCurrentProcessId() }, best: std::ptr::null_mut(), area: 0 };
    // SAFETY: the callback only touches `f` for the duration of the call.
    unsafe { EnumWindows(Some(enum_cb), &mut f as *mut Find as LPARAM) };
    (!f.best.is_null() && f.area >= 320 * 180).then_some(f.best)
}

fn font(height: i32, weight: i32) -> HFONT {
    let face = wide("Segoe UI");
    // SAFETY: plain call with a NUL-terminated face name.
    unsafe {
        CreateFontW(
            -height,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            0,
            ANTIALIASED_QUALITY as u32,
            0,
            face.as_ptr(),
        )
    }
}

struct Painter {
    dc: HDC,
    bmp: HBITMAP,
    old: *mut c_void,
    w: i32,
    h: i32,
    big: HFONT,
    small: HFONT,
}

impl Painter {
    fn text(&self, s: &str, x: i32, y: i32, color: COLORREF, f: HFONT, centred: bool) {
        let w: Vec<u16> = s.encode_utf16().collect();
        let fmt = DT_SINGLELINE | DT_NOCLIP | DT_TOP | if centred { DT_CENTER } else { DT_LEFT };
        let (l, r) = if centred { (x - 400, x + 400) } else { (x, x + 2000) };
        // SAFETY: our memory DC and our font; DrawTextW reads `w` for its length.
        unsafe {
            SelectObject(self.dc, f);
            for (dx, dy, c) in [(1, 1, SHADOW), (-1, 1, SHADOW), (1, -1, SHADOW), (-1, -1, SHADOW), (0, 0, color)] {
                SetTextColor(self.dc, c);
                let mut rc = RECT { left: l + dx, top: y + dy, right: r + dx, bottom: y + dy + 100 };
                DrawTextW(self.dc, w.as_ptr(), w.len() as i32, &mut rc, fmt);
            }
        }
    }

    fn triangle(&self, pts: [(f32, f32); 3], color: COLORREF) {
        let p = pts.map(|(x, y)| POINT { x: x as i32, y: y as i32 });
        // SAFETY: our memory DC; brush created and deleted here.
        unsafe {
            let b = CreateSolidBrush(color);
            let ob = SelectObject(self.dc, b);
            let op = SelectObject(self.dc, GetStockObject(NULL_PEN));
            Polygon(self.dc, p.as_ptr(), 3);
            SelectObject(self.dc, op);
            SelectObject(self.dc, ob);
            DeleteObject(b);
        }
    }

    fn paint(&self, frame: &Frame) {
        let rc = RECT { left: 0, top: 0, right: self.w, bottom: self.h };
        // SAFETY: our memory DC.
        unsafe {
            FillRect(self.dc, &rc, GetStockObject(BLACK_BRUSH));
            SetBkMode(self.dc, TRANSPARENT as i32);
        }
        let pic = super::picture(self.w as f32, self.h as f32);
        if !frame.hud.is_empty() {
            self.text(&frame.hud, pic.x as i32 + 12, pic.y as i32 + 8, HUD, self.small, false);
        }
        for item in layout(frame, self.w as f32, self.h as f32) {
            match item {
                Item::Tag { x, y, name, dist, faded } => {
                    self.triangle([(x - 7.0, y - 10.0), (x + 7.0, y - 10.0), (x, y)], MARK);
                    self.text(&name, x as i32, y as i32 - 52, if faded { NAME_FADED } else { NAME }, self.big, true);
                    self.text(&dist, x as i32, y as i32 - 30, DIST, self.small, true);
                }
                Item::Arrow { x, y, edge, label } => {
                    let s = 12.0;
                    let (tri, tx, ty, centred) = match edge {
                        Edge::Left => ([(x - s, y), (x, y - s), (x, y + s)], x + 8.0, y - 10.0, false),
                        Edge::Right => ([(x + s, y), (x, y - s), (x, y + s)], x - 8.0 - 9.0 * label.len() as f32, y - 10.0, false),
                        Edge::Top => ([(x, y - s), (x - s, y), (x + s, y)], x, y + 6.0, true),
                        Edge::Bottom => ([(x, y + s), (x - s, y), (x + s, y)], x, y - 30.0, true),
                    };
                    self.triangle(tri, MARK);
                    self.text(&label, tx as i32, ty as i32, NAME, self.small, centred);
                }
            }
        }
    }
}

/// Starts the overlay thread. It finds larp's window on its own (retrying), so it can start early.
pub fn start(frame: Arc<Mutex<Frame>>, log: impl Fn(String) + Send + 'static) {
    let spawned = std::thread::Builder::new().name("revived-overlay".into()).spawn(move || run(frame, log));
    if spawned.is_err() {
        // Nothing to draw with; the rest of ReVIved carries on.
    }
}

fn run(frame: Arc<Mutex<Frame>>, log: impl Fn(String)) {
    // SAFETY: plain calls; the class lives for the process.
    let inst = unsafe { GetModuleHandleW(std::ptr::null()) };
    let class = wide(CLASS);
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(wndproc),
        hInstance: inst,
        lpszClassName: class.as_ptr(),
        ..unsafe { std::mem::zeroed() }
    };
    // SAFETY: a filled-in class.
    if unsafe { RegisterClassExW(&wc) } == 0 {
        log("overlay: RegisterClassExW failed; no overlay".into());
        return;
    }
    let owner = loop {
        if let Some(h) = larp_window() {
            break h;
        }
        std::thread::sleep(Duration::from_millis(500));
    };
    let title = wide("ReVIved overlay");
    // SAFETY: our class; owned by larp's window.
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            0,
            0,
            16,
            16,
            owner,
            std::ptr::null_mut(),
            inst,
            std::ptr::null(),
        )
    };
    if hwnd.is_null() {
        log("overlay: CreateWindowExW failed; no overlay".into());
        return;
    }
    // SAFETY: our window.
    unsafe { SetLayeredWindowAttributes(hwnd, KEY, 0, LWA_COLORKEY) };
    log(format!("overlay: window over larp's window {owner:p} (owned, click-through)"));

    // SAFETY: our window's DC for the thread's lifetime.
    let screen_dc = unsafe { GetDC(hwnd) };
    let mut p = Painter {
        // SAFETY: plain calls.
        dc: unsafe { CreateCompatibleDC(screen_dc) },
        bmp: std::ptr::null_mut(),
        old: std::ptr::null_mut(),
        w: 0,
        h: 0,
        big: font(22, FW_BOLD as i32),
        small: font(17, FW_NORMAL as i32),
    };
    let mut shown = false;
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    loop {
        // SAFETY: our thread's message queue.
        while unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
            // SAFETY: a message we just took.
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        // SAFETY: plain calls on window handles.
        if unsafe { IsWindow(owner) } == 0 {
            log("overlay: larp's window is gone".into());
            break;
        }
        let fg = unsafe { GetForegroundWindow() };
        let mut fg_pid = 0;
        // SAFETY: plain call.
        unsafe { GetWindowThreadProcessId(fg, &mut fg_pid) };
        let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        let mut tl = POINT { x: 0, y: 0 };
        // SAFETY: plain calls.
        let visible = unsafe {
            GetClientRect(owner, &mut rc);
            ClientToScreen(owner, &mut tl);
            fg_pid == GetCurrentProcessId() && IsIconic(owner) == 0 && IsWindowVisible(owner) != 0
        };
        let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
        if !visible || w < 64 || h < 64 {
            if shown {
                // SAFETY: our window.
                unsafe { ShowWindow(hwnd, SW_HIDE) };
                shown = false;
            }
            std::thread::sleep(Duration::from_millis(100));
            continue;
        }
        if (w, h) != (p.w, p.h) {
            // SAFETY: our DCs and bitmaps.
            unsafe {
                if !p.bmp.is_null() {
                    SelectObject(p.dc, p.old);
                    DeleteObject(p.bmp);
                }
                p.bmp = CreateCompatibleBitmap(screen_dc, w, h);
                p.old = SelectObject(p.dc, p.bmp);
            }
            p.w = w;
            p.h = h;
        }
        let f = frame.lock().map(|f| f.clone()).unwrap_or_default();
        p.paint(&f);
        // SAFETY: our window and DCs.
        unsafe {
            SetWindowPos(hwnd, std::ptr::null_mut(), tl.x, tl.y, w, h, SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW);
            BitBlt(screen_dc, 0, 0, w, h, p.dc, 0, 0, SRCCOPY);
        }
        shown = true;
        std::thread::sleep(Duration::from_millis(FRAME_MS));
    }
    // SAFETY: our objects.
    unsafe {
        ReleaseDC(hwnd, screen_dc);
        DeleteDC(p.dc);
    }
}
