//! B99/A80: ambient world sync. The host's client reports the traffic and pedestrians near the players;
//! the server relays to each other player the ones within [`AMBIENT_RADIUS_M`] of them
//! (docs/protocol.md "Ambient sync").

use std::f32::consts::TAU;

use crate::codec::{Error, Reader, Result, Writer};

/// What an ambient entity is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum AmbientKind {
    #[default]
    Vehicle = 0,
    Ped = 1,
}

impl AmbientKind {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Vehicle),
            1 => Some(Self::Ped),
            _ => None,
        }
    }
}

/// `AmbientEntity.flags` bits.
pub mod ambient_flags {
    /// A vehicle has a driver (the receiver seats a driver ped, or lets it roll).
    pub const DRIVEN: u8 = 1 << 0;
    /// A ped is dead / a vehicle is wrecked.
    pub const DEAD: u8 = 1 << 1;
    /// Police, so the receiver can pick a police model if it has none (A80).
    pub const POLICE: u8 = 1 << 2;
    /// Story Co-op: mission/script-owned ped or vehicle (top sync priority, never evicted by traffic).
    pub const MISSION: u8 = 1 << 3;
    /// B116 (A101): a parked vehicle (no driver, not moving), so the receiver can match one of its own.
    pub const PARKED: u8 = 1 << 6;
    /// A person in a vehicle: `rot[0]` is that vehicle's key, so the receiver seats them in the right one.
    pub const IN_CAR: u8 = 1 << 4;
    /// The host no longer has it: the receiver's copy goes now, not when it has not been heard of for a while.
    pub const GONE: u8 = 1 << 5;
    /// A vehicle of the host's that another player runs: reported by that player, and passed to the host by the
    /// server, with the player's id in `rot[0]`. With GONE: it goes back to the host. With IN_CAR: that player has
    /// got into it and drives it from now on (it is in their PlayerState).
    pub const LOAN: u8 = 1 << 7;
}

/// One ambient vehicle or ped as the host's game sees it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AmbientEntity {
    /// The host's handle for it, stable while it exists (the receiver keys its copy on it).
    pub key: u16,
    pub kind: AmbientKind,
    /// Model hash (low 32 bits).
    pub model: u32,
    /// World metres.
    pub pos: [f64; 3],
    /// The yaw's half of a quaternion in the last two; the first two carry whole numbers (a car's preset, what a
    /// person does, the car they sit in), 0 to 2^24 - 1 each.
    pub rot: [f32; 4],
    /// m/s.
    pub vel: [f32; 3],
    pub flags: u8,
}

/// Bytes per entity on the wire: a street is sent 10 to 20 times a second, so places are in 1/256 m (24 bits reach
/// 32 km), speeds in 1/200 m/s and the yaw in 1/65536 turns. Unpacked they took 60.
pub const AMBIENT_ENTITY_LEN: usize = 31;
/// Most entities in one `Ambient` message (24 × 31 + 9 = 753 bytes, leaving room for reliable events).
pub const MAX_AMBIENT_PER_MSG: usize = 24;
const POS_STEPS: f64 = 256.0;
const VEL_STEPS: f32 = 200.0;
/// The server sends each player the ambient entities within this distance of them.
pub const AMBIENT_RADIUS_M: f64 = 150.0;

impl AmbientEntity {
    pub fn encode(&self, w: &mut Writer) {
        w.u16(self.key);
        w.u8(self.kind as u8);
        w.u32(self.model);
        // `as` clamps to the integer and turns NaN into 0; senders drop what isn't finite (see `is_finite`).
        for p in self.pos {
            w.i24((p * POS_STEPS).round() as i32);
        }
        for data in &self.rot[..2] {
            let whole = data.fract() == 0.0 && (0.0..16_777_216.0).contains(data);
            w.u24(if whole { *data as u32 } else { 0 });
        }
        let yaw = 2.0 * self.rot[2].atan2(self.rot[3]);
        w.u16(((yaw.rem_euclid(TAU) / TAU * 65_536.0).round() as u32 & 0xffff) as u16);
        for v in self.vel {
            w.u16((v * VEL_STEPS).round() as i16 as u16);
        }
        w.u8(self.flags);
    }

