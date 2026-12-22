//! Story Mode Co-op engine (GTA VI 1.0.2.1):
//!
//! - Automatic **Jason / Lucia** protagonist assignment & switching via verified 1.0.2.1
//!   `PLAYER::_GET_PLAYER_CHARACTER_HASH`, `PLAYER::_GET_PARTNER_PED`, `PERSCHAR::*`, and
//!   `PLAYER::_CHANGE_PLAYER_TO_PED` (zero scrThread TLS risk), with fallback to `PersChar`
//!   model lookup (`_GET_PERSCHAR_MODEL_NAME`) + `trainer::model_start`.
//! - **Solo-Mission Safe Host Character Follow**: Never fights the Story Host during active
//!   missions or native character-wheel switches. When Host switches Jason <-> Lucia natively,
//!   reports the live protagonist to the server so Partner smoothly follows the other role.
//! - **Mission-Aware AI Partner Binding**: Only binds/hides the single-player AI companion when
//!   Friend is nearby (<= 150 m) AND the AI partner is actually active nearby/in-mission — never
//!   drags a safehouse partner into a solo Jason/Lucia mission or across the map when roaming!
//! - **Mission Marker Lock**: As long as somebody else is the Story Host, the Partner's game starts no
//!   Story Mission of its own (`g_MissionFlagByte`, toggleable in F8): two missions at once, with both
//!   players the same protagonist, failed each other. One that already runs is left alone.
//! - **Stealth Wingman Mode**: Hides Partner's puppet from NPC collision/aggro on Host during
//!   solo stealth missions so both can still run solo missions together.
//! - **Pass the Torch (`/passhost`)**: Triggers autosave (via verified `PushAutosave` RVA) +
//!   uploads the latest shared save + transfers Story Host to Partner so Friend can lead
//!   Lucia-only missions natively as Lucia!

use super::*;
use crate::game::{
    COOP_AUTO_REUNITE, COOP_LOCK_MISSIONS, COOP_PASSHOST_REQ, COOP_PASSHOST_UPLOAD_FIRST, COOP_REUNITE_REQ, COOP_ROLES,
    COOP_ROLE_OUT, COOP_STEALTH_WINGMAN, LOCAL_ID as GAME_LOCAL_ID, MISSION_STATE_IN, MISSION_STATE_OUT, SAVE_SYNC_IN,
};
use revived_proto::{coop_flags, coop_role, mission_flags};

/// Verified 1.0.2.1 protagonist `persCharHash` keys (`joaat32("player_jason")`, `joaat32("player_lucia")`).
pub(super) const PERSCHAR_JASON: u32 = 0x072B_3FF4;
pub(super) const PERSCHAR_LUCIA: u32 = 0xD058_819F;

/// Binary-verified 1.0.2.1 RVAs & prologues (cross-checked in `quicksave-mod/src/engine_save.cpp`
/// and `vise-sdk-src/docs/re-deep/player-swap-and-mods-1.0.2.1.md`).
const RVA_SET_MISSION_FLAG_IMPL: usize = 0x03E9_5DE0;
const RVA_MISSION_FLAG_BYTE: usize = 0x09E4_0E38;
const RVA_PLAYER_SWITCH_IN_PROGRESS: usize = 0x0A95_15A0;
const RVA_PUSH_AUTOSAVE: usize = 0x028B_B500;
const RVA_AUTOSAVE_OP_PTR: usize = 0x078B_2680;
const RVA_GLOBAL_SAVE_STATE: usize = 0x078C_CD78;

const SIG_SET_MISSION_FLAG: [u8; 14] = [
    0x38, 0x0D, 0x52, 0xB0, 0xFA, 0x05, 0x74, 0x06, 0x88, 0x0D, 0x4A, 0xB0, 0xFA, 0x05,
];
const SIG_PUSH_AUTOSAVE: [u8; 12] = [
    0x48, 0x83, 0xEC, 0x28, 0xE8, 0xD7, 0xFF, 0xFF, 0xFF, 0x84, 0xC0, 0x75,
];

/// Binary-verified 1.0.2.1 native hashes.
const N_GET_PLAYER_CHARACTER_HASH: u64 = 0x6BB6_83FC_651C_CE47;
const N_GET_PARTNER_PLAYER_CHARACTER_HASH: u64 = 0xD619_914E_19AA_62DD;
const N_GET_PARTNER_PED: u64 = 0xDA47_D31E_9BE2_9968;
const N_QUERY_PERSCHAR_FROM_HASH: u64 = 0xCFF4_391A_EED2_20A9;
const N_IS_PERSCHAR_VALID: u64 = 0x6ECC_AA0C_7FF2_0C03;
const N_GET_PERSCHAR_PED_INDEX: u64 = 0x9351_E011_CE38_F58E;
const N_FORCE_SPAWN_PERSCHAR: u64 = 0x8866_8B8D_F352_3C56;
const N_GET_PERSCHAR_MODEL_NAME: u64 = 0x39FE_8C2E_5FF2_08F9;
const N_SET_ENTITY_COLLISION: u64 = 0xF6BA_C473_0990_7DF6;
const N_SET_NEW_WAYPOINT: u64 = 0x43D5_F41A_ED04_7FF0;
const N_SET_PED_INTO_VEHICLE: u64 = 0x61E3_F9C2_08A4_F29D;

const NO_DAMAGE: [f32; g::damage::TYPES] = [0.0; g::damage::TYPES];
const FULL_DAMAGE: [f32; g::damage::TYPES] = [1.0; g::damage::TYPES];

static IMAGE_BASE: AtomicU64 = AtomicU64::new(0);
static BUILD_VERIFIED: AtomicBool = AtomicBool::new(false);
static AUTOSAVE_VERIFIED: AtomicBool = AtomicBool::new(false);

