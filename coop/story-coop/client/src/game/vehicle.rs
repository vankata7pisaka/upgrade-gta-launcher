//! The vehicle the local player is in (Agent A, A66; reads ported from larp `larp-hle/src/vehicle.rs`, which
//! ported them from Darner / TrustNo1; GPL-3.0-or-later like ReVIved).
//!
//! Peds and vehicles are entities with handles; their parts live in component pools ("ECS"): a per-type map of
//! slot numbers (u16, `0xffff` = none) and a pool table (16 bytes per component: base, element size). The ped's
//! vehicle component (id 0x47, or the alternative 0x46) says whether it sits in a vehicle and which; the vehicle's
//! seat component has the seat manager, whose `+0x44 + 4·i` entries are ped references for each seat.
//!
//! Verified by larp in shipping code on 1.0.2.1: in-vehicle, driver, aircraft. Not yet checked by us in a vehicle
//! run: the vehicle's transform (we read it as the ped's: same entity layout, type byte at +0x30 in both) → A70.

use super::mem::{self, ptr_ok};
use revived_proto::VehicleState;

const ENTITY_TYPE_OFF: usize = 0x30;
const ENTITY_TYPE_VEHICLE: u8 = 2;
const ENTITY_TYPE_PED: u8 = 3;
const HANDLE_OFF: usize = 0x9c;
const INVALID_HANDLE_IDX: u32 = 0x0001_ffff;

const PED_COMP_STRIDE: usize = 0x0abb_eecc;
const PED_COMP_MAP: usize = 0x0abb_eed8;
const PED_COMP_POOLS: usize = 0x0abb_eee8;
const PED_COMP_VEH_ALT: usize = 0x46;
const PED_COMP_VEHICLE: usize = 0x47;
const PED_IN_VEHICLE_BIT: u32 = 0x20;
const PED_POOL: usize = 0x0abb_6918;
const ENTITY_POOL_PED: usize = 0x0abb_e7d8;
const GLOBAL_COMP_REGISTRY: usize = 0x0abb_f3b0;
const GLOBAL_COMP_REG_STRIDE: usize = 0x238;
const VEH_SEAT_COMP_SLOT_OFF: usize = 0x77;

const MODEL_INFO_OFF: usize = 0x20;
const MODEL_TYPE_OFF: usize = 0x99;
const MODEL_TYPE_MASK: u8 = 0x07;
const MODEL_TYPE_VEHICLE: u8 = 5;
const VEH_MODEL_TYPE_OFF: usize = 0x1dc;

/// Entity transform rows and packed position (as the ped's, game-facts.md A66).
const ROW_RIGHT: usize = 0x40;
const ROW_FORWARD: usize = 0x50;
const ROW_UP: usize = 0x60;
const POSITION: usize = 0x70;

fn ptr_ok_u16(p: usize) -> bool {
    (0x1_0000..0x7fff_ffff_0000).contains(&p) && p.is_multiple_of(2)
}

/// The component of entity `ent_idx` with id `comp_id`, from a slot map and pool table.
///
/// # Safety
/// `map` and `pools` may be any values; they are pointer-checked before use.
unsafe fn ecs_slot_ptr(ent_idx: usize, stride: usize, map: usize, pools: usize, comp_id: usize) -> Option<usize> {
    if ent_idx == INVALID_HANDLE_IDX as usize || !(1..=512).contains(&stride) || comp_id >= stride || !ptr_ok_u16(map) || !ptr_ok(pools) {
        return None;
    }
    // SAFETY: pointer-shaped tables, the component below the stride (larp's checks).
    unsafe {
        let slot = mem::read::<u16>(map + 2 * (ent_idx * stride + comp_id));
        if slot == 0xffff {
            return None;
        }
        let pool_base = mem::read::<u64>(pools + comp_id * 16) as usize;
        let elem_size = mem::read::<u64>(pools + comp_id * 16 + 8) as usize;
        if !ptr_ok(pool_base) || !(1..=0x4_0000).contains(&elem_size) {
            return None;
        }
        let comp = pool_base.checked_add((slot as usize).checked_mul(elem_size)?)?;
        ptr_ok(comp).then_some(comp)
    }
}

