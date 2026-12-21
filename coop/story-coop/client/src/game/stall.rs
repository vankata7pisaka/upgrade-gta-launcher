//! Stalled-thread sampler (A106). When the title's main thread stops (its own watchdog then aborts 30 s
//! later, at 0x2215C35), nothing in our tick can say where it is stuck: the tick has returned. This samples
//! every other thread of the process from the status thread: its real call chain, unwound with the system's
//! unwind tables, as RVAs of the game image (innermost first; `wait>` = it is blocked outside the image,
//! `|` = frames outside the image in between; identical chains are counted once, `*` = our tick's thread).
//! Read the RVAs with `tools/analysis/natdis.py near|func`.
//!
//! Nothing is allocated while a thread is suspended (it may hold the heap lock).

/// RVA range of the game image's code (1.0.2.1: .text ends below 0x6100000).
const CODE_END: usize = 0x0610_0000;

#[cfg(windows)]
mod imp {
    use super::CODE_END;

    #[repr(C)]
    struct ThreadEntry {
        size: u32,
        usage: u32,
        tid: u32,
        pid: u32,
        base_pri: i32,
        delta_pri: i32,
        flags: u32,
    }
    /// AMD64 `CONTEXT`: 0x4D0 bytes, 16-byte aligned. ContextFlags at 0x30, Rsp at 0x98, Rip at 0xF8.
    #[repr(C, align(16))]
    struct Context([u8; 0x4D0]);

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcessId() -> u32;
        fn GetCurrentThreadId() -> u32;
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> isize;
        fn Thread32First(snap: isize, entry: *mut ThreadEntry) -> i32;
        fn Thread32Next(snap: isize, entry: *mut ThreadEntry) -> i32;
        fn OpenThread(access: u32, inherit: i32, tid: u32) -> isize;
        fn SuspendThread(thread: isize) -> u32;
        fn ResumeThread(thread: isize) -> u32;
        fn GetThreadContext(thread: isize, context: *mut Context) -> i32;
        fn CloseHandle(handle: isize) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn RtlLookupFunctionEntry(pc: u64, image_base: *mut u64, history: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
        fn RtlVirtualUnwind(
            handler_type: u32,
            image_base: u64,
            pc: u64,
            entry: *mut core::ffi::c_void,
            context: *mut Context,
            handler_data: *mut *mut core::ffi::c_void,
            establisher: *mut u64,
            pointers: *mut core::ffi::c_void,
        ) -> *mut core::ffi::c_void;
    }

    const MAX_THREADS: usize = 128;
    const MAX_FRAMES: usize = 40;

    fn rd64(c: &Context, off: usize) -> u64 {
        u64::from_le_bytes(c.0[off..off + 8].try_into().unwrap_or([0; 8]))
    }
    fn wr64(c: &mut Context, off: usize, v: u64) {
        c.0[off..off + 8].copy_from_slice(&v.to_le_bytes());
    }

    pub fn sample(base: usize, mark_tid: u32) -> String {
        let mut tids = [0u32; MAX_THREADS];
        let mut n = 0;
        // SAFETY: plain Win32 calls with our own buffers.
        unsafe {
            let snap = CreateToolhelp32Snapshot(4, 0);
            if snap == -1 || snap == 0 {
                return "no thread snapshot".into();
            }
            let (pid, me) = (GetCurrentProcessId(), GetCurrentThreadId());
            let mut e = ThreadEntry { size: 28, usage: 0, tid: 0, pid: 0, base_pri: 0, delta_pri: 0, flags: 0 };
            if Thread32First(snap, &mut e) != 0 {
                loop {
                    if e.pid == pid && e.tid != me && n < MAX_THREADS {
                        tids[n] = e.tid;
                        n += 1;
                    }
                    e.size = 28;
                    if Thread32Next(snap, &mut e) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snap);
        }
        let in_code = |a: u64| (a as usize) >= base + 0x1000 && (a as usize) < base + CODE_END;
        // Each thread's real call chain (unwound with the system's unwind tables while it is suspended).
        let mut stacks: Vec<(Vec<u64>, bool)> = Vec::with_capacity(n);
        for &tid in &tids[..n] {
            let mut frames = [0u64; MAX_FRAMES];
            let mut count = 0usize;
            // SAFETY: the thread is suspended only between SuspendThread and ResumeThread, and nothing in
            // between allocates or takes a lock of ours; the stack reads go through the checked reader.
            unsafe {
                let h = OpenThread(0x4A, 0, tid);
                if h == 0 {
                    continue;
                }
                if SuspendThread(h) != u32::MAX {
                    let mut c = Context([0; 0x4D0]);
                    c.0[0x30..0x34].copy_from_slice(&0x0010_000Bu32.to_le_bytes());
                    if GetThreadContext(h, &mut c) != 0 {
                        while count < MAX_FRAMES {
                            let rip = rd64(&c, 0xF8);
                            if rip < 0x1_0000 {
                                break;
                            }
                            frames[count] = rip;
                            count += 1;
                            let mut image = 0u64;
                            let entry = RtlLookupFunctionEntry(rip, &mut image, core::ptr::null_mut());
                            if entry.is_null() {
                                // A leaf: the return address is at the top of the stack.
                                let rsp = rd64(&c, 0x98) as usize;
                                let mut ret = [0u8; 8];
                                if !crate::game::mem::read_into(rsp, &mut ret) {
                                    break;
                                }
                                wr64(&mut c, 0xF8, u64::from_le_bytes(ret));
                                wr64(&mut c, 0x98, rsp as u64 + 8);
                            } else {
                                let mut data = core::ptr::null_mut();
                                let mut frame = 0u64;
                                RtlVirtualUnwind(0, image, rip, entry, &mut c, &mut data, &mut frame, core::ptr::null_mut());
                            }
                        }
                    }
                    ResumeThread(h);
                }
                CloseHandle(h);
            }
            if count > 0 {
                stacks.push((frames[..count].to_vec(), tid == mark_tid));
            }
        }
        // Same chain on several threads (idle workers): one entry with a count.
        let mut seen: Vec<(String, usize, bool)> = Vec::new();
        let mut outside = 0;
        for (frames, home) in &stacks {
            if !frames.iter().any(|a| in_code(*a)) {
                outside += 1;
                continue;
            }
            let mut text = String::new();
            let mut gap = false;
            for a in frames {
                if in_code(*a) {
                    if !text.is_empty() {
                        text.push(if gap { '|' } else { ',' });
                    }
                    text.push_str(&format!("{:x}", *a as usize - base));
                    gap = false;
                } else {
                    gap = true;
                }
            }
            if frames.first().is_some_and(|a| !in_code(*a)) {
                text.insert_str(0, "wait>");
            }
            match seen.iter_mut().find(|(t, _, _)| *t == text) {
                Some(s) => {
                    s.1 += 1;
                    s.2 |= *home;
                }
                None => seen.push((text, 1, *home)),
            }
        }
        let mut out = format!("threads={n} no_game_frames={outside}");
        for (text, count, home) in seen {
            out.push_str(&format!(" {count}x{}[{text}]", if home { "*" } else { "" }));
        }
        out
    }
}

/// One line: every thread that is in the game's code or has game return addresses on its stack.
/// `mark_tid` (the thread our tick first ran on) is starred.
pub fn sample(mark_tid: u32) -> String {
    #[cfg(windows)]
    {
        imp::sample(viper_rt::link::game_addr(0), mark_tid)
    }
    #[cfg(not(windows))]
    {
        let _ = (mark_tid, CODE_END);
        String::new()
    }
}
