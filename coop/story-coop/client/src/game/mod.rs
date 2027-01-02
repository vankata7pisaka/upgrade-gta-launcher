//! The `GameApi` contract between the client core (Agent B) and the game (Agent A).
//!
//! **This file is owned by Agent B** (docs/AGENTS.md §4). Agent A implements the trait in other
//! files under `client/src/game/`. To change the trait, file a board task `B<n> GameApi: ...`.
//! New methods get a default body that returns `None` (or does nothing), so a trait change never
//! breaks Agent A's build.
//!
//! The mock lives in `crate::core::mock` (Agent B's folder).

#[cfg(windows)]
pub mod blips;
#[cfg(windows)]
pub mod dedicated;
#[cfg(windows)]
pub mod fkeys;
#[cfg(windows)]
pub mod menu;
pub mod damage;
pub mod daytime;
pub mod keys;
pub mod loan;
pub mod mem;
#[cfg(windows)]
pub mod own_tls;
pub mod parked;
pub mod pause;
pub mod puppet;
pub mod real;
pub mod standing;
pub mod track;
pub mod trace;
pub mod vehicle;

pub use revived_proto::{AmbientEntity, PlayerState, Story};

/// The local player's life as the game-frame tick last read it (A74 death sync): bits 0..7 health
/// in percent (0..=100), bit 8 dead/dying, bit 15 valid. Written by `dedicated`, read by `real`.
pub static LOCAL_LIFE: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0);
pub const LIFE_DEAD: u16 = 1 << 8;
/// The local player's 64-bit model hash (A77), written by `dedicated`, sent as its low 32 bits.
pub static LOCAL_MODEL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// The local player's held weapon hash (0 = none) and aiming bit (A78), written by `dedicated`,
/// sent in PlayerState.weapon / flags::AIMING: bits 0..32 weapon, bit 32 aiming, bit 63 valid.
/// A105: the local aim, set while aiming: bit 63 valid, bits 16..48 yaw (f32 bits, heading convention),
/// bits 0..8 the pitch byte (0 = unknown, else 128 + degrees * 1.4).
pub static LOCAL_AIM: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub fn pitch_byte(pitch_rad: f32) -> u8 {
    (128.0 + pitch_rad.to_degrees().clamp(-89.0, 89.0) * 1.4).round().clamp(1.0, 255.0) as u8
}
pub fn pitch_of(byte: u8) -> Option<f32> {
    (byte != 0).then(|| ((byte as f32 - 128.0) / 1.4).to_radians())
}
/// A102: state flag bits used until the protocol names them (B116).
pub const FLAG_CLIMBING: u16 = 1 << 9;
pub const FLAG_CROUCHING: u16 = 1 << 10;
/// A100: the server's game clock from its last `Event::Clock`: `(count << 16) | minutes`, 0 = none yet.
pub static SERVER_CLOCK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// When it came in (µs, the client clock): a game that is loading looks at it much later.
pub static SERVER_CLOCK_AT_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Which session this is, counted up at each join. The game side looks 2 to 7 times a second and can miss the moment
/// between two sessions: what it had told the last one it then never told this one.
pub static SESSION_NO: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// Story Co-op, on the Story Host: their game's time of day, as minutes since midnight plus 1, when newly read (0: not
/// read since the session took it). It is the one everyone has.
pub static HOST_CLOCK: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
pub static LOCAL_WEAPON: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// A96 test switch (command file `strict on|off`): the old rule, where any
/// camera but the gameplay one means "not in the world".
pub static IN_WORLD_STRICT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// A78/B103: shots the local player fired (origin, direction, weapon), filled by the game, sent as
/// Event::Shot by the session.
pub static LOCAL_SHOTS: std::sync::Mutex<Vec<([f64; 3], [f32; 3], u32)>> = std::sync::Mutex::new(Vec::new());
/// A78/B103: shots other players fired (shooter id, origin, direction, weapon), filled by the
/// session from Event::Shot, played by the game on the shooter's body.
pub static REMOTE_SHOTS: std::sync::Mutex<Vec<(u8, [f64; 3], [f32; 3], u32)>> = std::sync::Mutex::new(Vec::new());
/// A79: hits the local player's shots did to other players' bodies (target id, damage in the
/// game's health units), filled by the game, to be sent as Event::Hit by the session (B108).
pub static LOCAL_HITS: std::sync::Mutex<Vec<(u8, u16)>> = std::sync::Mutex::new(Vec::new());
/// A79: hits other players report on us (shooter id, damage), filled by the session from
/// Event::Hit (B108), applied to the local player by the game.
pub static REMOTE_HITS: std::sync::Mutex<Vec<(u8, u16)>> = std::sync::Mutex::new(Vec::new());
/// A80/B111: outfits of ambient peds the host reported (key, items), each sent once by the host's
/// game; the session sends them as an ambient-outfit event (B111).
pub static AMBIENT_OUTFITS_OUT: std::sync::Mutex<Vec<(u16, Vec<[u32; 2]>)>> = std::sync::Mutex::new(Vec::new());
/// A114: vehicle part states to send: (key, [doors open, doors broken, tyres burst, windows gone, body health / 4, engine health / 4]); key 0 is
/// the car the local player sits in, any other key one of our ambient vehicles (world host).
pub static VEHICLE_STATUS_OUT: std::sync::Mutex<Vec<(u16, [u8; 6])>> = std::sync::Mutex::new(Vec::new());
/// A114: vehicle part states received: (player id or 0 for the host's ambient vehicle, key, bits).
pub static VEHICLE_STATUS_IN: std::sync::Mutex<Vec<(u8, u16, [u8; 6])>> = std::sync::Mutex::new(Vec::new());
/// A116: what our ambient peds do with a gun, for the players who follow us (key, weapon, target player,
/// flags, shot counter), and what the host we follow sent about its peds.
pub static AMBIENT_COMBAT_OUT: std::sync::Mutex<Vec<(u16, u32, u8, u8, u8)>> = std::sync::Mutex::new(Vec::new());
pub static AMBIENT_COMBAT_IN: std::sync::Mutex<Vec<(u16, u32, u8, u8, u8)>> = std::sync::Mutex::new(Vec::new());
/// A114: the parts fitted to vehicles, to send (key 0 = the car we sit in, else our ambient vehicle as a host)
/// and received (player id or 0 for the host's ambient vehicle, key, item hashes).
pub static VEHICLE_LOOK_OUT: std::sync::Mutex<Vec<(u16, Vec<u32>)>> = std::sync::Mutex::new(Vec::new());
pub static VEHICLE_LOOK_IN: std::sync::Mutex<Vec<(u8, u16, Vec<u32>)>> = std::sync::Mutex::new(Vec::new());
/// A116: our wanted level when it is due to be sent, and other players' (player id, level).
pub static WANTED_OUT: std::sync::Mutex<Option<u8>> = std::sync::Mutex::new(None);
pub static WANTED_IN: std::sync::Mutex<Vec<(u8, u8)>> = std::sync::Mutex::new(Vec::new());
/// A113: the title's weather here (previous type, next type, blend 0..1), read by the game side every second.
pub static LOCAL_WEATHER: std::sync::Mutex<Option<(u32, u32, f32)>> = std::sync::Mutex::new(None);
/// A113: the weather authority's weather, waiting for the game side to set it.
pub static WEATHER_IN: std::sync::Mutex<Option<(u32, u32, f32)>> = std::sync::Mutex::new(None);
/// A110: copies of the host's ambient peds that died on this client (keys), for the session to report.
/// A123: world objects that broke / were looted here (model, place, state bits), for the session to send; and
/// the ones other players reported, for the game side to apply.
/// A137: chat lines (and server commands such as `/passive on`) the game wants sent; drained by the session.
pub static CHAT_OUT: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
/// A137: the newest chat lines for the F8 menu: (sender id, 0 = the server; text), oldest first, at most 8.
pub static CHAT_LINES: std::sync::Mutex<std::collections::VecDeque<(u8, String)>> =
    std::sync::Mutex::new(std::collections::VecDeque::new());