fn ped_comp(base: usize, ped_handle: u32, comp_id: usize) -> Option<usize> {
    if (ped_handle & 0x003e_0000) != 0x0006_0000 {
        return None;
    }
    // SAFETY: `.data` globals of the image.
    unsafe {
        let stride = mem::read::<u32>(base + PED_COMP_STRIDE) as usize;
        let map = mem::read::<u64>(base + PED_COMP_MAP) as usize;
        let pools = mem::read::<u64>(base + PED_COMP_POOLS) as usize;
        ecs_slot_ptr((ped_handle & INVALID_HANDLE_IDX) as usize, stride, map, pools, comp_id)
    }
}

/// Every ECS component of `ped` among ids `0..max_id`: (id, address, element size). For A68's trace.
pub(crate) fn ped_components(base: usize, ped: usize, max_id: usize) -> Vec<(usize, usize, usize)> {
    // SAFETY: fault-safe reads of a pool ped and `.data` globals.
    let handle = unsafe { mem::read::<u32>(ped + HANDLE_OFF) };
    let pools = unsafe { mem::read::<u64>(base + PED_COMP_POOLS) } as usize;
    (0..max_id)
        .filter_map(|id| {
            let comp = ped_comp(base, handle, id)?;
            // SAFETY: as above.
            let size = unsafe { mem::read::<u64>(pools + id * 16 + 8) } as usize;
            Some((id, comp, size))
        })
        .collect()
}

fn ped_from_pool_ref(base: usize, ped_ref: u32) -> Option<usize> {
    let idx = ped_ref & INVALID_HANDLE_IDX;
    if idx == INVALID_HANDLE_IDX {
        return None;
    }
    // SAFETY: the ped pool (a `.data` global), its fields pointer-checked.
    unsafe {
        let mut pool = mem::read::<u64>(base + PED_POOL) as usize;
        if !ptr_ok(pool) {
            pool = mem::read::<u64>(base + ENTITY_POOL_PED) as usize;
        }
        if !ptr_ok(pool) {
            return None;
        }
        let storage = mem::read::<u64>(pool) as usize;
        let elem_size = mem::read::<u32>(pool + 0x08) as usize;
        let flags_ptr = mem::read::<u64>(pool + 0x28) as usize;
        let occ_mask = mem::read::<u32>(pool + 0x30);
        if !ptr_ok(storage) || !ptr_ok(flags_ptr) || occ_mask == 0 || !(1..=0x4_0000).contains(&elem_size) {
            return None;
        }
        let flag = mem::read::<u32>(flags_ptr + idx as usize * 4);
        if (flag & occ_mask) != occ_mask || (flag & 0x07fe_0000) != (ped_ref & 0xfffe_0000) {
            return None;
        }
        let ped = storage.checked_add((idx as usize).checked_mul(elem_size)?)?;
        (ptr_ok(ped) && mem::read::<u8>(ped + ENTITY_TYPE_OFF) == ENTITY_TYPE_PED).then_some(ped)
    }
}

/// The vehicle `player` sits in, if any.
pub fn vehicle_ped_is_in(base: usize, player: usize) -> Option<usize> {
    // SAFETY: a ptr_ok player, then its vehicle components, each checked.
    unsafe {
        if mem::read::<u8>(player + ENTITY_TYPE_OFF) != ENTITY_TYPE_PED {
            return None;
        }
        let handle = mem::read::<u32>(player + HANDLE_OFF);
        if let Some(comp) = ped_comp(base, handle, PED_COMP_VEHICLE) {
            let flags = mem::read::<u32>(comp + 0x10);
            let veh = mem::read::<u64>(comp + 0x898) as usize;
            if flags & PED_IN_VEHICLE_BIT != 0 && ptr_ok(veh) && mem::read::<u8>(veh + ENTITY_TYPE_OFF) == ENTITY_TYPE_VEHICLE {
                return Some(veh);
            }
        }
        if let Some(comp) = ped_comp(base, handle, PED_COMP_VEH_ALT) {
            if mem::read::<u8>(comp + 0xdb2) & 1 != 0 {
                let veh = mem::read::<u64>(comp + 0xda0) as usize;
                if ptr_ok(veh) && mem::read::<u8>(veh + ENTITY_TYPE_OFF) == ENTITY_TYPE_VEHICLE {
                    return Some(veh);
                }
            }
        }
        None
    }
}

