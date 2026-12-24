//! The game's own functions and data that 0.9.0 uses and that are no script commands: where they are in 1.0.2.1, and the
//! bytes there. A group is used only when every byte of it is as expected; otherwise that one feature stays off.
//!
//! They were found in the game's code and read there. The cutscene ones are what its script commands on a scene call
//! (the commands' names are known by their hashes: Load, IsLoaded, Start, Abort, IsFinished, GetTime, SetOrigin,
//! GetOrigin, CanSkip, TriggerSkip) and what its own code does to keep and let go of a scene. Every one of them takes a
//! [`SceneHandle`], takes the scene's lock itself and does nothing when the scene is gone.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

pub struct Fun {
    pub at: usize,
    start: [u8; 16],
}

macro_rules! fun {
    ($name:ident, $at:literal, [$($b:literal)*]) => {
        pub const $name: Fun = Fun { at: $at, start: [$($b),*] };
    };
}

// --- Objective line (the UILOG script commands) -----------------------------------------------------------
fun!(OBJECTIVE_SET, 0x0150_4870, [0x56 0x57 0x48 0x83 0xec 0x28 0x48 0x8d 0x44 0x24 0x20 0x48 0x8d 0xb9 0x30 0x01]);
fun!(OBJECTIVE_SHOW, 0x0150_3450, [0x56 0x57 0x48 0x83 0xec 0x28 0x48 0x89 0xce 0x8a 0x89 0x30 0x01 0x00 0x00 0x89]);
fun!(OBJECTIVE_CLEAR, 0x01a3_09e0, [0x56 0x48 0x83 0xec 0x20 0x80 0xb9 0x30 0x01 0x00 0x00 0x00 0x74 0x18 0x48 0x8d]);
fun!(OBJECTIVE_OWNER, 0x0580_9fc0, [0x48 0x8b 0x05 0x21 0xae 0x61 0x04 0xc3 0xcc 0xcc 0xcc 0xcc 0xcc 0xcc 0xcc 0xcc]);
fun!(SCRIPT_LOCK, 0x0000_4b40, [0x41 0x57 0x41 0x56 0x56 0x57 0x55 0x53 0x48 0x83 0xec 0x28 0x8b 0x69 0x1c 0x48]);
fun!(SCRIPT_UNLOCK, 0x04d9_dab0, [0x48 0x8b 0x01 0xff 0x49 0x10 0x75 0x2a 0x49 0xb8 0x00 0x00 0x00 0x00 0xff 0xff]);
/// The lock every script command takes.
pub const SCRIPT_LOCK_DATA: usize = 0x0aad_44e0;
/// In the object [`OBJECTIVE_OWNER`] returns: the words (NUL-terminated, 0x200 bytes), and whether they are shown.
pub const OBJECTIVE_WORDS: usize = 0x130;
pub const OBJECTIVE_WORDS_LEN: usize = 0x200;
pub const OBJECTIVE_SHOWN: usize = 0x535;

// --- Doors ------------------------------------------------------------------------------------------------
fun!(IS_DOOR, 0x04f5_1b50, [0x89 0xc8 0x25 0x00 0x00 0x3e 0x00 0x3d 0x00 0x00 0x08 0x00 0x74 0x03 0x31 0xc0]);