/// A137: each player's PvP state from the server (Event::PvpState): id -> (flags, team). Ours included.
pub static PVP_IN: std::sync::Mutex<std::collections::BTreeMap<u8, (u8, u8)>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());
/// How far behind the server's clock the host's world is drawn here (the host's player and its traffic alike).
pub static WORLD_DELAY_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(100_000);
/// A137: our player id on the server (0 = not joined).
pub static LOCAL_ID: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
/// Story Co-op: server-assigned protagonist roles: `player_id -> (coop_role::*, coop_flags::*)`.
pub static COOP_ROLES: std::sync::Mutex<std::collections::BTreeMap<u8, (u8, u8)>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());
/// Story Co-op: outgoing role/flag update from client `(role, flags)` (Host native switch / Stealth Wingman).
pub static COOP_ROLE_OUT: std::sync::Mutex<Option<(u8, u8)>> = std::sync::Mutex::new(None);
/// Story Co-op: outgoing mission state from Story Host `(flags, wx, wy, title)`.
pub static MISSION_STATE_OUT: std::sync::Mutex<Option<(u8, f32, f32, String)>> = std::sync::Mutex::new(None);
/// Story Co-op: incoming mission state from Story Host `(host_id, flags, wx, wy, title)`.
pub static MISSION_STATE_IN: std::sync::Mutex<Option<(u8, u8, f32, f32, String)>> = std::sync::Mutex::new(None);
/// Story Co-op 0.9.0: mission markers, the objective, car radio, doors and cutscenes: to send, and come in (who says
/// it, 0 = the server).
pub static STORY_OUT: std::sync::Mutex<Vec<Story>> = std::sync::Mutex::new(Vec::new());
pub static STORY_IN: std::sync::Mutex<Vec<(u8, Story)>> = std::sync::Mutex::new(Vec::new());