fn veh_seat_comp(base: usize, veh_handle: u32) -> Option<usize> {
    if (veh_handle & 0x003e_0000) != 0x0004_0000 {
        return None;
    }
    let ent_idx = (veh_handle & INVALID_HANDLE_IDX) as usize;
    let type_idx = ((veh_handle >> 17) & 0x1f) as usize;
    // SAFETY: the registry, in the image's `.data` (32 entries).
    unsafe {
        let reg = base + GLOBAL_COMP_REGISTRY + type_idx * GLOBAL_COMP_REG_STRIDE;
        let stride = mem::read::<u32>(reg + 0x14) as usize;
        let comp_slot = mem::read::<u8>(reg + VEH_SEAT_COMP_SLOT_OFF) as usize;
        if comp_slot == 0xff {
            return None;
        }
        let map = mem::read::<u64>(reg + 0x20) as usize;
        let pools = mem::read::<u64>(reg + 0x30) as usize;
        ecs_slot_ptr(ent_idx, stride, map, pools, comp_slot)
    }
}

/// The player's seat: 0 = driver, otherwise 1 + the seat manager's index. `None` if not found.
pub fn seat_of(base: usize, veh: usize, player: usize) -> Option<u8> {
    // SAFETY: a checked vehicle; its seat manager (`seat_comp + 0x40`).
    unsafe {
        let seat_mgr = veh_seat_comp(base, mem::read::<u32>(veh + HANDLE_OFF))? + 0x40;
        let driver_seat = mem::read::<u8>(seat_mgr) as usize;
        for i in 0..16usize {
            let r = mem::read::<u32>(seat_mgr + 0x44 + i * 4);
            if ped_from_pool_ref(base, r) == Some(player) {
                return Some(if i == driver_seat { 0 } else { i as u8 + 1 });
            }
        }
        None
    }
}

/// The vehicle model's type (larp: 1 plane, 5 helicopter, 6 blimp; others are road or water vehicles).
pub fn veh_type(veh: usize) -> Option<u8> {
    // SAFETY: the vehicle's model info, pointer-checked.
    unsafe {
        let mi = mem::read::<u64>(veh + MODEL_INFO_OFF) as usize;
        if !ptr_ok(mi) || mem::read::<u8>(mi + MODEL_TYPE_OFF) & MODEL_TYPE_MASK != MODEL_TYPE_VEHICLE {
            return None;
        }
        let t = mem::read::<u32>(mi + VEH_MODEL_TYPE_OFF);
        (t <= 0xff).then_some(t as u8)
    }
}

/// A rotation matrix (rows right, forward, up) as a quaternion (x, y, z, w).
pub fn quat_from_rows(r: [f32; 3], f: [f32; 3], u: [f32; 3]) -> [f32; 4] {
    // Columns of the rotation that maps local (x right, y forward, z up) to world are r, f, u.
    let (m00, m01, m02) = (r[0], f[0], u[0]);
    let (m10, m11, m12) = (r[1], f[1], u[1]);
    let (m20, m21, m22) = (r[2], f[2], u[2]);
    let tr = m00 + m11 + m22;
    let q = if tr > 0.0 {
        let s = (tr + 1.0).sqrt() * 2.0;
        [(m21 - m12) / s, (m02 - m20) / s, (m10 - m01) / s, 0.25 * s]
    } else if m00 > m11 && m00 > m22 {
        let s = (1.0 + m00 - m11 - m22).sqrt() * 2.0;
        [0.25 * s, (m01 + m10) / s, (m02 + m20) / s, (m21 - m12) / s]
    } else if m11 > m22 {
        let s = (1.0 + m11 - m00 - m22).sqrt() * 2.0;
        [(m01 + m10) / s, 0.25 * s, (m12 + m21) / s, (m02 - m20) / s]
    } else {
        let s = (1.0 + m22 - m00 - m11).sqrt() * 2.0;
        [(m02 + m20) / s, (m12 + m21) / s, 0.25 * s, (m10 - m01) / s]
    };
    let n = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    if n > 0.0 { [q[0] / n, q[1] / n, q[2] / n, q[3] / n] } else { [0.0, 0.0, 0.0, 1.0] }
}

