//! Where the processor's time goes: `LARP_SAMPLE=<from>,<seconds>[,<per second>]`
//! looks at every running thread that many times a second (200 unless said),
//! from `<from>` seconds after the start for `<seconds>`, and prints the
//! functions the time was spent in as `module+rva`: by function alone, with
//! what it called, and by thread. (Upgrade GT(a).)
//!
//! A thread's time is its cycles (`QueryThreadCycleTime`); a look finds where
//! it is while it runs. A look that finds it in one of the system's waits
//! says nothing of where its cycles went (it ran and slept since the last
//! look) and is left out, so the time of each thread name is shared out over
//! the looks that found one of its threads running. A thread that only waits
//! is not stopped at all. Only for measurements: each look suspends the
//! running threads one after another, for a few microseconds each.

use std::collections::HashMap;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::Debug::RtlLookupFunctionEntry;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, GetCurrentThreadId, OpenThread, THREAD_GET_CONTEXT, THREAD_QUERY_INFORMATION,
    THREAD_SUSPEND_RESUME,
};

use crate::crash::locate;
use crate::stacks::{frames_of, name_of, start_of};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn QueryThreadCycleTime(thread: HANDLE, cycles: *mut u64) -> i32;
}

/// `LARP_SAMPLE`'s three numbers: from, for how long, how often.
fn parse(value: &str) -> Option<(f64, f64, f64)> {
    let mut parts = value.split(',').map(|p| p.trim().parse::<f64>().ok().filter(|v| v.is_finite()));
    let from = parts.next()??.max(0.0);
    let seconds = parts.next()??;
    let rate = match parts.next() {
        Some(rate) => rate?,
        None => 200.0,
    };
    (seconds > 0.0 && parts.next().is_none()).then_some((from, seconds, rate.clamp(1.0, 1000.0)))
}

/// Reads `LARP_SAMPLE` and, if set, starts the thread that looks.
pub fn sample_on_schedule() {
    let Ok(value) = std::env::var("LARP_SAMPLE") else { return };
    let Some((from, seconds, rate)) = parse(&value) else {
        tracing::warn!("LARP_SAMPLE: {value:?} is not <from>,<seconds>[,<per second>]; ignored");
        return;
    };
    let begun = std::thread::Builder::new().name("sampler".into()).spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs_f64(from));
        sample(seconds, rate);
    });
    if let Err(e) = begun {
        tracing::warn!("LARP_SAMPLE: no thread for it: {e}");
    }
}

struct Watched {
    handle: HANDLE,
    name: String,
    cycles: u64,
}

impl Drop for Watched {
    fn drop(&mut self) {
        // SAFETY: we opened it.
        unsafe { CloseHandle(self.handle) };
    }
}

/// The start of the function `pc` lies in, by the unwind tables; a leaf
/// without an entry there is its own 64 bytes.
fn function_at(pc: u64) -> u64 {
    let mut image = 0;
    // SAFETY: looks up the function table entry covering `pc`, if any.
    let entry = unsafe { RtlLookupFunctionEntry(pc, &mut image, null_mut()) };
    if entry.is_null() {
        return pc & !63;
    }
    // SAFETY: the entry's first field, its function's offset in the image.
    image as u64 + u64::from(unsafe { entry.cast::<u32>().read() })
}

/// This process's threads but this one, opened and added to `threads` if new;
/// those that ended are dropped.
fn refresh(threads: &mut HashMap<u32, Watched>) {
    // SAFETY: plain queries and a snapshot of the threads.
    let (me, process, snapshot) =
        unsafe { (GetCurrentThreadId(), GetCurrentProcessId(), CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0)) };
    if snapshot == INVALID_HANDLE_VALUE {
        return;
    }
    // SAFETY: zeroed is a valid THREADENTRY32; its size is set before use.
    let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
    entry.dwSize = size_of::<THREADENTRY32>() as u32;
    let mut alive = std::collections::HashSet::new();
    // SAFETY: `snapshot` is open; `entry` is sized.
    let mut more = unsafe { Thread32First(snapshot, &mut entry) } != 0;
    while more {
        let id = entry.th32ThreadID;
        if entry.th32OwnerProcessID == process && id != me {
            alive.insert(id);
        }
        // SAFETY: as above.
        more = unsafe { Thread32Next(snapshot, &mut entry) } != 0;
    }
    // SAFETY: we opened it.
    unsafe { CloseHandle(snapshot) };
    threads.retain(|id, _| alive.contains(id));
    for id in alive {
        if threads.contains_key(&id) {
            continue;
        }
        // SAFETY: opens a thread of our own process.
        let handle =
            unsafe { OpenThread(THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION, 0, id) };
        if handle.is_null() {
            continue;
        }
        let mut name = name_of(handle);
        if name.is_empty() {
            name = locate(start_of(handle));
        }
        let mut cycles = 0;
        // SAFETY: writes one count.
        unsafe { QueryThreadCycleTime(handle, &mut cycles) };
        threads.insert(id, Watched { handle, name, cycles });
    }
}