/// Upgrade GT(a): who came and went ("Player: Gosheto joined"), for the line at the bottom of the screen (the
/// objective line, while the game has nothing of its own there: `together::words`). At most 16 wait.
pub static NOTICES: std::sync::Mutex<std::collections::VecDeque<String>> =
    std::sync::Mutex::new(std::collections::VecDeque::new());

/// Puts `text` in [`NOTICES`].
pub fn notice(text: String) {
    if let Ok(mut q) = NOTICES.lock() {
        if q.len() == 16 {
            q.pop_front();
        }
        q.push_back(text);
    }
}
/// Most waiting for a game that is loading. Doors are the only ones there can be many of.
const MAX_STORY_INBOX: usize = 256;

/// The newer word is about the same thing: nobody needs the older one any more.
fn story_replaces(new: &Story, old: &Story) -> bool {
    match (new, old) {
        (Story::Marks(_), Story::Marks(_)) | (Story::Objective { .. }, Story::Objective { .. }) | (Story::Scene(_), Story::Scene(_)) => true,
        (Story::Radio(a), Story::Radio(b)) => a.car == b.car,
        (Story::Door(a), Story::Door(b)) => a.model == b.model && a.at == b.at,
        (Story::Board(_), Story::Board(_)) => true,
        (Story::Part(a), Story::Part(b)) => a.scene == b.scene && a.name == b.name,
        _ => false,
    }
}

/// Puts a story message where the game side picks it up.
pub fn story_in(id: u8, what: Story) {
    if let Ok(mut q) = STORY_IN.lock() {
        // (Two friends getting into cars are two things.)
        q.retain(|(who, old)| !(story_replaces(&what, old) && (*who == id || what.from_host_only())));
        if q.len() >= MAX_STORY_INBOX {
            let door = q.iter().position(|(_, s)| matches!(s, Story::Door(_))).unwrap_or(0);
            q.remove(door);
        }
        q.push((id, what));
    }
}

/// Hands a story message to the session. One about the same thing that hasn't gone out yet is left out.
pub fn story_out(what: Story) {
    if let Ok(mut q) = STORY_OUT.lock() {
        q.retain(|old| !story_replaces(&what, old));
        if q.len() < MAX_STORY_INBOX {
            q.push(what);
        }
    }
}