// --- Cutscenes --------------------------------------------------------------------------------------------
fun!(SCENE_CREATE, 0x0179_d270, [0x56 0x57 0x48 0x83 0xec 0x58 0x83 0x79 0x08 0x00 0x75 0x3f 0xc5 0xf8 0x10 0x02]);
fun!(SCENE_KEEP, 0x0052_2190, [0x56 0x48 0x83 0xec 0x20 0x48 0x89 0xce 0x8b 0x49 0x08 0x85 0xc9 0x74 0x16 0xe8]);
fun!(SCENE_LET_GO, 0x00d8_5ed0, [0x56 0x57 0x48 0x83 0xec 0x28 0x48 0x89 0xce 0xe8 0x42 0x00 0x00 0x00 0x8b 0x4e]);
fun!(SCENE_LOAD, 0x0052_22d0, [0x56 0x57 0x48 0x83 0xec 0x28 0x83 0x79 0x08 0x00 0x0f 0x84 0x86 0x00 0x00 0x00]);
fun!(SCENE_IS_LOADED, 0x0510_36c0, [0x56 0x48 0x83 0xec 0x30 0x83 0x79 0x08 0x00 0x74 0x25 0x8b 0x51 0x08 0x48 0x8d]);
fun!(SCENE_START, 0x00e2_6350, [0x56 0x57 0x48 0x83 0xec 0x28 0x83 0x79 0x08 0x00 0x0f 0x84 0xa1 0x00 0x00 0x00]);
fun!(SCENE_IS_FINISHED, 0x00e2_1ce0, [0x56 0x57 0x53 0x48 0x83 0xec 0x30 0x83 0x79 0x08 0x00 0x74 0x76 0x89 0xd6 0x8b]);
fun!(SCENE_ABORT, 0x00e2_7f70, [0x41 0x57 0x41 0x56 0x56 0x57 0x55 0x53 0x48 0x83 0xec 0x28 0x83 0x79 0x08 0x00]);
fun!(SCENE_TIME, 0x0024_37a0, [0x56 0x57 0x48 0x83 0xec 0x48 0xc5 0xf8 0x29 0x74 0x24 0x30 0x83 0x79 0x08 0x00]);
fun!(SCENE_SEEK, 0x0024_a770, [0x56 0x57 0x53 0x48 0x83 0xec 0x40 0xc5 0xf8 0x29 0x74 0x24 0x30 0x83 0x79 0x08]);
fun!(SCENE_GET_ORIGIN, 0x006d_d980, [0x56 0x57 0x53 0x48 0x83 0xec 0x30 0x83 0x79 0x08 0x00 0x48 0x89 0xd6 0x0f 0x84]);
fun!(SCENE_SET_ORIGIN, 0x00e2_c600, [0x56 0x57 0x53 0x48 0x83 0xec 0x30 0x83 0x79 0x08 0x00 0x0f 0x84 0x9c 0x00 0x00]);
fun!(SCENE_CAN_SKIP, 0x0316_0340, [0x56 0x57 0x53 0x48 0x83 0xec 0x30 0x83 0x79 0x08 0x00 0x74 0x5e 0x8b 0x51 0x08]);
fun!(SCENE_SKIP, 0x0316_02a0, [0x56 0x57 0x48 0x83 0xec 0x28 0x83 0x79 0x08 0x00 0x0f 0x84 0x86 0x00 0x00 0x00]);
// `u32 (SceneHandle*, u32 name, CEntity*, u8 0, void* 0)`: the entry of that name is this entity from now on.
fun!(SCENE_SET_PERSON, 0x0052_2a80, [0x41 0x57 0x41 0x56 0x41 0x55 0x41 0x54 0x56 0x57 0x55 0x53 0x48 0x81 0xec 0x88]);
fun!(SCENE_FIND, 0x04ed_a870, [0x41 0x57 0x41 0x56 0x41 0x55 0x41 0x54 0x56 0x57 0x55 0x53 0x48 0x83 0xec 0x28]);
// `u32 CurrentCutscene()`: the id of the cutscene on the screen, 0 = none.
fun!(SCENE_CURRENT, 0x04da_3590, [0x8b 0x05 0x46 0xf9 0x25 0x03 0xc3 0xcc 0xcc 0xcc 0xcc 0xcc 0xcc 0xcc 0xcc 0xcc]);
// `CEntity* (u32 reference)`: whom a reference in an entry means (index, which pool, generation); 0 when they are gone.
fun!(ENTITY_OF, 0x04dd_0bd0, [0x89 0xc8 0x25 0xff 0xff 0x01 0x00 0x3d 0xff 0xff 0x01 0x00 0x74 0x4f 0xba 0x11]);
/// The class of the handle the functions above take.
pub const SCENE_HANDLE_CLASS: usize = 0x0670_d520;
/// In a scene: name hash, 64-bit asset id, flags, playlist hash.
pub const SCENE_NAME: usize = 0x5c;
pub const SCENE_GUID: usize = 0x70;
pub const SCENE_FLAGS: usize = 0x80;
pub const SCENE_LIST: usize = 0x9a8;
/// Its entries by name (people, cars, things, cameras...): groups of 16, each 16 tags (0x80 and up: empty), then 16 times
/// `{ name: u32, entry: *Entry }`.
pub const SCENE_GROUPS: usize = 0x4d0;
pub const SCENE_ENTRIES: usize = 0x4e0;
pub const GROUP_SIZE: usize = 0x110;
/// An entry says what it is by this function of its class (`mov eax, KIND; ret`), as the game itself asks it.
pub const ENTRY_KIND: usize = 0x30;
pub const PERSON: u32 = 2;
pub const CAR: u32 = 3;
/// Who gave an entry its entity (0 nobody, 1 the scene made it, 2 the script), and which it is (for [`ENTITY_OF`]).
pub const ENTRY_GIVEN: usize = 0x108;
pub const ENTRY_WHO: usize = 0x110;

/// What the scene functions take: a class pointer, the scene's id, and nothing else of ours.
#[repr(C, align(16))]
#[derive(Clone, Copy, Default)]
pub struct SceneHandle {
    pub class: usize,
    pub id: u32,
    pub part: u32,
    pub rest: [u64; 2],
}