/// The system calls a thread sleeps in, by their addresses.
fn waits() -> Vec<u64> {
    let names: [(&[u8], &[&[u8]]); 2] = [
        (
            b"ntdll.dll\0",
            &[
                b"NtWaitForSingleObject\0",
                b"NtWaitForMultipleObjects\0",
                b"NtWaitForAlertByThreadId\0",
                b"NtWaitForKeyedEvent\0",
                b"NtWaitForWorkViaWorkerFactory\0",
                b"NtSignalAndWaitForSingleObject\0",
                b"NtRemoveIoCompletion\0",
                b"NtRemoveIoCompletionEx\0",
                b"NtDelayExecution\0",
            ],
        ),
        (b"win32u.dll\0", &[b"NtUserMsgWaitForMultipleObjectsEx\0", b"NtUserGetMessage\0"]),
    ];
    let mut found = Vec::new();
    for (module, names) in names {
        // SAFETY: names ending in a zero; a module already loaded, no reference taken.
        let module = unsafe { GetModuleHandleA(module.as_ptr()) };
        if module.is_null() {
            continue;
        }
        for name in names {
            // SAFETY: as above.
            if let Some(at) = unsafe { GetProcAddress(module, name.as_ptr()) } {
                found.push(at as *const () as u64);
            }
        }
    }
    found
}

/// What the looks at one thread name found.
#[derive(Default)]
struct Found {
    cycles: u64,
    /// Looks that found a thread running, and by function: at it, and it or
    /// what it called.
    looks: u64,
    functions: HashMap<u64, (u64, u64)>,
    /// Looks by the function at and the three that called it, nearest first
    /// (0: none further).
    paths: HashMap<[u64; 4], u64>,
}

/// Cycles on the processor's clock, the unit `QueryThreadCycleTime` counts in.
fn clock() -> u64 {
    // SAFETY: reads a counter.
    unsafe { std::arch::x86_64::_rdtsc() }
}