/// Called once from `dedicated::install(base)` to record the title image base and validate
/// 1.0.2.1 prologues before any direct global reads/writes are allowed.
pub(super) fn init(base: usize) {
    IMAGE_BASE.store(base as u64, Relaxed);
    if base == 0 {
        return;
    }
    // SAFETY: `base` is the validated mapped `larp-image-*.dll` module base; RVAs are inside `.text`.
    unsafe {
        let m_ok = std::slice::from_raw_parts((base + RVA_SET_MISSION_FLAG_IMPL) as *const u8, SIG_SET_MISSION_FLAG.len())
            == SIG_SET_MISSION_FLAG;
        let a_ok = std::slice::from_raw_parts((base + RVA_PUSH_AUTOSAVE) as *const u8, SIG_PUSH_AUTOSAVE.len())
            == SIG_PUSH_AUTOSAVE;
        BUILD_VERIFIED.store(m_ok, Relaxed);
        AUTOSAVE_VERIFIED.store(a_ok, Relaxed);
    }
}

pub(super) fn mission_flag_active() -> bool {
    if !BUILD_VERIFIED.load(Relaxed) {
        return false;
    }
    let base = IMAGE_BASE.load(Relaxed) as usize;
    if base == 0 {
        return false;
    }
    // SAFETY: verified 1.0.2.1 image; reads single byte global `g_MissionFlagByte`.
    unsafe { std::ptr::read_volatile((base + RVA_MISSION_FLAG_BYTE) as *const u8) != 0 }
}

pub(super) fn set_mission_flag_byte(val: u8) {
    if !BUILD_VERIFIED.load(Relaxed) {
        return;
    }
    let base = IMAGE_BASE.load(Relaxed) as usize;
    if base == 0 {
        return;
    }
    // SAFETY: verified 1.0.2.1 image; writes single byte global `g_MissionFlagByte`.
    unsafe { std::ptr::write_volatile((base + RVA_MISSION_FLAG_BYTE) as *mut u8, val) };
}

fn trigger_engine_autosave() -> bool {
    if !AUTOSAVE_VERIFIED.load(Relaxed) || !BUILD_VERIFIED.load(Relaxed) || mission_flag_active() {
        return false;
    }
    let base = IMAGE_BASE.load(Relaxed) as usize;
    if base == 0 {
        return false;
    }
    // Verify engine save state is completely idle before calling PushAutosave
    // (matches quicksave-mod's `g_SaveState == 0 && g_pAutosaveOp->m_Status != 1` guard).
    unsafe {
        let save_state = std::ptr::read_volatile((base + RVA_GLOBAL_SAVE_STATE) as *const i32);
        if save_state != 0 {
            return false;
        }
        let op_ptr = std::ptr::read_volatile((base + RVA_AUTOSAVE_OP_PTR) as *const usize);
        if (0x10000..=0x0000_7FFF_FFFF_FFFF).contains(&op_ptr) {
            let op_status = std::ptr::read_volatile((op_ptr + 0x08) as *const i32);
            if op_status == 1 {
                return false;
            }
        }
    }
    // SAFETY: prologue verified against 1.0.2.1 `PushAutosave` (`bool __fastcall PushAutosave()`).
    let f: unsafe extern "system" fn() -> bool = unsafe { std::mem::transmute(base + RVA_PUSH_AUTOSAVE) };
    unsafe { f() }
}

fn player_switch_in_progress() -> bool {
    if !BUILD_VERIFIED.load(Relaxed) {
        return false;
    }
    let base = IMAGE_BASE.load(Relaxed) as usize;
    if base == 0 {
        return false;
    }
    // SAFETY: verified 1.0.2.1 image; reads single byte global `g_bPlayerSwitchInProgress`.
    unsafe { std::ptr::read_volatile((base + RVA_PLAYER_SWITCH_IN_PROGRESS) as *const u8) != 0 }
}

/// The local player looks at a menu while the game goes on with its own camera: no cutscene, no load.
fn only_a_menu() -> bool {
    IN_MENU.load(Relaxed) && crate::game::real::RealGame::gameplay_camera_dominant()
}

pub(super) fn perschar_for_role(role: u8) -> Option<u32> {
    match role {
        coop_role::JASON => Some(PERSCHAR_JASON),
        coop_role::LUCIA => Some(PERSCHAR_LUCIA),
        _ => None,
    }
}

pub(super) fn role_for_perschar(hash: u32) -> u8 {
    match hash {
        PERSCHAR_JASON => coop_role::JASON,
        PERSCHAR_LUCIA => coop_role::LUCIA,
        _ => coop_role::NONE,
    }
}

pub(super) fn my_role_and_flags() -> (u8, u8) {
    let me = GAME_LOCAL_ID.load(Relaxed);
    if me == 0 {
        return (coop_role::NONE, 0);
    }
    COOP_ROLES
        .lock()
        .ok()
        .and_then(|m| m.get(&me).copied())
        .unwrap_or((coop_role::NONE, 0))
}

/// Upgrade GT(a): another player plays our protagonist too (the server's `same_character`): both are
/// Jason (or both Lucia), so the story's AI partner stays the game's own and is never bound to them.
pub(super) fn same_character_as_partner(my_role: u8) -> bool {
    let me = GAME_LOCAL_ID.load(Relaxed);
    my_role != coop_role::NONE
        && COOP_ROLES.lock().is_ok_and(|m| m.iter().any(|(&id, &(r, _))| id != me && r == my_role))
}