/// What [`SCENE_CREATE`] makes a scene from, as the game's own code fills it in.
#[repr(C, align(16))]
#[derive(Clone, Copy, Default)]
pub struct SceneOrder {
    pub name: u32,
    pub pad: u32,
    pub guid: u64,
    pub flags: u64,
    pub list: u32,
    pub parent: [u32; 2],
    /// 1 is a script's scene, which tells its script what happens in it; 10 is one of the game's own.
    pub kind: u32,
    pub script: u32,
    pub pad2: u32,
}
const _: () = {
    use std::mem::{offset_of, size_of};
    assert!(size_of::<SceneOrder>() == 0x30);
    assert!(offset_of!(SceneOrder, guid) == 0x08);
    assert!(offset_of!(SceneOrder, flags) == 0x10);
    assert!(offset_of!(SceneOrder, list) == 0x18);
    assert!(offset_of!(SceneOrder, kind) == 0x24);
    assert!(offset_of!(SceneOrder, script) == 0x28);
    assert!(offset_of!(SceneHandle, id) == 8);
};

const OBJECTIVE: [&Fun; 6] = [&OBJECTIVE_SET, &OBJECTIVE_SHOW, &OBJECTIVE_CLEAR, &OBJECTIVE_OWNER, &SCRIPT_LOCK, &SCRIPT_UNLOCK];
const DOOR: [&Fun; 1] = [&IS_DOOR];
const SCENE: [&Fun; 18] = [
    &SCENE_CREATE, &SCENE_KEEP, &SCENE_LET_GO, &SCENE_LOAD, &SCENE_IS_LOADED, &SCENE_START, &SCENE_IS_FINISHED, &SCENE_ABORT,
    &SCENE_TIME, &SCENE_SEEK, &SCENE_GET_ORIGIN, &SCENE_SET_ORIGIN, &SCENE_CAN_SKIP, &SCENE_SKIP, &SCENE_FIND, &SCENE_CURRENT,
    &SCENE_SET_PERSON, &ENTITY_OF,
];

pub static OBJECTIVE_OK: AtomicBool = AtomicBool::new(false);
pub static DOOR_OK: AtomicBool = AtomicBool::new(false);
pub static SCENE_OK: AtomicBool = AtomicBool::new(false);

fn all_as_expected(group: &[&Fun], read: &dyn Fn(usize, &mut [u8]) -> bool) -> bool {
    group.iter().all(|f| {
        let mut b = [0u8; 16];
        read(f.at, &mut b) && b == f.start
    })
}

/// Looks at the running game once, before anything here is called.
pub fn init(base: usize) {
    let read = |rva: usize, out: &mut [u8]| base != 0 && crate::game::mem::read_into(base + rva, out);
    OBJECTIVE_OK.store(all_as_expected(&OBJECTIVE, &read), Relaxed);
    DOOR_OK.store(all_as_expected(&DOOR, &read), Relaxed);
    SCENE_OK.store(all_as_expected(&SCENE, &read), Relaxed);
}

/// The address of a function in the running game.
pub fn addr(f: &Fun) -> usize {
    viper_rt::link::game_addr(f.at as u32)
}

/// Calls one of the functions above with the types it takes.
macro_rules! call {
    ($f:expr, fn($($t:ty),*) $(-> $r:ty)?, $($a:expr),*) => {{
        let f: extern "C" fn($($t),*) $(-> $r)? = std::mem::transmute($crate::game::dedicated::together::sites::addr(&$f));
        f($($a),*)
    }};
}
pub(super) use call;

#[cfg(test)]
mod tests {
    use super::*;

    /// Against the game's own program file: `REVIVED_IMAGE=<larp-image-b99f….dll> cargo test -- --ignored expected`.
    #[test]
    #[ignore = "needs the game's image (REVIVED_IMAGE)"]
    fn everything_is_where_it_is_expected() {
        let image = std::fs::read(std::env::var("REVIVED_IMAGE").expect("REVIVED_IMAGE")).unwrap();
        let u32_at = |o: usize| u32::from_le_bytes(image[o..o + 4].try_into().unwrap()) as usize;
        let u16_at = |o: usize| u16::from_le_bytes(image[o..o + 2].try_into().unwrap()) as usize;
        let pe = u32_at(0x3c);
        let sections = pe + 24 + u16_at(pe + 20);
        let read = |rva: usize, out: &mut [u8]| {
            (0..u16_at(pe + 6)).map(|i| sections + 40 * i).any(|s| {
                let (va, size, raw) = (u32_at(s + 12), u32_at(s + 16), u32_at(s + 20));
                let inside = (va..va + size).contains(&rva);
                if inside {
                    out.copy_from_slice(&image[raw + rva - va..][..out.len()]);
                }
                inside
            })
        };
        for f in OBJECTIVE.iter().chain(&DOOR).chain(&SCENE) {
            assert!(all_as_expected(&[f], &read), "{:#x}", f.at);
        }
        // The handle's class is a table of functions, the one that creates a scene among them.
        let mut class = [0u8; 24];
        assert!(read(SCENE_HANDLE_CLASS, &mut class));
        assert_eq!(u64::from_le_bytes(class[16..].try_into().unwrap()) as usize, crate::game::mem::PREFERRED + SCENE_CREATE.at);
    }
}