/// The vehicle part of the local player's state: seat, type, transform. Model hash, velocities, steering and
/// pedals are not found yet (0).
pub fn vehicle_state(base: usize, player: usize) -> Option<VehicleState> {
    let veh = vehicle_ped_is_in(base, player)?;
    // SAFETY: a checked vehicle entity; its transform as the ped's.
    let (r, f, u, pos) = unsafe {
        (mem::vec3(veh + ROW_RIGHT), mem::vec3(veh + ROW_FORWARD), mem::vec3(veh + ROW_UP), mem::packed_position(veh + POSITION))
    };
    // Model hash (low 32 bits, A70): archetype at entity +0x20, its 64-bit hash at +0x60 (VIper layout).
    let model = unsafe {
        let arch = mem::read::<usize>(veh + 0x20);
        if mem::ptr_ok(arch) { mem::read::<u64>(arch + 0x60) as u32 } else { 0 }
    };
    // A114/A86: the car's look. In 1.0.2.1 a vehicle's variant, paint and fitted parts are one "preset" (a
    // hash) kept on its appearance component; B102's 4 `colours` bytes carry that hash (little-endian).
    #[cfg(windows)]
    let colours = Some(super::dedicated::veh_preset(veh)).filter(|p| *p != 0).map(u32::to_le_bytes);
    #[cfg(not(windows))]
    let colours = None;
    Some(VehicleState {
        model,
        veh_type: veh_type(veh).unwrap_or(0),
        seat: seat_of(base, veh, player).unwrap_or(0xff),
        pos,
        rot: quat_from_rows(r, f, u),
        colours,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_and_yaw_quaternions() {
        let q = quat_from_rows([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]);
        assert!((q[3] - 1.0).abs() < 1e-6);
        // 90° left (counter-clockwise about +z): forward points to -x.
        let q = quat_from_rows([0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]);
        let h = std::f32::consts::FRAC_1_SQRT_2;
        assert!((q[2] - h).abs() < 1e-5 && (q[3] - h).abs() < 1e-5, "{q:?}");
    }

    #[test]
    fn ecs_slot_lookup() {
        // stride 4, entity 1, component 2 -> slot 3 in a pool of 0x20-byte elements.
        #[repr(C, align(16))]
        struct Arena([u8; 0x400]);
        let mut a = Box::new(Arena([0; 0x400]));
        let base = a.0.as_mut_ptr() as usize;
        let map = base;
        let pools = base + 0x100;
        let pool = base + 0x200;
        for i in 0..8 {
            a.0[i * 2..i * 2 + 2].copy_from_slice(&0xffffu16.to_le_bytes());
        }
        a.0[(4 + 2) * 2..(4 + 2) * 2 + 2].copy_from_slice(&3u16.to_le_bytes());
        a.0[0x100 + 2 * 16..0x100 + 2 * 16 + 8].copy_from_slice(&(pool as u64).to_le_bytes());
        a.0[0x100 + 2 * 16 + 8..0x100 + 2 * 16 + 16].copy_from_slice(&0x20u64.to_le_bytes());
        // SAFETY: all reads land inside the arena.
        let got = unsafe { ecs_slot_ptr(1, 4, map, pools, 2) };
        assert_eq!(got, Some(pool + 3 * 0x20));
        assert_eq!(unsafe { ecs_slot_ptr(0, 4, map, pools, 2) }, None, "0xffff slot");
        assert_eq!(unsafe { ecs_slot_ptr(1, 4, map, pools, 4) }, None, "component past the stride");
    }
}