#[derive(Default)]
pub(super) struct CoopState {
    /// Last time we checked protagonist role alignment.
    last_role_check: Option<Instant>,
    /// Number of Path-A PersChar switch attempts for the current target role.
    role_attempts: u32,
    /// Role we last enforced (or saw on Host).
    last_target_role: u8,
    /// The role we last told the server our game had switched to by itself (0: none waiting for its answer).
    reported_role: u8,
    /// The session `last_target_role` was said in (`SESSION_NO`).
    role_session: u32,
    /// Once Story Host aligns on initial spawn, native character-wheel / mission swaps are followed, never fought!
    host_initial_aligned: bool,
    /// Tracks Story Host transitions so becoming Story Host via Pass the Torch re-aligns after save reload.
    was_story_host: bool,
    /// Tracks long non-interactive load screens (> 4 s out of mission) so save reload / respawn cleanly re-aligns.
    non_interactive_since: Option<Instant>,
    /// Model hash of the swapped protagonist when Path B fallback was used.
    switched_model_hash: Option<u64>,
    /// On Story Host: live AI partner ped `(ptr, pool_slot)` currently bound to the Friend.
    pub(super) bound_partner_ped: Option<(usize, u32)>,
    /// Previous local protagonist ped `(ptr, pool_slot)` hidden when we switched to our assigned protagonist.
    pub(super) hidden_old_protag: Option<(usize, u32)>,
    /// On Story Host: remote player puppets currently ghosted by Stealth Wingman (`peer_id -> (ptr, slot)`).
    stealth_puppets: BTreeMap<u8, (usize, u32)>,
    /// Last mission state sent by Story Host `(flags, wx_i, wy_i)` and when.
    last_mission_sent: Option<(u8, i32, i32, Instant)>,
    /// On Guest: last Host waypoint applied to our GPS `(wx_i, wy_i)`.
    last_applied_wp: Option<(i32, i32)>,
    /// On Guest: whether Host was in a cutscene on the previous tick (for post-cutscene reunite).
    host_was_cutscene: bool,
    /// On Guest: whether Host was in a mission on the previous tick.
    host_was_mission: bool,
    /// On Guest: whether *we* wrote `g_MissionFlagByte = 1` to block accidental mission starts while roaming.
    we_locked_mission_flag: bool,
    /// On Guest: whether they were told so.
    lock_told: bool,
    /// On Guest: whether local mission flag was active last tick (to warn once on accidental local mission).
    guest_local_mission_warned: bool,
    /// Last auto-reunite timestamp (cooldown so we never teleport-spam).
    last_reunite: Option<Instant>,
    /// Cooldown for unseating bound AI partner ped when Friend exits a vehicle.
    last_partner_unseat: Option<Instant>,
    /// One-line status log for diagnostics.
    pub(super) log: Vec<String>,
}

impl CoopState {
    /// True if `ped` is an internal Co-op ped (bound AI partner or hidden previous protagonist) excluded from `ambient_scan`.
    pub(super) fn is_bound_partner(&self, ped: usize) -> bool {
        let bound = self
            .bound_partner_ped
            .is_some_and(|(p, slot)| p == ped && engine::Pool::Peds.slot_of(p) == Some(slot));
        let hidden = self
            .hidden_old_protag
            .is_some_and(|(p, slot)| p == ped && engine::Pool::Peds.slot_of(p) == Some(slot));
        bound || hidden
    }
}

impl World {
    /// Runs every game-thread tick from `World::tick`.
    pub(super) fn coop_tick(&mut self, local: usize, peers: &[Peer]) {
        let (my_role, my_flags) = my_role_and_flags();
        if my_role == coop_role::NONE {
            self.release_bound_partner();
            self.release_mission_lock_if_held();
            // Asked for without a connection: carried out on coming back, it moved the player minutes later.
            COOP_REUNITE_REQ.store(false, Relaxed);
            COOP_PASSHOST_REQ.store(false, Relaxed);
            return;
        }
        let is_host = my_flags & coop_flags::STORY_HOST != 0;

        // Detect Pass the Torch host handoff & long non-interactive save reloads / hospital respawns
        // so the newly loaded protagonist cleanly aligns to the assigned Jason / Lucia role!
        if is_host && !self.coop.was_story_host {
            self.coop.host_initial_aligned = false;
            self.coop.role_attempts = 0;
        }
        self.coop.was_story_host = is_host;

        let interactive = INTERACTIVE.load(Relaxed) || IN_MENU.load(Relaxed);
        if !interactive {
            self.coop.non_interactive_since.get_or_insert_with(Instant::now);
        } else if let Some(since) = self.coop.non_interactive_since.take() {
            if since.elapsed() >= Duration::from_secs(4) && !self.own_mission() {
                self.coop.host_initial_aligned = false;
                self.coop.role_attempts = 0;
            }
        }

        // 1. Protagonist alignment (Host follows Story Mode naturally; Partner auto-switches).
        if my_flags & coop_flags::LOCKED != 0 {
            self.coop_role_tick(local, my_role, my_flags, is_host);
        }

        // Upgrade GT(a): own cash (partner) and own car slots.
        self.mine_tick(local, my_role, is_host);

        // 2. Story Host vs Partner loop.
        if is_host {
            self.release_mission_lock_if_held();
            self.coop_partner_bind_tick(local, my_role, peers);
            self.coop_stealth_wingman_tick();
            self.coop_host_mission_tick();
        } else {
            self.release_bound_partner();
            self.release_all_stealth_puppets();
            self.coop_guest_mission_tick(local, peers);
        }

        // 3. Manual F8 requests: Reunite & Pass Story Host ("Pass the Torch").
        if COOP_REUNITE_REQ.swap(false, std::sync::atomic::Ordering::AcqRel) {
            self.coop_reunite_with_partner(local, peers);
        }
        if COOP_PASSHOST_REQ.swap(false, std::sync::atomic::Ordering::AcqRel) {
            self.coop_pass_story_host(is_host);
        }

        if self.menu.log.is_none() && !self.coop.log.is_empty() {
            self.menu.log = Some(self.coop.log.remove(0));
        }
    }

    fn coop_pass_story_host(&mut self, is_host: bool) {
        if is_host {
            if mission_flag_active() {
                announce(std::iter::once(
                    "Finish or exit the active mission before passing Story Host!".to_string(),
                ));
                return;
            }
            let saved = trigger_engine_autosave();
            if saved {
                self.coop.log.push("story-coop: triggered autosave before passing Story Host".into());
            }
            // Sequenced handoff: save_watcher waits for autosave -> uploads -> HTTP 200 -> THEN sends /passhost!
            COOP_PASSHOST_UPLOAD_FIRST.store(true, std::sync::atomic::Ordering::Release);
            announce(std::iter::once("Saving & syncing before passing Story Host...".to_string()));
        } else {
            announce(std::iter::once("Only the Story Host can pass it on. Ask them to (F8 -> Story Co-op).".to_string()));
        }
    }

