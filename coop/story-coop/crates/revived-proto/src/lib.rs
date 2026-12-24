//! revived-proto: wire protocol v0 (docs/protocol.md). Owner: Agent B (task B90).
//!
//! Hand-written little-endian encoding, no serde on the wire. Any wire change bumps [`PROTO`] in
//! the same commit as docs/protocol.md.

mod ambient;
mod auth;
mod codec;
mod packet;
mod state;
mod story;

pub mod info;
pub use ambient::{ambient_flags, AmbientEntity, AmbientKind, AMBIENT_ENTITY_LEN, AMBIENT_RADIUS_M, MAX_AMBIENT_PER_MSG};
pub use auth::{hex32, parse_hex32, password_hash, sha256};
pub use codec::{Error, Reader, Result, Writer};
pub use packet::*;
pub use state::{flags, MoveMode, PlayerState, VehicleState};
pub use story::{Board, CarHit, Door, Mark, Part, Radio, Scene, Story, MAX_MARKS, MAX_OBJECTIVE, MAX_SONG, MAX_SOURCE};

/// Whether a ZIP entry name (with `/` between its parts) stays inside the folder it is unpacked into. A save comes from
/// the other player's PC. Refused: `..`, a drive, and an empty or `.` part, as `a//x` leaves `/x`, which `Path::join`
/// puts at the top of the drive.
pub fn safe_entry_name(name: &str) -> bool {
    !name.contains("..")
        && !name.contains(':')
        && !name.contains('\\')
        && name.strip_suffix('/').unwrap_or(name).split('/').all(|part| !part.is_empty() && part != ".")
}

#[cfg(test)]
mod entry_name_tests {
    use super::safe_entry_name;

    #[test]
    fn only_names_that_stay_inside() {
        for good in ["a/b/c/0", "a/b/", "0009000000000001/c/SARC0001~a/v2/0"] {
            assert!(safe_entry_name(good), "{good}");
        }
        for bad in ["", "/a", "a//b", "a/../b", "a/./b", "C:/a", "a\\b", "a/b//"] {
            assert!(!safe_entry_name(bad), "{bad}");
        }
    }
}
