//! Password hash for Hello (docs/protocol.md kind 1/2).

use sha2::{Digest, Sha256};

/// SHA-256 of the session password's UTF-8 bytes followed by the server's 16-byte salt.
pub fn password_hash(password: &str, salt: &[u8; 16]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(password.as_bytes());
    h.update(salt);
    h.finalize().into()
}

/// SHA-256 of any bytes (the title exe's hash for the build check).
pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

/// Lower-case hex of a 32-byte hash.
pub fn hex32(h: &[u8; 32]) -> String {
    h.iter().map(|b| format!("{b:02x}")).collect()
}

/// Parses 64 hex digits (either case) into a 32-byte hash.
pub fn parse_hex32(s: &str) -> Option<[u8; 32]> {
    let s = s.trim();
    if s.len() != 64 || !s.is_ascii() {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_vector_and_salt_matters() {
        // SHA-256("abc")
        assert_eq!(hex32(&sha256(b"abc")), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let a = password_hash("pw", &[0; 16]);
        assert_ne!(a, password_hash("pw", &[1; 16]));
        assert_ne!(a, password_hash("px", &[0; 16]));
        let mut joined = b"pw".to_vec();
        joined.extend_from_slice(&[0; 16]);
        assert_eq!(a, sha256(&joined));
    }

    #[test]
    fn hex_round_trip() {
        let h = sha256(b"x");
        assert_eq!(parse_hex32(&hex32(&h)), Some(h));
        assert_eq!(parse_hex32(&hex32(&h).to_uppercase()), Some(h));
        assert_eq!(parse_hex32("12"), None);
        assert_eq!(parse_hex32(&"zz".repeat(32)), None);
    }
}