    /// A mission of this game, not the lock below.
    fn own_mission(&self) -> bool {
        mission_flag_active() && !self.coop.we_locked_mission_flag
    }

    fn release_mission_lock_if_held(&mut self) {
        if self.coop.we_locked_mission_flag {
            set_mission_flag_byte(0);
            self.coop.we_locked_mission_flag = false;
        }
    }

    fn coop_role_tick(&mut self, local: usize, target_role: u8, my_flags: u8, is_host: bool) {
        let Some(target_hash) = perschar_for_role(target_role) else { return };
        if self.coop.last_target_role == target_role {
            self.coop.role_session = crate::game::SESSION_NO.load(Relaxed);
        } else {
            // Changed by the server (/swap), not our own report coming back: the host's game is to follow it. Left
            // "aligned", it reported the old role at once and undid the swap.
            // (Not by another session: a server that was started again only has the role of its settings, and the host
            // plays on as who they are.)
            let session = crate::game::SESSION_NO.load(Relaxed);
            let same = std::mem::replace(&mut self.coop.role_session, session) == session;
            if is_host && same && self.coop.last_target_role != 0 && target_role != self.coop.reported_role {
                self.coop.host_initial_aligned = false;
            }
            self.coop.reported_role = 0;
            self.coop.last_target_role = target_role;
            self.coop.role_attempts = 0;
            self.coop.switched_model_hash = None;
            self.coop.last_role_check = None;
        }
        if self.coop.last_role_check.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
            return;
        }
        self.coop.last_role_check = Some(Instant::now());

        // Never interfere during cutscenes, loading, active player switch, or while dying.
        if !INTERACTIVE.load(Relaxed) || player_switch_in_progress() {
            return;
        }
        let (h, _) = unsafe { engine::health_and_max(local) };
        if unsafe { engine::death_state(local) } >= g::death_state::DYING || h <= 0.0 {
            return;
        }

        let cur_char = self.native(N_GET_PLAYER_CHARACTER_HASH).map(|n| unsafe {
            cmd::invoke(n, Args::new().u32(0), 1).u32()
        });
        let live_role = cur_char.map(role_for_perschar).unwrap_or(coop_role::NONE);

        // STORY HOST RULE: Never fight the Host's game during an active mission or after initial spawn!
        // If the Host switches Jason <-> Lucia via the character wheel or a mission script, report it
        // to the server so the Partner automatically follows the other protagonist!
        if is_host {
            if live_role == target_role {
                self.coop.host_initial_aligned = true;
                self.coop.role_attempts = 0;
                return;
            }
            if (self.coop.host_initial_aligned || mission_flag_active())
                && live_role != coop_role::NONE
                && self.coop.switched_model_hash.is_none()
            {
                // `last_target_role` stays what the server last said: changed here, the next tick took the old
                // role for a new one and sent this again, every tick until the answer came.
                self.coop.host_initial_aligned = true;
                self.coop.reported_role = live_role;
                if let Ok(mut out) = COOP_ROLE_OUT.lock() {
                    *out = Some((live_role, my_flags));
                }
                self.coop.log.push(format!(
                    "story-coop: Host switched to {} — syncing Partner",
                    coop_role::name(live_role)
                ));
                return;
            }
        }

        if unsafe { engine::ped_vehicle(local) }.is_some() {
            return;
        }
        if cur_char == Some(target_hash) {
            self.coop.role_attempts = 0;
            return;
        }
        let cur_model = unsafe { engine::model_of(local) };
        if let Some(mh) = self.coop.switched_model_hash {
            if cur_model == mh && cur_model != 0 {
                return;
            }
            // Death/respawn or save reload reverted Path-B model back to the original protagonist:
            // clear it so we cleanly re-switch to the assigned protagonist!
            self.coop.switched_model_hash = None;
            self.coop.role_attempts = 0;
        }

        // Path A: Native PersChar ped + PLAYER::_CHANGE_PLAYER_TO_PED (zero scrThread TLS risk).
        if self.coop.role_attempts < 3 {
            self.coop.role_attempts += 1;
            if let Some(target_ped_ptr) = self.resolve_protagonist_ped(local, target_hash) {
                let (pos, heading) = unsafe { (engine::position(local), engine::heading(local)) };
                if let Some(veh) = unsafe { engine::ped_vehicle(target_ped_ptr) } {
                    unsafe { leave_vehicle(target_ped_ptr, veh, true) };
                }
                if self.switch_to(target_ped_ptr) {
                    let n_coll = self.native(N_SET_ENTITY_COLLISION);
                    unsafe {
                        // Hide & disable collision on the old protagonist FIRST so placing the new
                        // protagonist on the exact same safe floor spot never collides or clips into walls.
                        if local != target_ped_ptr {
                            if let Some(old_slot) = engine::Pool::Peds.slot_of(local) {
                                let oh = Handle(engine::script_handle(local));
                                cmd::call(&g::SET_ENTITY_ALPHA, Args::new().handle(oh).i32(0).bool(false), 0);
                                if let Some(nc) = n_coll {
                                    cmd::invoke(nc, Args::new().handle(oh).bool(false).bool(false).bool(false), 0);
                                }
                                engine::set_damage_multipliers(local, &NO_DAMAGE);
                                self.coop.hidden_old_protag = Some((local, old_slot));
                            }
                        }
                        // Always restore visibility, collision, and normal damage on the newly active protagonist
                        // (crucial when swapping back to a protagonist that was previously hidden!).
                        let nh = Handle(engine::script_handle(target_ped_ptr));
                        cmd::call(&g::SET_ENTITY_ALPHA, Args::new().handle(nh).i32(255).bool(false), 0);
                        if let Some(nc) = n_coll {
                            cmd::invoke(nc, Args::new().handle(nh).bool(true).bool(true).bool(false), 0);
                        }
                        engine::set_damage_multipliers(target_ped_ptr, &FULL_DAMAGE);
                        engine::set_ped_position(target_ped_ptr, pos, true);
                        engine::set_ped_heading(target_ped_ptr, heading);
                    }
                    if is_host {
                        self.coop.host_initial_aligned = true;
                    }
                    let name = coop_role::name(target_role);
                    self.coop.log.push(format!("story-coop: switched to native {name} PersChar"));
                    announce(std::iter::once(format!("Playing as {name}")));
                    return;
                }
            }
        }