    pub fn decode(r: &mut Reader) -> Result<Self> {
        Ok(Self {
            key: r.u16()?,
            kind: AmbientKind::from_u8(r.u8()?).ok_or(Error::BadValue("ambient kind"))?,
            model: r.u32()?,
            pos: [f64::from(r.i24()?) / POS_STEPS, f64::from(r.i24()?) / POS_STEPS, f64::from(r.i24()?) / POS_STEPS],
            rot: {
                let data = [r.u24()? as f32, r.u24()? as f32];
                let (s, c) = (f32::from(r.u16()?) / 65_536.0 * TAU * 0.5).sin_cos();
                [data[0], data[1], s, c]
            },
            vel: [f32::from(r.u16()? as i16) / VEL_STEPS, f32::from(r.u16()? as i16) / VEL_STEPS, f32::from(r.u16()? as i16) / VEL_STEPS],
            flags: r.u8()?,
        })
    }

    pub fn is_finite(&self) -> bool {
        self.pos.iter().all(|v| v.is_finite())
            && self.rot.iter().chain(self.vel.iter()).all(|v| v.is_finite())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(e: &AmbientEntity) -> AmbientEntity {
        let mut w = Writer::default();
        e.encode(&mut w);
        assert_eq!(w.buf.len(), AMBIENT_ENTITY_LEN);
        AmbientEntity::decode(&mut Reader::new(&w.buf)).unwrap()
    }

    #[test]
    fn packing_loses_nothing_anyone_can_see() {
        for i in -400..400i32 {
            let h = i as f32 * 0.0157;
            let e = AmbientEntity {
                pos: [f64::from(i) * 17.389, f64::from(-i) * 21.77, 12.3456],
                rot: [f32::from(u16::MAX), 16_777_215.0, (h / 2.0).sin(), (h / 2.0).cos()],
                vel: [i as f32 * 0.31, -33.333, 0.004],
                ..Default::default()
            };
            let d = round_trip(&e);
            assert_eq!(d.rot[..2], e.rot[..2], "whole numbers arrive as they are");
            for k in 0..3 {
                assert!((d.pos[k] - e.pos[k]).abs() <= 0.002, "{} {}", d.pos[k], e.pos[k]);
                assert!((d.vel[k] - e.vel[k]).abs() <= 0.0026, "{} {}", d.vel[k], e.vel[k]);
            }
            let turn = (2.0 * d.rot[2].atan2(d.rot[3]) - h).rem_euclid(TAU);
            assert!(turn.min(TAU - turn) < 1e-4, "{h} off by {turn}");
        }
    }

    #[test]
    fn what_does_not_fit_stops_at_the_edge_instead_of_wrapping_round() {
        let d = round_trip(&AmbientEntity { pos: [1e9, -1e9, 0.0], rot: [-1.0, 0.5, 0.0, 1.0], vel: [900.0, -900.0, 0.0], ..Default::default() });
        assert!(d.pos[0] > 32_000.0 && d.pos[1] < -32_000.0, "{:?}", d.pos);
        assert!(d.vel[0] > 160.0 && d.vel[1] < -160.0, "{:?}", d.vel);
        assert_eq!(d.rot, [0.0, 0.0, 0.0, 1.0]);
    }

    #[test]
    fn entity_round_trips_at_its_stated_size() {
        let e = AmbientEntity {
            key: 513,
            kind: AmbientKind::Ped,
            model: 0xDEAD_BEEF,
            pos: [-1000.5, 2000.25, 12.0],
            rot: [0.0, 0.0, 0.0, 1.0],
            vel: [1.0, 2.0, 0.0],
            flags: ambient_flags::POLICE,
        };
        let mut w = Writer::default();
        e.encode(&mut w);
        assert_eq!(w.buf.len(), AMBIENT_ENTITY_LEN);
        let mut r = Reader::new(&w.buf);
        assert_eq!(AmbientEntity::decode(&mut r).unwrap(), e);
        let parked = AmbientEntity { kind: AmbientKind::Vehicle, flags: ambient_flags::PARKED, ..e };
        let mut wp = Writer::default();
        parked.encode(&mut wp);
        assert_eq!(AmbientEntity::decode(&mut Reader::new(&wp.buf)).unwrap(), parked);
        w.buf[2] = 9;
        assert_eq!(AmbientEntity::decode(&mut Reader::new(&w.buf)), Err(Error::BadValue("ambient kind")));
    }
}
