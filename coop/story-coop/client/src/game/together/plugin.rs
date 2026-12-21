//! The radio plugin (`gta6-custom-radio.asi`), when this game has it: its own stations have made-up hashes, and only it
//! knows which song they play. Since its co-op build it says so, and can be asked to play the same song.
//!
//! Its two functions only look at and leave notes in its own memory; the plugin acts on them in its own tick.

use std::ffi::c_void;

/// The plugin's stations: Custom, and the two live ones of `stations.txt` (`wheel_stations.hpp`).
pub const STATIONS: [u32; 3] = [0xF60C_F1EA, 0x5F19_4C38, 0x35F1_79E5];

/// [`Now::flags`]: a song is known; the song asked for isn't here.
pub const SONG: u32 = 1;
pub const MISSING: u32 = 2;

/// `CoopRadio` in the plugin's `coop_radio.hpp`.
#[repr(C)]
#[derive(Clone, Copy)]
struct Raw {
    size: u32,
    station: u32,
    flags: u32,
    pad: u32,
    pos_s: f64,
    len_s: f64,
    source: [u8; 64],
    song: [u8; 160],
    title: [u8; 160],
}
const _: () = assert!(std::mem::size_of::<Raw>() == 416);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Now {
    pub station: u32,
    pub flags: u32,
    pub pos_s: f64,
    pub len_s: f64,
    pub source: String,
    pub song: String,
    pub title: String,
}

fn text(b: &[u8]) -> String {
    let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..n]).into_owned()
}

/// Cut to what the wire takes as well, between two characters.
fn put<const N: usize>(s: &str, max: usize) -> [u8; N] {
    let mut out = [0u8; N];
    let mut n = s.len().min(max).min(N - 1);
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    out[..n].copy_from_slice(&s.as_bytes()[..n]);
    out
}

type State = unsafe extern "C" fn(*mut Raw) -> i32;
type Follow = unsafe extern "C" fn(*const Raw) -> u32;

fn export(name: &[u8]) -> Option<*const c_void> {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
    // SAFETY: NUL-terminated names; the plugin stays loaded as long as the game runs.
    unsafe {
        let m = GetModuleHandleA(c"gta6-custom-radio.asi".as_ptr().cast());
        if m.is_null() {
            return None;
        }
        GetProcAddress(m, name.as_ptr()).map(|f| f as *const c_void)
    }
}

/// What the plugin plays on `station`, one of its own. `None`: no plugin here, or one from before its co-op build.
pub fn now(station: u32) -> Option<Now> {
    // SAFETY: the plugin's own declaration (`coop_radio.hpp`); it fills at most `size` bytes.
    unsafe {
        let f: State = std::mem::transmute(export(b"cr_coop_state\0")?);
        let mut r: Raw = std::mem::zeroed();
        r.size = std::mem::size_of::<Raw>() as u32;
        r.station = station;
        (f(&mut r) != 0).then(|| Now { station: r.station, flags: r.flags, pos_s: r.pos_s, len_s: r.len_s, source: text(&r.source), song: text(&r.song), title: text(&r.title) })
    }
}

/// Asks for the same source and song. The station to tune to here (the live stations can be in another order), 0 if this
/// plugin has no such station; `None` as for [`now`].
pub fn follow(n: &Now) -> Option<u32> {
    // SAFETY: as above.
    unsafe {
        let f: Follow = std::mem::transmute(export(b"cr_coop_follow\0")?);
        let r = Raw {
            size: std::mem::size_of::<Raw>() as u32,
            station: n.station,
            flags: n.flags,
            pad: 0,
            pos_s: n.pos_s,
            len_s: n.len_s,
            source: put(&n.source, 63),
            song: put(&n.song, 159),
            title: put(&n.title, 159),
        };
        Some(f(&r))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_survive_the_trip_and_are_cut_between_characters() {
        assert_eq!(text(&put::<64>("Hospitality Radio", 63)), "Hospitality Radio");
        assert_eq!(text(&put::<8>("ünüüü", 7)), "ünüü");
        assert_eq!(text(&put::<8>("", 7)), "");
    }

    #[test]
    fn no_plugin_is_no_trouble() {
        assert_eq!(now(STATIONS[0]), None);
        assert_eq!(follow(&Now::default()), None);
    }
}
