//! Mods that look for gamepads ask every input device who it is
//! (`HidD_GetAttributes`), over and over. Most answer from the driver in
//! microseconds; some put themselves to sleep and take long to wake: the
//! RGB controller of MSI boards (`1462:7c56`, "MYSTIC LIGHT") takes 57 to
//! 62 ms. GrandTheftMenu asks all of them every 3 seconds on a thread the
//! title waits for, so the whole game stood still for that long each time.
//!
//! What a device answers (vendor, product, version) does not change while
//! it is connected, so an answer that took [`SLOW`] or longer is kept and
//! given again. Quick devices are asked every time, as before. Only the
//! mods' own calls are changed: the `HidD_GetAttributes` entry in the import
//! table of each module that lies in a mods folder. `LARP_MOD_HID_CACHE=0`
//! leaves them alone.

use std::path::{Path, PathBuf};
use std::time::Duration;

/// A device that takes this long is not asked again.
const SLOW: Duration = Duration::from_millis(2);

/// Vendor, product and version, as `HIDD_ATTRIBUTES` holds them.
type Answer = [u16; 3];

/// The slow devices' answers by the device's name in the kernel
/// (`\Device\0000006c`): a number of its own for each connected device, not
/// used again when one goes and another comes.
#[derive(Default)]
struct Kept(Vec<(Vec<u16>, Answer)>);

impl Kept {
    fn get(&self, name: &[u16]) -> Option<Answer> {
        self.0.iter().find(|(n, _)| n == name).map(|(_, a)| *a)
    }

    /// Keeps `answer` if it took long; whether it was new.
    fn put(&mut self, name: &[u16], answer: Answer, took: Duration) -> bool {
        if took < SLOW || name.is_empty() || self.get(name).is_some() {
            return false;
        }
        self.0.push((name.to_vec(), answer));
        true
    }
}

/// Whether the module at `path` is a mod: anywhere below one of `folders`.
fn is_mod(path: &Path, folders: &[PathBuf]) -> bool {
    let lower = |p: &Path| p.to_string_lossy().to_ascii_lowercase().replace('/', "\\");
    let path = lower(path);
    folders.iter().any(|f| {
        let folder = lower(f);
        let folder = folder.trim_end_matches('\\');
        !folder.is_empty() && path.strip_prefix(folder).is_some_and(|rest| rest.starts_with('\\'))
    })
}

