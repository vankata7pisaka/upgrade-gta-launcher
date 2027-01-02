//! Playing alone with the F8 menu: `story-coop-solo.txt` beside the DLL, for a game started without our launcher.
//!
//! The menu's swap goes through the server, so the mod starts one itself. Each line is `KEY = value`: a `REVIVED_*`
//! setting, or `SERVER_EXE` / `SERVER_DIR` (the folder of `server.toml` and the shared save). `{mods}` is the DLL's folder.
//! Without the file, or when `REVIVED_SERVER` is set already (our launcher, a friend's game), nothing here happens.

use std::path::{Path, PathBuf};

pub const FILE: &str = "story-coop-solo.txt";

#[derive(Debug, Default, PartialEq)]
pub struct Solo {
    pub env: Vec<(String, String)>,
    pub exe: Option<PathBuf>,
    pub dir: Option<PathBuf>,
}

pub fn parse(text: &str, mods: &Path) -> Solo {
    let mut s = Solo::default();
    for line in text.trim_start_matches('\u{feff}').lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let (k, v) = (k.trim(), v.trim().replace("{mods}", &mods.display().to_string()));
        match k {
            "SERVER_EXE" => s.exe = Some(v.into()),
            "SERVER_DIR" => s.dir = Some(v.into()),
            _ if k.starts_with("REVIVED_") => s.env.push((k.into(), v)),
            _ => {}
        }
    }
    s
}

/// What to say in the log; `None`: not a solo start. Before the settings are read.
pub fn start(mods: &Path) -> Option<String> {
    if std::env::var_os("REVIVED_SERVER").is_some_and(|v| !v.is_empty()) {
        return None;
    }
    let solo = parse(&std::fs::read_to_string(mods.join(FILE)).ok()?, mods);
    let (Some(exe), Some(dir)) = (&solo.exe, &solo.dir) else {
        return Some(format!("solo: {FILE} names no SERVER_EXE or SERVER_DIR: the mod stays off"));
    };
    if !dir.join("server.toml").is_file() {
        return Some(format!("solo: {} is missing; the mod stays off", dir.join("server.toml").display()));
    }
    // The shared copy is made anew from this game's save; an old one must not come back over it.
    for old in ["current.zip", "meta.json"] {
        let _ = std::fs::remove_file(dir.join("shared-save").join(old));
    }
    match spawn(exe, dir) {
        Ok(pid) => {
            for (k, v) in &solo.env {
                // One set for this start already wins over the file.
                if std::env::var_os(k).is_none() {
                    std::env::set_var(k, v);
                }
            }
            Some(format!("solo: own server started (process {pid})"))
        }
        Err(e) => Some(format!("solo: could not start {}: {e}; the mod stays off", exe.display())),
    }
}

/// The server in a console of its own, minimized without taking the focus (one without a window is frozen by Windows
/// while a game is in front). It ends with the game: its job is closed when this process is gone.
fn spawn(exe: &Path, dir: &Path) -> std::io::Result<u32> {
    use std::io::Error;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, FALSE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, ResumeThread, TerminateProcess, CREATE_NEW_CONSOLE, CREATE_SUSPENDED, PROCESS_INFORMATION,
        STARTF_USESHOWWINDOW, STARTUPINFOW,
    };
    const SW_SHOWMINNOACTIVE: u16 = 7;
    let wide = |s: &std::ffi::OsStr| s.encode_wide().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let app = wide(exe.as_os_str());
    let mut line = wide(format!("\"{}\" --config \"{}\"", exe.display(), dir.join("server.toml").display()).as_ref());
    let cwd = wide(dir.as_os_str());
    // SAFETY: zeroed plain structures with their sizes set, NUL-terminated strings that outlive the calls, and handles
    // these calls gave. The job's handle is kept on purpose: Windows closes it with the game, which ends the server.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return Err(Error::last_os_error());
        }
        let mut limit: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limit.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let size = std::mem::size_of_val(&limit) as u32;
        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        si.dwFlags = STARTF_USESHOWWINDOW;
        si.wShowWindow = SW_SHOWMINNOACTIVE;
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        if SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw const limit).cast(), size) == FALSE
            || CreateProcessW(
                app.as_ptr(), line.as_mut_ptr(), std::ptr::null(), std::ptr::null(), FALSE,
                CREATE_NEW_CONSOLE | CREATE_SUSPENDED, std::ptr::null(), cwd.as_ptr(), &si, &mut pi,
            ) == FALSE
        {
            let e = Error::last_os_error();
            CloseHandle(job);
            return Err(e);
        }
        let ok = AssignProcessToJobObject(job, pi.hProcess) != FALSE;
        let e = Error::last_os_error();
        if ok {
            ResumeThread(pi.hThread);
        } else {
            TerminateProcess(pi.hProcess, 1);
            CloseHandle(job);
        }
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
        if ok { Ok(pi.dwProcessId) } else { Err(e) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_settings_and_fills_in_the_folder() {
        let s = parse("\u{feff}# x = y\r\nREVIVED_SERVER = 127.0.0.1:7787\r\nSERVER_EXE = E:\\a b\\s.exe\r\nSERVER_DIR = {mods}\\..\\online\r\nPATH = no\r\nnonsense\r\n", Path::new("C:\\m"));
        assert_eq!(s.env, [("REVIVED_SERVER".to_string(), "127.0.0.1:7787".to_string())]);
        assert_eq!(s.exe.unwrap(), Path::new("E:\\a b\\s.exe"));
        assert_eq!(s.dir.unwrap(), Path::new("C:\\m\\..\\online"));
    }

    #[test]
    fn no_file_is_no_solo_start() {
        assert_eq!(start(Path::new("C:\\no such folder")), None);
    }
}