/// The session is over: nothing of the host's story stays on the screen, and nothing meant for it goes to the next one.
pub fn story_over() {
    if let Ok(mut q) = STORY_OUT.lock() {
        q.clear();
    }
    if let Ok(mut q) = STORY_IN.lock() {
        q.clear();
    }
    story_in(0, Story::Marks(Vec::new()));
    story_in(0, Story::Objective { text: String::new(), shown: false });
    story_in(0, Story::Scene(Default::default()));
}
/// Story Co-op: latest shared save revision announced by server `(revision, sync_port, title)`.
pub static SAVE_SYNC_IN: std::sync::Mutex<Option<(u32, u16, String)>> = std::sync::Mutex::new(None);
/// Story Co-op: human-readable save sync status for F8 menu / HUD.
pub static SAVE_SYNC_STATUS: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
/// Story Co-op: whether Guest automatically reunites with Host after cutscenes/mission warps.
pub static COOP_AUTO_REUNITE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
/// Story Co-op: the Story Host's cutscenes play on this screen too.
pub static COOP_SHARED_SCENES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
/// Story Co-op: lock Story Mission markers on non-Host Partner while Story Host is in a mission.
pub static COOP_LOCK_MISSIONS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
/// Story Co-op: Stealth Wingman mode (hides Partner puppet from NPC aggro during solo stealth missions).
pub static COOP_STEALTH_WINGMAN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Story Co-op: one-shot request to upload (Host) or re-sync (Guest) the shared save immediately.
pub static COOP_SAVE_NOW_REQ: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Story Co-op: one-shot request from F8 menu to reunite with partner.
pub static COOP_REUNITE_REQ: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Story Co-op: one-shot request from F8 menu to Pass Story Host ("Pass the Torch") to Partner.
/// Upgrade GT(a): the Story Host asked to pass the mission that is on (F8).
pub static COOP_SKIP_MISSION_REQ: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub static COOP_PASSHOST_REQ: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Story Co-op: set by game thread after triggering autosave; save_watcher uploads first, THEN sends /passhost!
pub static COOP_PASSHOST_UPLOAD_FIRST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Story Co-op: one-shot notification lines from background save sync to show as in-game toast.
pub static COOP_ALERTS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
/// The velocity of the car the local player is in, as the game has it, and when it was read. Written by `dedicated`.
pub static LOCAL_CAR_VEL: std::sync::Mutex<Option<([f32; 3], std::time::Instant)>> = std::sync::Mutex::new(None);
pub static OBJECTS_OUT: std::sync::Mutex<Vec<(u32, [f32; 3], u8)>> = std::sync::Mutex::new(Vec::new());
pub static OBJECTS_IN: std::sync::Mutex<Vec<(u32, [f32; 3], u8)>> = std::sync::Mutex::new(Vec::new());
pub static AMBIENT_KILLS_OUT: std::sync::Mutex<Vec<(u16, u8)>> = std::sync::Mutex::new(Vec::new());
/// A110: as host, peds of ours (keys) whose copy died on another client: the game kills them.
pub static AMBIENT_KILLS_IN: std::sync::Mutex<Vec<(u16, u8)>> = std::sync::Mutex::new(Vec::new());
/// A80/B111: the host's ambient ped outfits by key, filled by the session; cleared on a host change.
pub static AMBIENT_OUTFITS_IN: std::sync::Mutex<std::collections::BTreeMap<u16, Vec<[u32; 2]>>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());
/// The local player's outfit items `[hash, variant]` (A77), refreshed by `dedicated`; the session
/// sends it when it changes and every 10 s.
pub static LOCAL_OUTFIT: std::sync::Mutex<Vec<[u32; 2]>> = std::sync::Mutex::new(Vec::new());
/// Remote players' outfits by player id (A77), filled by the session from `Event::Outfit`.
pub static REMOTE_OUTFITS: std::sync::Mutex<std::collections::BTreeMap<u8, Vec<[u32; 2]>>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());
pub const LIFE_VALID: u16 = 1 << 15;

/// Handle for a remote player's puppet ped, handed out by [`GameApi::puppet_create`].
/// Opaque to the core: Agent A decides what the number means.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PuppetId(pub u32);

/// The active camera, read once a frame, for name tags and distance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    /// Camera position, world metres.
    pub pos: [f64; 3],
    /// View-projection matrix, **camera-relative** (the camera's translation removed, so f32 keeps
    /// its precision far from the origin). Row-major, row-vector convention as in Direct3D:
    /// `clip = [x - pos.x, y - pos.y, z - pos.z, 1] * view_proj`.
    pub view_proj: [[f32; 4]; 4],
}

impl Camera {
    /// Projects a world point to normalised screen coordinates: `[0, 0]` top-left, `[1, 1]`
    /// bottom-right. Points off screen give values outside 0..1 (useful for edge arrows).
    /// `None` if the point is behind the camera.
    pub fn project(&self, world: [f64; 3]) -> Option<[f32; 2]> {
        let rel = [
            (world[0] - self.pos[0]) as f32,
            (world[1] - self.pos[1]) as f32,
            (world[2] - self.pos[2]) as f32,
            1.0,
        ];
        let m = &self.view_proj;
        let mut clip = [0.0f32; 4];
        for (col, out) in clip.iter_mut().enumerate() {
            *out = (0..4).map(|row| rel[row] * m[row][col]).sum();
        }
        if clip[3] <= 1e-6 {
            return None;
        }
        let ndc_x = clip[0] / clip[3];
        let ndc_y = clip[1] / clip[3];
        Some([(ndc_x + 1.0) * 0.5, (1.0 - ndc_y) * 0.5])
    }

    /// Straight-line distance from the camera, metres.
    pub fn distance(&self, world: [f64; 3]) -> f64 {
        let d = [world[0] - self.pos[0], world[1] - self.pos[1], world[2] - self.pos[2]];
        (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
    }
}

/// Everything the client core needs from the game.
///
/// **Every method is called on the game thread**, from the core's once-a-frame tick, and must be
/// cheap: the whole tick has a 0.3 ms budget. Readers return `None` when the value can't be read
/// right now (loading, menus, a pointer not set up yet) rather than guessing.
pub trait GameApi {
    /// Called once a frame before anything else. False = not in the world (loading, title
    /// screen); the core then skips the rest of the frame.
    fn in_world(&self) -> bool;