        // Path B fallback: read PersChar's exact 64-bit model hash from the game's config table.
        if self.coop.role_attempts >= 3 && self.coop.switched_model_hash.is_none() {
            if let Some(n_model) = self.native(N_GET_PERSCHAR_MODEL_NAME) {
                let mh = unsafe { cmd::invoke(n_model, Args::new().u32(target_hash), 1).u64() };
                if mh != 0 && mh != cur_model {
                    self.coop.switched_model_hash = Some(mh);
                    self.model_start(local, Some(mh));
                    if is_host {
                        self.coop.host_initial_aligned = true;
                    }
                    let name = coop_role::name(target_role);
                    self.coop.log.push(format!("story-coop: switching to {name} model {:016x}", mh));
                    announce(std::iter::once(format!("Switching character to {name}...")));
                }
            }
        }
    }

    /// Resolves (or spawns) the live `CPed*` for `target_hash` (`PERSCHAR_JASON` / `PERSCHAR_LUCIA`).
    fn resolve_protagonist_ped(&mut self, local: usize, target_hash: u32) -> Option<usize> {
        let to_live_ped = |h: Handle| -> Option<usize> {
            if h.is_none() {
                return None;
            }
            let ptr = unsafe { cmd::entity_from_handle(h) };
            if ptr != 0 && ptr != local && engine::Pool::Peds.slot_of(ptr).is_some() {
                Some(ptr)
            } else {
                None
            }
        };

        if let (Some(n_ph), Some(n_pp)) = (
            self.native(N_GET_PARTNER_PLAYER_CHARACTER_HASH),
            self.native(N_GET_PARTNER_PED),
        ) {
            let ph = unsafe { cmd::invoke(n_ph, &Args::new(), 1).u32() };
            if ph == target_hash {
                let h = unsafe { cmd::invoke(n_pp, &Args::new(), 2).handle() };
                if let Some(ptr) = to_live_ped(h) {
                    return Some(ptr);
                }
            }
        }

        let n_query = self.native(N_QUERY_PERSCHAR_FROM_HASH)?;
        let n_valid = self.native(N_IS_PERSCHAR_VALID)?;
        let n_ped = self.native(N_GET_PERSCHAR_PED_INDEX)?;
        let pc = unsafe { cmd::invoke(n_query, Args::new().u32(target_hash), 2).handle() };
        if pc.is_none() || !unsafe { cmd::invoke(n_valid, Args::new().handle(pc), 1).bool() } {
            return None;
        }
        let h = unsafe { cmd::invoke(n_ped, Args::new().handle(pc), 2).handle() };
        if let Some(ptr) = to_live_ped(h) {
            return Some(ptr);
        }
        if let Some(n_spawn) = self.native(N_FORCE_SPAWN_PERSCHAR) {
            let _ = unsafe { cmd::invoke(n_spawn, Args::new().handle(pc), 2) };
            let h2 = unsafe { cmd::invoke(n_ped, Args::new().handle(pc), 2).handle() };
            return to_live_ped(h2);
        }
        None
    }

    /// On Story Host: mission-aware AI partner binding.
    /// ONLY binds the AI partner ped when Friend is nearby (<= 150 m) AND the AI partner is actually
    /// active in the mission/nearby (<= 120 m or mission-owned) — never drags a safehouse partner
    /// into a solo Jason/Lucia mission or across Vice City while Friend is roaming!
    fn coop_partner_bind_tick(&mut self, local: usize, my_role: u8, peers: &[Peer]) {
        if same_character_as_partner(my_role) {
            self.release_bound_partner();
            return;
        }
        let host_pos = unsafe { engine::position(local) };
        let partner_role = coop_role::partner(my_role);
        let Some(partner_hash) = perschar_for_role(partner_role) else { return };
        let partner_id = COOP_ROLES.lock().ok().and_then(|m| {
            m.iter()
                .find(|(_, &(r, f))| r == partner_role && f & coop_flags::STORY_HOST == 0)
                .map(|(&id, _)| id)
        });
        let Some(friend) = partner_id
            .and_then(|pid| peers.iter().find(|p| p.id == pid))
            .or_else(|| peers.first())
            .filter(|p| host_pos.distance(p.at) <= 150.0)
        else {
            self.release_bound_partner();
            return;
        };

        let qualifies = |ptr: usize| -> bool {
            let p_pos = unsafe { engine::position(ptr) };
            let near_host = host_pos.distance(p_pos) <= 120.0;
            let script_owned = !unsafe { engine::is_ambient(ptr) };
            near_host || (script_owned && host_pos.distance(p_pos) <= 220.0)
        };

        let mut found: Option<(usize, u32)> = None;
        if let (Some(n_ph), Some(n_pp)) = (
            self.native(N_GET_PARTNER_PLAYER_CHARACTER_HASH),
            self.native(N_GET_PARTNER_PED),
        ) {
            let ph = unsafe { cmd::invoke(n_ph, &Args::new(), 1).u32() };
            if ph == partner_hash {
                let h = unsafe { cmd::invoke(n_pp, &Args::new(), 2).handle() };
                if !h.is_none() {
                    let ptr = unsafe { cmd::entity_from_handle(h) };
                    if let Some(slot) = engine::Pool::Peds.slot_of(ptr) {
                        let is_remote_actor = self.actors.values().any(|a| a.ptr == ptr);
                        if ptr != local && !is_remote_actor && qualifies(ptr) {
                            found = Some((ptr, slot));
                        }
                    }
                }
            }
        }
        if found.is_none() {
            if let (Some(n_q), Some(n_v), Some(n_p)) = (
                self.native(N_QUERY_PERSCHAR_FROM_HASH),
                self.native(N_IS_PERSCHAR_VALID),
                self.native(N_GET_PERSCHAR_PED_INDEX),
            ) {
                let pc = unsafe { cmd::invoke(n_q, Args::new().u32(partner_hash), 2).handle() };
                if !pc.is_none() && unsafe { cmd::invoke(n_v, Args::new().handle(pc), 1).bool() } {
                    let h = unsafe { cmd::invoke(n_p, Args::new().handle(pc), 2).handle() };
                    if !h.is_none() {
                        let ptr = unsafe { cmd::entity_from_handle(h) };
                        if let Some(slot) = engine::Pool::Peds.slot_of(ptr) {
                            let is_remote_actor = self.actors.values().any(|a| a.ptr == ptr);
                            if ptr != local && !is_remote_actor && qualifies(ptr) {
                                found = Some((ptr, slot));
                            }
                        }
                    }
                }
            }
        }

        if found != self.coop.bound_partner_ped {
            self.release_bound_partner();
            if let Some((ptr, slot)) = found {
                self.coop.bound_partner_ped = Some((ptr, slot));
                self.coop.log.push(format!(
                    "story-coop: bound active AI {} ped to friend {:?}",
                    coop_role::name(partner_role),
                    friend.name
                ));
            }
        }

        let Some((partner_ptr, slot)) = self.coop.bound_partner_ped else { return };
        if engine::Pool::Peds.slot_of(partner_ptr) != Some(slot) {
            self.coop.bound_partner_ped = None;
            return;
        }
        let n_coll = self.native(N_SET_ENTITY_COLLISION);
        if !INTERACTIVE.load(Relaxed) && !only_a_menu() {
            unsafe {
                let ph = Handle(engine::script_handle(partner_ptr));
                cmd::call(&g::SET_ENTITY_ALPHA, Args::new().handle(ph).i32(255).bool(false), 0);
                if let Some(nc) = n_coll {
                    cmd::invoke(nc, Args::new().handle(ph).bool(true).bool(true).bool(false), 0);
                }
                engine::set_damage_multipliers(partner_ptr, &FULL_DAMAGE);
            }
            return;
        }

        let n_seat = self.native(N_SET_PED_INTO_VEHICLE);
        unsafe {
            let ph = Handle(engine::script_handle(partner_ptr));
            cmd::call(&g::SET_ENTITY_ALPHA, Args::new().handle(ph).i32(0).bool(false), 0);
            if let Some(nc) = n_coll {
                cmd::invoke(nc, Args::new().handle(ph).bool(false).bool(false).bool(false), 0);
            }
            engine::set_damage_multipliers(partner_ptr, &NO_DAMAGE);

            let host_car = engine::ped_vehicle(local);
            let friend_in_car = friend.vehicle.is_some();
            if let (Some(car), true) = (host_car, friend_in_car) {
                let car_pos = engine::position(car);
                if friend.at.distance(car_pos) < 8.0 && engine::ped_vehicle(partner_ptr) != Some(car) {
                    if let Some(ns) = n_seat {
                        let ch = Handle(engine::script_handle(car));
                        // Always verify passenger capacity and seat availability — calling SET_PED_INTO_VEHICLE
                        // on a nonexistent seat (e.g. 1-seat bike where max == 0) crashes GTA VI!
                        // Scan seats in reverse so Friend's visible puppet keeps front passenger seat 0.
                        let max = cmd::call(&g::GET_VEHICLE_MAX_PASSENGERS, Args::new().handle(ch), 1)
                            .i32()
                            .clamp(0, 15);
                        let seat = (0..max)
                            .rev()
                            .find(|s| cmd::call(&g::IS_VEHICLE_SEAT_FREE, Args::new().handle(ch).i32(*s), 1).bool());
                        if let Some(s) = seat {
                            cmd::invoke(ns, Args::new().handle(ph).handle(ch).i32(s), 0);
                        } else if engine::position(partner_ptr).distance(car_pos) > 3.0 {
                            if let Some(veh) = engine::ped_vehicle(partner_ptr) {
                                if self.coop.last_partner_unseat.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
                                    self.coop.last_partner_unseat = Some(Instant::now());
                                    leave_vehicle(partner_ptr, veh, true);
                                }
                            } else {
                                engine::set_ped_position(partner_ptr, friend.at, true);
                            }
                        }
                    }
                }
            } else if let Some(veh) = engine::ped_vehicle(partner_ptr) {
                // A seated ped ignores set_ped_position in GTA VI — warp it out cleanly first.
                if self.coop.last_partner_unseat.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
                    self.coop.last_partner_unseat = Some(Instant::now());
                    leave_vehicle(partner_ptr, veh, true);
                }
            } else if engine::position(partner_ptr).distance(friend.at) > 0.75 {
                engine::set_ped_position(partner_ptr, friend.at, true);
                engine::set_ped_heading(partner_ptr, friend.heading);
            }
        }
    }

    fn release_bound_partner(&mut self) {
        if let Some((ptr, slot)) = self.coop.bound_partner_ped.take() {
            if engine::Pool::Peds.slot_of(ptr) == Some(slot) {
                let n_coll = self.native(N_SET_ENTITY_COLLISION);
                unsafe {
                    let ph = Handle(engine::script_handle(ptr));
                    cmd::call(&g::SET_ENTITY_ALPHA, Args::new().handle(ph).i32(255).bool(false), 0);
                    if let Some(nc) = n_coll {
                        cmd::invoke(nc, Args::new().handle(ph).bool(true).bool(true).bool(false), 0);
                    }
                    engine::set_damage_multipliers(ptr, &FULL_DAMAGE);
                }
            }
        }
    }

    /// On Story Host: when Partner toggles Stealth Wingman for a solo stealth mission, make Partner's
    /// puppet translucent and non-colliding so Host's stealth guards don't get bumped or alerted.
    fn coop_stealth_wingman_tick(&mut self) {
        let roles = COOP_ROLES.lock().ok().map(|m| m.clone()).unwrap_or_default();
        let n_coll = self.native(N_SET_ENTITY_COLLISION);
        let mut active_stealth: BTreeSet<u8> = BTreeSet::new();

        for (&pid, &(_, flags)) in &roles {
            if flags & coop_flags::STEALTH_WINGMAN == 0 {
                continue;
            }
            let Some(actor) = self.actors.get(&pid).filter(|a| a.live()) else { continue };
            let Some(slot) = engine::Pool::Peds.slot_of(actor.ptr) else { continue };
            active_stealth.insert(pid);
            self.coop.stealth_puppets.insert(pid, (actor.ptr, slot));
            unsafe {
                let ph = Handle(engine::script_handle(actor.ptr));
                cmd::call(&g::SET_ENTITY_ALPHA, Args::new().handle(ph).i32(110).bool(false), 0);
                if let Some(nc) = n_coll {
                    cmd::invoke(nc, Args::new().handle(ph).bool(false).bool(false).bool(false), 0);
                }
                engine::set_damage_multipliers(actor.ptr, &NO_DAMAGE);
            }
        }

        let restore: Vec<(u8, usize, u32)> = self
            .coop
            .stealth_puppets
            .iter()
            .filter(|(pid, _)| !active_stealth.contains(pid))
            .map(|(&pid, &(ptr, slot))| (pid, ptr, slot))
            .collect();
        for (pid, ptr, slot) in restore {
            self.coop.stealth_puppets.remove(&pid);
            if engine::Pool::Peds.slot_of(ptr) == Some(slot) {
                unsafe {
                    let ph = Handle(engine::script_handle(ptr));
                    cmd::call(&g::SET_ENTITY_ALPHA, Args::new().handle(ph).i32(255).bool(false), 0);
                    if let Some(nc) = n_coll {
                        cmd::invoke(nc, Args::new().handle(ph).bool(true).bool(true).bool(false), 0);
                    }
                }
            }
        }
    }

    fn release_all_stealth_puppets(&mut self) {
        let n_coll = self.native(N_SET_ENTITY_COLLISION);
        for (_, (ptr, slot)) in std::mem::take(&mut self.coop.stealth_puppets) {
            if engine::Pool::Peds.slot_of(ptr) == Some(slot) {
                unsafe {
                    let ph = Handle(engine::script_handle(ptr));
                    cmd::call(&g::SET_ENTITY_ALPHA, Args::new().handle(ph).i32(255).bool(false), 0);
                    if let Some(nc) = n_coll {
                        cmd::invoke(nc, Args::new().handle(ph).bool(true).bool(true).bool(false), 0);
                    }
                }
            }
        }
    }

    fn coop_host_mission_tick(&mut self) {
        let active = mission_flag_active();
        // Not the pause menu or the map: taken for a cutscene, closing it brought a friend 120 m away back here.
        let cutscene = !INTERACTIVE.load(Relaxed) && !only_a_menu();
        let wp = engine::waypoint();
        let mut flags = 0u8;
        if active {
            flags |= mission_flags::ACTIVE;
        }
        if cutscene {
            flags |= mission_flags::CUTSCENE;
        }
        let (wx, wy) = match wp {
            Some((x, y)) if x.is_finite() && y.is_finite() => {
                flags |= mission_flags::HAS_WAYPOINT;
                (x, y)
            }
            _ => (0.0, 0.0),
        };
        let (wxi, wyi) = (wx.round() as i32, wy.round() as i32);
        let should_send = match self.coop.last_mission_sent {
            None => true,
            Some((pf, pwx, pwy, at)) => pf != flags || pwx != wxi || pwy != wyi || at.elapsed() >= Duration::from_secs(3),
        };
        if should_send {
            self.coop.last_mission_sent = Some((flags, wxi, wyi, Instant::now()));
            let title = SAVE_SYNC_IN
                .lock()
                .ok()
                .and_then(|g| g.as_ref().map(|(_, _, t)| t.clone()))
                .unwrap_or_default();
            if let Ok(mut out) = MISSION_STATE_OUT.lock() {
                *out = Some((flags, wx, wy, title));
            }
        }
    }

    fn coop_guest_mission_tick(&mut self, local: usize, peers: &[Peer]) {
        let incoming = MISSION_STATE_IN.lock().ok().and_then(|g| g.clone());
        let (host_id, flags, wx, wy) = match incoming {
            Some((hid, f, x, y, _)) => (hid, f, x, y),
            None => {
                // No host: nothing of theirs has "ended" when the next one reports (it moved this player to them).
                self.release_mission_lock_if_held();
                self.coop.host_was_mission = false;
                self.coop.host_was_cutscene = false;
                return;
            }
        };

        let active = flags & mission_flags::ACTIVE != 0;
        let cutscene = flags & mission_flags::CUTSCENE != 0;
        let has_wp = flags & mission_flags::HAS_WAYPOINT != 0;

        // Mission Marker Lock: the story is the Story Host's as long as they are here, not only while they are in a
        // mission: a Partner who had begun one of their own by then went on with it alone, and one of the two failed.
        // (Toggleable in F8 if a store robbery needs mission_flag == 0.)
        let want_lock = COOP_LOCK_MISSIONS.load(Relaxed);
        if want_lock {
            // (Not in a cutscene or a load: that may be a mission of this game about to begin.)
            if !mission_flag_active() && INTERACTIVE.load(Relaxed) {
                set_mission_flag_byte(1);
                if !std::mem::replace(&mut self.coop.we_locked_mission_flag, true) && !self.coop.lock_told {
                    self.coop.lock_told = true;
                    announce(std::iter::once(
                        "The Story Host starts the missions, you play them together. To lead: F8 -> Story Co-op -> Pass Story Host".into(),
                    ));
                }
            }
        } else {
            self.release_mission_lock_if_held();
            let local_m = mission_flag_active();
            if local_m && !self.coop.guest_local_mission_warned {
                self.coop.guest_local_mission_warned = true;
                announce(std::iter::once(
                    "Local mission triggered — only Story Host saves progress! Use /passhost or F8 -> Reunite".into(),
                ));
            } else if !local_m {
                self.coop.guest_local_mission_warned = false;
            }
        }

        // Mirror Host's active waypoint onto Guest's GPS only when Guest is near/playing with Host
        // (so if Guest is roaming Vice City doing robberies, their own GPS stays undisturbed!).
        let near_host = peers
            .iter()
            .find(|p| p.id == host_id)
            .is_some_and(|h| unsafe { engine::position(local) }.distance(h.at) <= 220.0);
        if has_wp && near_host && wx.is_finite() && wy.is_finite() {
            let key = (wx.round() as i32, wy.round() as i32);
            if self.coop.last_applied_wp != Some(key) {
                if let Some(n_wp) = self.native(N_SET_NEW_WAYPOINT) {
                    unsafe { cmd::invoke(n_wp, Args::new().f32(wx).f32(wy), 0) };
                    self.coop.last_applied_wp = Some(key);
                }
            }
        } else if !has_wp {
            self.coop.last_applied_wp = None;
        }

        // Notify Guest when Story Host starts or finishes a mission.
        if active && !self.coop.host_was_mission {
            announce(std::iter::once(
                "The Story Host started a mission: go to them to play it together (F8 -> Reunite)".into(),
            ));
        } else if !active && self.coop.host_was_mission {
            announce(std::iter::once("Story Mission ended — syncing shared save...".to_string()));
        }
        self.coop.host_was_mission = active;

        // Auto-reunite after a Host cutscene ends ONLY if Partner wasn't intentionally roaming far away
        // (i.e., Partner was playing with Host before the cutscene and got left behind by a mission warp!).
        let cutscene_ended = self.coop.host_was_cutscene && !cutscene;
        self.coop.host_was_cutscene = cutscene;
        let hosting_own_roam = AMBIENT_HOST.load(Relaxed) & 0x100 != 0;
        // Nor out of a mission of their own, which failed by it.
        if cutscene_ended && !hosting_own_roam && !self.own_mission() && COOP_AUTO_REUNITE.load(Relaxed) {
            if let Some(host) = peers.iter().find(|p| p.id == host_id) {
                let here = unsafe { engine::position(local) };
                if here.distance(host.at) > 120.0
                    && self.coop.last_reunite.is_none_or(|t| t.elapsed() >= Duration::from_secs(10))
                {
                    self.coop_reunite_with_partner(local, peers);
                }
            }
        }
    }

    pub(super) fn coop_reunite_with_partner(&mut self, local: usize, peers: &[Peer]) {
        let target = {
            let roles = COOP_ROLES.lock().ok();
            let host_id = roles.as_ref().and_then(|m| {
                m.iter()
                    .find(|(_, &(_, f))| f & coop_flags::STORY_HOST != 0)
                    .map(|(&id, _)| id)
            });
            host_id
                .and_then(|hid| peers.iter().find(|p| p.id == hid))
                .or_else(|| peers.first())
                .cloned()
        };
        let Some(partner) = target else {
            announce(std::iter::once("No partner connected to reunite with".to_string()));
            return;
        };
        self.coop.last_reunite = Some(Instant::now());
        let here = unsafe { engine::position(local) };
        if partner.vehicle.is_some() && here.distance(partner.at) <= 120.0 {
            if let Some(car_ptr) = self.cars.get(&partner.id).filter(|c| c.live()).map(|c| c.ptr) {
                self.into_car(local, partner.id);
                if unsafe { engine::ped_vehicle(local) } == Some(car_ptr) {
                    announce(std::iter::once(format!("Reunited in {}'s vehicle", partner.name)));
                    return;
                }
            }
        }
        let dest = Vec3::new(partner.at.x + 1.5, partner.at.y + 1.5, partner.at.z + 0.3);
        if here.distance(dest) <= 35.0 && (dest.z - here.z).abs() <= 3.0 && unsafe { engine::ped_vehicle(local) }.is_none() {
            unsafe {
                engine::set_ped_position(local, dest, true);
                engine::set_ped_heading(local, partner.heading);
            }
            announce(std::iter::once(format!("Reunited with {}", partner.name)));
        } else {
            // Long-distance reunite: stream collision & ground_z via Menu::travel_step so we never fall through the map!
            let msg = self.menu.go(local, here, dest);
            announce(std::iter::once(format!("Reuniting with {}: {msg}", partner.name)));
        }
    }
}