/// Watches for mods that ask for input devices and gives them the kept
/// answers. Plugin hosts load their plugins on their own time, so new
/// modules are looked for during the first minutes.
#[cfg(windows)]
pub fn start(folders: Vec<PathBuf>) {
    if std::env::var("LARP_MOD_HID_CACHE").is_ok_and(|v| v.trim() == "0") {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("larp-mod-hid".into())
        .spawn(move || imp::watch(&folders));
}

#[cfg(not(windows))]
pub fn start(_folders: Vec<PathBuf>) {}

#[cfg(windows)]
mod imp {
    use std::collections::HashSet;
    use std::ffi::{CStr, OsString, c_void};
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Mutex, PoisonError};
    use std::time::{Duration, Instant};

    use super::{Answer, Kept, is_mod};

    const LOOK_EVERY: Duration = Duration::from_millis(500);
    const LOOK_FOR: Duration = Duration::from_secs(300);

    /// `HIDD_ATTRIBUTES`.
    #[repr(C)]
    struct Attributes {
        size: u32,
        answer: Answer,
    }
    type Ask = unsafe extern "system" fn(*mut c_void, *mut Attributes) -> u8;

    /// The system's own function, set before the first entry is changed.
    static ASK: AtomicUsize = AtomicUsize::new(0);
    static KEPT: Mutex<Kept> = Mutex::new(Kept(Vec::new()));

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn K32EnumProcessModules(process: *mut c_void, modules: *mut usize, bytes: u32, needed: *mut u32) -> i32;
        fn GetModuleFileNameW(module: usize, name: *mut u16, len: u32) -> u32;
        fn VirtualProtect(at: *mut c_void, len: usize, new: u32, old: *mut u32) -> i32;
        fn GetLastError() -> u32;
        fn SetLastError(error: u32);
    }
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtQueryObject(handle: *mut c_void, class: u32, out: *mut c_void, len: u32, needed: *mut u32) -> i32;
    }

    /// The device's name in the kernel; empty if it cannot be read.
    fn name_of(device: *mut c_void) -> Vec<u16> {
        /// `ObjectNameInformation`: a `UNICODE_STRING`, then its text.
        const NAME: u32 = 1;
        let mut buffer = [0u64; 64];
        let mut needed = 0;
        // SAFETY: a handle the caller holds and a buffer of the size given.
        let status = unsafe {
            NtQueryObject(device, NAME, buffer.as_mut_ptr().cast(), size_of_val(&buffer) as u32, &mut needed)
        };
        if status != 0 {
            return Vec::new();
        }
        let bytes = (buffer[0] & 0xffff) as usize;
        let text = buffer[1] as *const u16;
        if text.is_null() || bytes > size_of_val(&buffer) - 16 {
            return Vec::new();
        }
        // SAFETY: the call wrote `bytes` of text into our buffer and points at it.
        unsafe { std::slice::from_raw_parts(text, bytes / 2) }.to_vec()
    }

    unsafe extern "system" fn ask(device: *mut c_void, out: *mut Attributes) -> u8 {
        let kept = || KEPT.lock().unwrap_or_else(PoisonError::into_inner);
        // SAFETY: stored by `patch` from an import entry of this function.
        let system: Ask = unsafe { std::mem::transmute(ASK.load(Ordering::Acquire)) };
        let name = name_of(device);
        if !out.is_null()
            && !name.is_empty()
            && let Some(answer) = kept().get(&name)
        {
            // SAFETY: the caller's structure, as the system's function fills it.
            unsafe { (*out).answer = answer };
            return 1;
        }
        let at = Instant::now();
        // SAFETY: the caller's own arguments.
        let ok = unsafe { system(device, out) };
        // SAFETY: plain query, put back below: the caller may ask for it.
        let error = unsafe { GetLastError() };
        if ok != 0 && !out.is_null() {
            let took = at.elapsed();
            // SAFETY: filled by the call that succeeded.
            let answer = unsafe { (*out).answer };
            if kept().put(&name, answer, took) {
                tracing::info!(
                    device = %format_args!("{:04x}:{:04x}", answer[0], answer[1]),
                    ms = took.as_secs_f32() * 1000.0,
                    "mods: a slow input device, its answer is kept and it is not asked again"
                );
            }
        }
        // SAFETY: as above.
        unsafe { SetLastError(error) };
        ok
    }

    /// The import entries of `function` from `dll` in the module at `base`.
    ///
    /// # Safety
    /// `base` is a module loaded in this process.
    pub(super) unsafe fn entries(base: usize, dll: &str, function: &str) -> Vec<*mut usize> {
        // SAFETY: the loader has checked the headers and tables of a loaded module.
        unsafe {
            let u32_at = |rva: usize| ((base + rva) as *const u32).read_unaligned();
            let mut found = Vec::new();
            let pe = u32_at(0x3c) as usize;
            let mut import = u32_at(pe + 0x18 + 0x78) as usize;
            if import == 0 {
                return found;
            }
            while u32_at(import + 12) != 0 {
                let (names, slots) = (u32_at(import) as usize, u32_at(import + 16) as usize);
                let from = CStr::from_ptr((base + u32_at(import + 12) as usize) as *const _);
                if names != 0 && from.to_bytes().eq_ignore_ascii_case(dll.as_bytes()) {
                    for i in 0.. {
                        let name = ((base + names + i * 8) as *const u64).read_unaligned();
                        if name == 0 {
                            break;
                        }
                        // The top bit marks an import by number.
                        if name >> 63 == 0
                            && CStr::from_ptr((base + name as usize + 2) as *const _).to_bytes() == function.as_bytes()
                        {
                            found.push((base + slots + i * 8) as *mut usize);
                        }
                    }
                }
                import += 20;
            }
            found
        }
    }

    /// Puts [`ask`] into the entry; whether it could.
    fn patch(entry: *mut usize) -> bool {
        const READ_WRITE: u32 = 4;
        let mut old = 0;
        // SAFETY: an aligned entry of a loaded module's import table; written
        // whole, so a thread calling through it sees one function or the other.
        unsafe {
            if VirtualProtect(entry.cast(), 8, READ_WRITE, &mut old) == 0 {
                return false;
            }
            let slot = AtomicUsize::from_ptr(entry);
            let system = slot.load(Ordering::Acquire);
            if system != ask as *const () as usize {
                let _ = ASK.compare_exchange(0, system, Ordering::AcqRel, Ordering::Acquire);
                slot.store(ask as *const () as usize, Ordering::Release);
            }
            VirtualProtect(entry.cast(), 8, old, &mut old);
        }
        true
    }

    fn modules() -> Vec<usize> {
        let mut list = vec![0usize; 2048];
        let mut needed = 0;
        // SAFETY: a buffer of the size given.
        let ok = unsafe {
            K32EnumProcessModules(GetCurrentProcess(), list.as_mut_ptr(), (list.len() * 8) as u32, &mut needed)
        };
        list.truncate(if ok != 0 { needed as usize / 8 } else { 0 });
        list
    }

    fn path_of(module: usize) -> PathBuf {
        let mut name = [0u16; 1024];
        // SAFETY: a buffer of the size given.
        let len = unsafe { GetModuleFileNameW(module, name.as_mut_ptr(), name.len() as u32) } as usize;
        OsString::from_wide(&name[..len.min(name.len())]).into()
    }

    pub(super) fn watch(folders: &[PathBuf]) {
        let started = Instant::now();
        let mut seen = HashSet::new();
        while started.elapsed() < LOOK_FOR {
            for module in modules() {
                if !seen.insert(module) {
                    continue;
                }
                let path = path_of(module);
                if !is_mod(&path, folders) {
                    continue;
                }
                // SAFETY: mods stay loaded for the process (`mods::load_library`).
                for entry in unsafe { entries(module, "hid.dll", "HidD_GetAttributes") } {
                    let ok = patch(entry);
                    tracing::info!(path = %path.display(), ok, "mods: slow input devices are asked once (LARP_MOD_HID_CACHE=0 turns it off)");
                }
            }
            std::thread::sleep(LOOK_EVERY);
        }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn finds_this_programs_own_import() {
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn GetModuleHandleW(name: *const u16) -> usize;
            }
            // SAFETY: this program's own module, which imports the function it calls here.
            let own = unsafe { GetModuleHandleW(std::ptr::null()) };
            // SAFETY: a loaded module.
            let found = unsafe { super::entries(own, "Kernel32.DLL", "GetModuleHandleW") };
            assert!(!found.is_empty());
            for entry in found {
                // SAFETY: the entry just found, filled by the loader.
                assert_ne!(unsafe { *entry }, 0);
            }
            // SAFETY: as above.
            assert!(unsafe { super::entries(own, "hid.dll", "GetModuleHandleW") }.is_empty());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAME: [u16; 3] = [1, 2, 3];
    const LIGHTS: Answer = [0x1462, 0x7c56, 1];

    #[test]
    fn only_slow_answers_are_kept() {
        let mut kept = Kept::default();
        assert!(!kept.put(&NAME, LIGHTS, Duration::from_micros(60)));
        assert_eq!(kept.get(&NAME), None);
        assert!(kept.put(&NAME, LIGHTS, Duration::from_millis(57)));
        assert_eq!(kept.get(&NAME), Some(LIGHTS));
        assert_eq!(kept.get(&NAME[..2]), None);
        assert!(!kept.put(&NAME, LIGHTS, Duration::from_millis(57)));
    }

    #[test]
    fn a_device_without_a_name_is_not_kept() {
        let mut kept = Kept::default();
        assert!(!kept.put(&[], LIGHTS, Duration::from_millis(57)));
        assert_eq!(kept.get(&[]), None);
    }

    #[test]
    fn mods_are_what_lies_in_their_folders() {
        let folders = [PathBuf::from(r"E:\Game\mods")];
        assert!(is_mod(Path::new(r"e:\game\Mods\GTM\plugins\GTM_PC.asi"), &folders));
        assert!(is_mod(Path::new(r"E:\Game\mods\a.dll"), &folders));
        assert!(!is_mod(Path::new(r"E:\Game\mods2\a.dll"), &folders));
        assert!(!is_mod(Path::new(r"C:\Windows\System32\hid.dll"), &folders));
    }
}