fn sample(seconds: f64, rate: f64) {
    let waits = waits();
    let mut threads: HashMap<u32, Watched> = HashMap::new();
    let mut by_thread: HashMap<String, Found> = HashMap::new();
    let mut known: HashMap<u64, u64> = HashMap::new();
    let step = std::time::Duration::from_secs_f64(1.0 / rate);
    let start = std::time::Instant::now();
    let start_clock = clock();
    let (mut looks, mut total, mut refreshed) = (0u64, 0u64, None::<std::time::Instant>);
    let mut seen: Vec<u64> = Vec::with_capacity(64);
    while start.elapsed().as_secs_f64() < seconds {
        if refreshed.is_none_or(|at| at.elapsed().as_secs() >= 2) {
            refresh(&mut threads);
            refreshed = Some(std::time::Instant::now());
        }
        std::thread::sleep(step);
        looks += 1;
        for thread in threads.values_mut() {
            let mut now = 0;
            // SAFETY: writes one count.
            if unsafe { QueryThreadCycleTime(thread.handle, &mut now) } == 0 {
                continue;
            }
            let ran = now.saturating_sub(thread.cycles);
            thread.cycles = now;
            if ran == 0 {
                continue;
            }
            total += ran;
            let found = by_thread.entry(thread.name.clone()).or_default();
            found.cycles += ran;
            // Under about ten microseconds since the last look: it woke and slept.
            if ran < 40_000 {
                continue;
            }
            let (frames, _) = frames_of(thread.handle);
            let Some(&at) = frames.first() else { continue };
            // A wait's call is two bytes of `syscall` into the first few dozen.
            if waits.iter().any(|&wait| at.wrapping_sub(wait) < 32) {
                continue;
            }
            found.looks += 1;
            seen.clear();
            let mut path = [0u64; 4];
            for (i, &pc) in frames.iter().enumerate() {
                // A return address may be the next function's first byte.
                let pc = if i == 0 { pc } else { pc - 1 };
                let function = *known.entry(pc).or_insert_with(|| function_at(pc));
                if let Some(step) = path.get_mut(i) {
                    *step = function;
                }
                if i == 0 {
                    found.functions.entry(function).or_default().0 += 1;
                }
                if !seen.contains(&function) {
                    seen.push(function);
                    found.functions.entry(function).or_default().1 += 1;
                }
            }
            *found.paths.entry(path).or_default() += 1;
        }
    }
    let elapsed = (clock() - start_clock).max(1) as f64;
    // Of one processor, in percent.
    let share = |cycles: f64| cycles * 100.0 / elapsed;
    let mut out = String::new();
    let mut line = |text: String| {
        out.push_str(&text);
        out.push('\n');
    };
    let running: u64 = by_thread.values().map(|f| f.looks).sum();
    line(format!(
        "larp: processor time over {:.0} s, {looks} looks ({running} at a running thread), {:.2} processors busy (percent of one processor)",
        start.elapsed().as_secs_f64(),
        share(total as f64) / 100.0
    ));
    let mut functions: HashMap<u64, (f64, f64)> = HashMap::new();
    for found in by_thread.values().filter(|f| f.looks > 0) {
        let each = found.cycles as f64 / found.looks as f64;
        for (&at, &(own, with)) in &found.functions {
            let sums = functions.entry(at).or_default();
            sums.0 += own as f64 * each;
            sums.1 += with as f64 * each;
        }
    }
    let mut list: Vec<(u64, (f64, f64))> = functions.into_iter().collect();
    list.sort_by(|a, b| b.1.0.total_cmp(&a.1.0));
    for &(at, (own, with)) in list.iter().take(150) {
        line(format!("  sample own {:.2} with {:.2} {}", share(own), share(with), locate(at as usize)));
    }
    list.sort_by(|a, b| b.1.1.total_cmp(&a.1.1));
    for &(at, (own, with)) in list.iter().take(300) {
        line(format!("  sample with {:.2} own {:.2} {}", share(with), share(own), locate(at as usize)));
    }
    let mut paths: HashMap<[u64; 4], f64> = HashMap::new();
    for found in by_thread.values().filter(|f| f.looks > 0) {
        let each = found.cycles as f64 / found.looks as f64;
        for (&path, &n) in &found.paths {
            *paths.entry(path).or_default() += n as f64 * each;
        }
    }
    let mut paths: Vec<_> = paths.into_iter().collect();
    paths.sort_by(|a, b| b.1.total_cmp(&a.1));
    for (path, cycles) in paths.into_iter().take(150) {
        let names: Vec<String> = path.iter().filter(|&&at| at != 0).map(|&at| locate(at as usize).to_string()).collect();
        line(format!("  sample path {:.2} {}", share(cycles), names.join(" < ")));
    }
    let mut names: Vec<_> = by_thread.into_iter().collect();
    names.sort_by_key(|(_, found)| std::cmp::Reverse(found.cycles));
    for (name, found) in names.into_iter().take(40) {
        line(format!("  sample thread {:.2} looks {} {name}", share(found.cycles as f64), found.looks));
        let each = found.cycles as f64 / found.looks.max(1) as f64;
        let mut own: Vec<_> = found.functions.into_iter().filter(|(_, (own, _))| *own > 0).collect();
        own.sort_by_key(|&(_, (own, _))| std::cmp::Reverse(own));
        for (at, (own, _)) in own.into_iter().take(12) {
            line(format!("  sample thread-own {:.2} {}", share(own as f64 * each), locate(at as usize)));
        }
    }
    eprint!("{out}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_schedule_takes_two_or_three_numbers() {
        assert_eq!(parse("240,30"), Some((240.0, 30.0, 200.0)));
        assert_eq!(parse(" 5 , 1.5 , 100"), Some((5.0, 1.5, 100.0)));
        assert_eq!(parse("5,1,100000"), Some((5.0, 1.0, 1000.0)));
        for wrong in ["", "5", "5,0", "5,-1", "a,1", "5,1,2,3", "5,1,x"] {
            assert_eq!(parse(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn the_waits_are_found() {
        // Nine of ntdll's; win32u may not be loaded in a test.
        assert!(waits().len() >= 9);
    }

    #[test]
    fn a_function_holds_its_own_addresses() {
        let at = sample_on_schedule as *const () as u64;
        // A build may put a jump to the function where its address points.
        let start = function_at(at);
        assert!(start <= at && at - start < 64);
    }
}