    /// Not [`GameApi::in_world`], but only because a menu is up (the pause menu, the map): the player still stands in
    /// the world, the game makes frames, and the others go on seeing them and being seen.
    fn in_menu(&self) -> bool {
        false
    }

    /// The local player's state, as it goes on the wire (docs/protocol.md `PlayerState`).
    fn local_state(&self) -> Option<PlayerState>;

    /// [`GameApi::local_state`], and when the game had it so (µs, the client clock): nothing in a game moves between
    /// two of its frames, and they are further apart than our ticks. `None`: not known, so now.
    fn local_sample(&self) -> Option<(PlayerState, Option<u64>)> {
        self.local_state().map(|s| (s, None))
    }

    /// The active camera, for name tags.
    fn camera(&self) -> Option<Camera>;

    /// Where a world point sits on the pause map, in normalised screen coordinates (as
    /// [`Camera::project`]). `None` if the map is closed.
    fn map_to_screen(&self, world: [f64; 3]) -> Option<[f32; 2]>;

    /// Creates (or borrows) a ped for a remote player. `model` is a ped model hash; 0 = default.
    /// `None` if it can't be done this frame; the core retries on a later frame.
    fn puppet_create(&mut self, model: u32) -> Option<PuppetId>;

    /// Drives a puppet towards `state`. `dt` is seconds since the last call for this puppet.
    /// An unknown or removed id is ignored.
    fn puppet_apply(&mut self, id: PuppetId, state: &PlayerState, dt: f32);

    /// Removes a puppet (or hands a borrowed ped back). An unknown id is ignored.
    fn puppet_remove(&mut self, id: PuppetId);

    /// Applies the server's world state. `None` leaves that part as it is.
    /// `clock_minutes` is minutes since midnight (0..1440); `weather` is a weather type hash.
    fn set_world(&mut self, clock_minutes: Option<u32>, weather: Option<u32>);

    /// B99/A80: the ambient host changed. `host` is its player id (0 = nobody, ambient sync off);
    /// `is_me` = we are the host now: keep our own traffic and report it. Otherwise, with a host,
    /// hide our own ambient population near players and show the host's (`ambient_apply`).
    fn ambient_host(&mut self, _host: u8, _is_me: bool) {}

    /// B99/A80: what the others are to hear of the ambient world, each with when the game had it so (µs, the client
    /// clock). As the host: a full report of our vehicles and peds near any player (nearest first) when `full`, and in
    /// between, when `near`, where the moving ones near a player are by now. Not the host: the host's cars that this
    /// player runs at the moment (flagged LOAN), or has just given back. A game that knows its own frames hands out what
    /// each one had, whatever `near` says, and the full report with one of the next. `key` must be stable while the
    /// entity exists.
    fn ambient_out(&mut self, _full: bool, _near: bool, _now_us: u64) -> Vec<(u64, Vec<AmbientEntity>)> {
        Vec::new()
    }

    /// B99/A80, not the host: one relay message of the host's entities near us (up to 36 per relay,
    /// in messages of 12, all with the same `server_time_us`). An entity no message has carried for
    /// ~1 s is gone. Called on the tick thread, as the messages arrive.
    fn ambient_apply(&mut self, _server_time_us: u64, _entities: &[AmbientEntity]) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity_camera() -> Camera {
        let mut m = [[0.0f32; 4]; 4];
        // x -> x, y -> y, z (forward) -> w: a simple perspective with the camera looking down +z.
        m[0][0] = 1.0;
        m[1][1] = 1.0;
        m[2][3] = 1.0;
        Camera { pos: [1000.0, 2000.0, 30.0], view_proj: m }
    }

    #[test]
    fn project_centre_edges_and_behind() {
        let cam = identity_camera();
        assert_eq!(cam.project([1000.0, 2000.0, 40.0]), Some([0.5, 0.5]));
        let up_left = cam.project([990.0, 2010.0, 40.0]).unwrap();
        assert_eq!(up_left, [0.0, 0.0]);
        assert!(cam.project([1000.0, 2000.0, 20.0]).is_none());
        let off = cam.project([1030.0, 2000.0, 40.0]).unwrap();
        assert!(off[0] > 1.0);
    }

    #[test]
    fn distance_is_euclidean() {
        let cam = identity_camera();
        assert_eq!(cam.distance([1003.0, 2004.0, 30.0]), 5.0);
    }
}