/// Compact Story Co-op status string for the top HUD bar (`dedicated.rs`).
pub(super) fn hud_status_suffix() -> String {
    let (role, flags) = my_role_and_flags();
    if role == coop_role::NONE {
        return String::new();
    }
    let is_host = flags & coop_flags::STORY_HOST != 0;
    let role_str = coop_role::name(role);
    let in_mission = if is_host {
        mission_flag_active()
    } else {
        MISSION_STATE_IN
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|(_, f, _, _, _)| f & mission_flags::ACTIVE != 0))
            .unwrap_or(false)
    };
    let rev = SAVE_SYNC_IN
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|(r, _, _)| *r))
        .unwrap_or(0);
    let mut parts = vec![if is_host {
        format!("{role_str} (Host)")
    } else {
        let own_area = AMBIENT_HOST.load(Relaxed) & 0x100 != 0;
        if own_area {
            format!("{role_str} (Roaming)")
        } else {
            format!("{role_str} (With Host)")
        }
    }];
    if COOP_STEALTH_WINGMAN.load(Relaxed) {
        parts.push("STEALTH".into());
    }
    if in_mission {
        parts.push("MISSION".into());
    }
    if rev > 0 {
        parts.push(format!("Save #{rev}"));
    }
    parts.join(" · ")
}
