//! A92: probes for the README's grey areas. Off by default; runner jobs only (`REVIVED_GREY=...`).
//!
//! What each mode measures comes from reading the 1.0.2.1 handlers with `tools/analysis/natdis.py`
//! (docs/findings/a92-grey-areas.md). Addresses are RVAs in `game_scarlett_master.exe` 1.0.2.1.
//!
//! - `aim`: from 14 s in the world, bodies get `TASK_GO_TO_COORD_WHILE_AIMING_AT_COORD` instead of the
//!   nav task: they walk to 3.5 m in front of the local player aiming at it, and from 45 s aim at a point
//!   to the side. Logs task/weapon state natives for the first body.
//! Also the opt-in real use (A91): `REVIVED_AIM_TASK=1` gives an aiming player's body this task, aimed 20 m
//! along the player's heading, in place of the nav task.
//! - `density`: logs the per-frame density multipliers as the game left them at the start of our tick,
//!   then 30-60 s calls the density natives with 0 every tick, 60-90 s sets the title's own persistent
//!   override instead, then restores it. Pool sizes are logged all along.
//! - `paint`: logs `_GET_VEHICLE_CUSTOMIZATION_VALUE_BY_KEY` for keys 0..120 on the three nearest cars.
use super::*;

pub(super) const N_GO_TO_COORD_WHILE_AIMING_AT_COORD: u64 = 0xC7A4_753F_EECE_A54C;
const N_SET_VEHICLE_DENSITY_THIS_FRAME: u64 = 0x03D8_4ECC_9F9C_8B14;
const N_SET_PED_DENSITY_THIS_FRAME: u64 = 0x20E1_0293_D13A_DD21;
const N_SET_SCENARIO_PED_DENSITY_THIS_FRAME: u64 = 0x5E3F_C767_85AA_9EBC;
const N_SET_AMBIENT_PED_DENSITY_THIS_FRAME: u64 = 0x1DF5_91DA_54F2_AAC0;
const N_GET_VEHICLE_CUSTOMIZATION_VALUE_BY_KEY: u64 = 0x5F92_5840_40AF_FA8B;

/// Per-frame multipliers (f32, 1.0 = unset; the game resets them every frame).
const RANDOM_VEHICLE_MULT: u32 = 0x0a4a_7d14;
const PARKED_VEHICLE_MULT: u32 = 0x0a4a_7d20;
const PED_MULT: u32 = 0x06dd_5880;
const AMBIENT_PED_MULT: u32 = 0x06dd_5888;
const SCENARIO_PED_MULT: u32 = 0x06dd_588c;
/// The title's persistent override, applied by the vehicle reset (0x95c690) right after it resets:
/// if the i32 is non-zero, the two f32 (random, parked) are min-ed into this frame's multipliers.
const OVERRIDE_ON: u32 = 0x0a21_0c54;
const OVERRIDE_RANDOM: u32 = 0x0a21_0c68;
const OVERRIDE_PARKED: u32 = 0x0a21_0c6c;

/// Set while the aim test runs: (handler, aim point, where the body goes).
pub(super) static AIM: Mutex<Option<(usize, Vec3, Option<Vec3>)>> = Mutex::new(None);

#[derive(Default)]
pub(super) struct Grey {
    pub log: Vec<String>,
    last: Option<Instant>,
    phase: u8,
    saved: Option<(i32, f32, f32)>,
    paint_done: bool,
    watch_last: Option<Instant>,
    give_listed: bool,
    give_step: usize,
    giving: Option<(u32, Instant)>,
    give_check: Option<(u32, Instant)>,
    /// A long watch warp waiting for ground at the target: (target, first try).
    watch_travel: Option<(Vec3, Instant)>,
}

fn mode() -> &'static str {
    static MODE: OnceLock<String> = OnceLock::new();
    MODE.get_or_init(|| std::env::var("REVIVED_GREY").unwrap_or_default())
}

/// Probe time at which `aim` switches bodies to the aim task (REVIVED_GREY_AIM_AT, default 14 s).
fn aim_from() -> f32 {
    static AT: OnceLock<f32> = OnceLock::new();
    *AT.get_or_init(|| std::env::var("REVIVED_GREY_AIM_AT").ok().and_then(|v| v.parse().ok()).unwrap_or(14.0))
}

unsafe fn f(rva: u32) -> f32 {
    crate::game::mem::read(viper_rt::link::game_addr(rva))
}

unsafe fn put_f(rva: u32, v: f32) -> bool {
    crate::game::mem::write_bytes(viper_rt::link::game_addr(rva), &v.to_le_bytes())
}

impl World {
    /// The aim task for one body, in place of the nav task. Layout read from the handler (13 cells):
    /// ped, go-to xyz, aim xyz, move blend ratio, f32 -> task+0x234, i32 -> task+0x268,
    /// flags (u16, 0x40 = use the next cell) -> task+0x280, u32 -> task+0x250, optional entity
    /// (go-to relative to it; zero = none).
    pub(super) unsafe fn grey_aim_task(handler: usize, body: Handle, goal: Vec3, at: Vec3, gait: f32) {
        cmd::invoke(
            handler,
            Args::new().handle(body).vec3(goal).vec3(at).f32(gait).f32(0.5).i32(0).i32(0).u32(0).handle(Handle([0, 0])),
            0,
        );
    }

    /// A93 viewer step (REVIVED_TEST_WATCH="name@from-to,..."): keeps the local player 4.5 m from the
    /// named player's body, facing it, so screenshots show what this client makes of that player.
    fn watch(&mut self, local: usize, t: f32, peers: &[(u8, String, Vec3)]) -> bool {
        // A118 tests: REVIVED_TEST_WATCH_OFF=1 starts with the step off, so a script can turn it on later
        // (`watch on`) to bring this player to the named one once.
        static START_OFF: OnceLock<()> = OnceLock::new();
        START_OFF.get_or_init(|| {
            if std::env::var("REVIVED_TEST_WATCH_OFF").is_ok_and(|v| v == "1") {
                crate::game::dedicated::TEST_WATCH_OFF.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        });
        if crate::game::dedicated::TEST_WATCH_OFF.load(std::sync::atomic::Ordering::Relaxed) {
            return false;
        }
        static PLAN: OnceLock<Vec<(String, f32, f32)>> = OnceLock::new();
        let plan = PLAN.get_or_init(|| {
            std::env::var("REVIVED_TEST_WATCH")
                .unwrap_or_default()
                .split(',')
                .filter_map(|e| {
                    let (name, span) = e.trim().split_once('@')?;
                    let (a, b) = span.split_once('-')?;
                    Some((name.to_string(), a.parse().ok()?, b.parse().ok()?))
                })
                .collect()
        });
        if plan.is_empty() {
            return false;
        }
        let Some((name, _, _)) = plan.iter().find(|(_, a, b)| t >= *a && t < *b) else { return true };
        // A pending long warp runs every tick, as the menu's long teleport does: the collision request
        // has to be repeated each frame (a93-03: asked once a second, ground never came in 120 s; the
        // menu's every-tick request landed the same 3.9 km trip in 0.2 s). After 8 s without ground,
        // warp blind (a93-01 landed that way; a93-02 fell through and the game put us back, so the
        // next watch step simply tries again).
        if let Some((to, since)) = self.grey.watch_travel {
            unsafe {
                engine::request_collision_at(to);
                let ground = engine::ground_z(Vec3::new(to.x, to.y, to.z + 3.0)).filter(|z| (z - to.z).abs() <= 6.0);
                let waited = since.elapsed().as_secs_f32();
                match ground {
                    Some(z) => {
                        engine::set_ped_position(local, Vec3::new(to.x, to.y, z + 0.2), true);
                        self.grey.log.push(format!("grey watch: t={t:.0}s {name} long warp landed after {waited:.1} s"));
                    }
                    None if waited >= 8.0 => {
                        engine::set_ped_position(local, Vec3::new(to.x, to.y, to.z + 0.5), true);
                        self.grey.log.push(format!("grey watch: t={t:.0}s {name} no ground in {waited:.0} s, warped blind"));
                    }
                    None => return true,
                }
            }
            self.grey.watch_travel = None;
            self.grey.watch_last = Some(Instant::now() - Duration::from_secs(3));
            return true;
        }
        if self.grey.watch_last.is_some_and(|l| l.elapsed() < Duration::from_secs(4)) {
            return true;
        }
        self.grey.watch_last = Some(Instant::now());
        let Some((_, _, at)) = peers.iter().find(|(_, n, _)| n == name) else {
            self.grey.log.push(format!("grey watch: t={t:.0}s {name} not in the session"));
            return true;
        };
        unsafe {
            let here = engine::position(local);
            let (mut dx, mut dy) = (here.x - at.x, here.y - at.y);
            let d = (dx * dx + dy * dy).sqrt();
            if !(0.5..60.0).contains(&d) {
                (dx, dy) = (1.0, 0.0);
            } else {
                (dx, dy) = (dx / d, dy / d);
            }
            // Tester, c93-71 m11-12: at 4.5 m the watcher landed in the shop next door (the spot is on the line
            // towards where it stood, walls or not). 2.2 m stays in the same room.
            let moved = !(1.0..4.0).contains(&d) || (here.z - at.z).abs() > 3.0;
            if moved {
                let to = Vec3::new(at.x + dx * 2.2, at.y + dy * 2.2, at.z + 0.3);
                if d > 60.0 {
                    // A long way: hand it to the every-tick pending warp above.
                    engine::request_collision_at(to);
                    self.grey.watch_travel = Some((to, Instant::now()));
                    self.grey.log.push(format!("grey watch: t={t:.0}s {name} {d:.0} m away, long warp pending"));
                    return true;
                }
                engine::set_ped_position(local, to, true);
            }
            // Forward is (-sin h, cos h); face the body.
            engine::set_ped_heading(local, dx.atan2(-dy));
            let idle = self.native(0xE140_157F_368C_1995).map(|n| cmd::invoke(n, &Args::new(), 1).bool());
            if moved || idle != Some(false) {
                self.grey.log.push(format!("grey watch: t={t:.0}s {name} dist={d:.1} moved={moved} idle_cam={idle:?}"));
            }
        }
        true
    }

    /// A93 (REVIVED_TEST_GIVE="hash@t,hash@t"): at probe time t, put that weapon into the local
    /// player's inventory and draw it, the way bodies are armed (A78). Logs what the game then holds.
    fn give_test(&mut self, local: usize, t: f32) {
        static PLAN: OnceLock<Vec<(u32, f32)>> = OnceLock::new();
        let plan = PLAN.get_or_init(|| {
            std::env::var("REVIVED_TEST_GIVE")
                .unwrap_or_default()
                .split(',')
                .filter_map(|e| {
                    let (h, at) = e.trim().split_once('@')?;
                    Some((u32::from_str_radix(h.trim_start_matches("0x"), 16).ok()?, at.parse().ok()?))
                })
                .collect()
        });
        if plan.is_empty() {
            return;
        }
        unsafe {
            if !self.grey.give_listed {
                self.grey.give_listed = true;
                let names: Vec<String> = engine::weapon_items()
                    .iter()
                    .filter_map(|e| engine::text(e.name_label).map(|n| format!("{:08x}:{n}", e.hash)))
                    .collect();
                for chunk in names.chunks(45) {
                    self.grey.log.push(format!("grey give: weapons {}", chunk.join(", ")));
                }
            }
            let step = self.grey.give_step;
            if let Some((hash, pending)) = self.grey.giving {
                let inv = engine::inventory(local);
                let item = if inv == 0 { 0 } else { engine::find_item(inv, hash) };
                if item != 0 {
                    if engine::weapons_enabled(local) == Some(false) {
                        engine::enable_weapons(local);
                    }
                    let drawn = engine::draw_item(local, item);
                    self.grey.giving = None;
                    self.grey.give_check = Some((hash, Instant::now()));
                    self.grey.log.push(format!("grey give: t={t:.0}s {hash:08x} in the inventory after {:.1} s, draw={drawn}", pending.elapsed().as_secs_f32()));
                } else if pending.elapsed() > Duration::from_secs(6) {
                    self.grey.giving = None;
                    self.grey.log.push(format!("grey give: t={t:.0}s {hash:08x} never appeared in the inventory (6 s)"));
                }
            } else if let Some((hash, at)) = self.grey.give_check.filter(|(_, at)| at.elapsed() >= Duration::from_secs(4)) {
                let _ = at;
                self.grey.give_check = None;
                self.grey.log.push(format!("grey give: {hash:08x} 4 s later the local player holds {:#x}", engine::held_weapon(local) as u64 & 0x1_ffff_ffff));
            } else if let Some(&(hash, at)) = plan.get(step).filter(|(_, at)| t >= *at) {
                let _ = at;
                self.grey.give_step += 1;
                let inv = engine::inventory(local);
                let known = engine::weapon_exists(hash);
                let had = inv != 0 && engine::find_item(inv, hash) != 0;
                let given = inv != 0 && (had || engine::give_items(inv, hash, 1));
                self.grey.log.push(format!("grey give: t={t:.0}s {hash:08x} known={known} had={had} give={given} holding={:#x}", engine::held_weapon(local) as u64 & 0x1_ffff_ffff));
                if given {
                    self.grey.giving = Some((hash, Instant::now()));
                }
            }
        }
    }

    pub(super) fn probe_grey(&mut self, local: usize, since: Option<Instant>, peers: &[(u8, String, Vec3)]) {
        // A91/A105 (on unless REVIVED_AIM_TASK=0): the handler the body loop uses while a player aims.
        static AIM_TASK: OnceLock<bool> = OnceLock::new();
        if *AIM_TASK.get_or_init(|| std::env::var("REVIVED_AIM_TASK").as_deref() != Ok("0")) && AIM_HANDLER.load(Relaxed) == 0 {
            if let Some(h) = self.native(N_GO_TO_COORD_WHILE_AIMING_AT_COORD) {
                AIM_HANDLER.store(h, Relaxed);
            }
        }
        let mode = mode();
        if mode.is_empty() {
            return;
        }
        // Probe time runs from the first interactive frame and does not reset: cutscene-like pauses reset
        // `since` and cost a93-06 its later phases. Nothing is done while the game is not interactive.
        static FIRST: OnceLock<Instant> = OnceLock::new();
        if since.is_none() {
            if let Ok(mut a) = AIM.lock() {
                *a = None;
            }
            return;
        }
        let t = FIRST.get_or_init(Instant::now).elapsed().as_secs_f32();
        self.give_test(local, t);
        let watching = self.watch(local, t, peers);
        let sample = self.grey.last.is_none_or(|l| l.elapsed() >= Duration::from_secs(6));
        if sample {
            self.grey.last = Some(Instant::now());
        }
        match mode {
            "aim" => {
                let handler = self.native(N_GO_TO_COORD_WHILE_AIMING_AT_COORD);
                let here = unsafe { engine::position(local) };
                // A66: the ped's forward vector is at +0x50/+0x54.
                let (fx, fy): (f32, f32) = unsafe { (crate::game::mem::read(local + 0x50), crate::game::mem::read(local + 0x54)) };
                // The body walks to 3.5 m in front of us. 14-45 s it aims at our chest, then at a
                // point 12 m to our right (the pose seen side-on).
                let spot = Vec3::new(here.x + fx * 3.5, here.y + fy * 3.5, here.z);
                let at = if watching || t < 45.0 {
                    Vec3::new(here.x, here.y, here.z + 0.5)
                } else {
                    Vec3::new(spot.x + fy * 12.0, spot.y - fx * 12.0, here.z + 0.5)
                };
                let on = t >= aim_from();
                if let Ok(mut a) = AIM.lock() {
                    *a = handler.filter(|_| on).map(|h| (h, at, (!watching).then_some(spot)));
                }
                if sample {
                    let mut state = String::new();
                    let gunner = peers.iter().find(|(_, n, _)| n == "gunner").and_then(|(id, _, _)| self.actors.get(id));
                    if let Some(body) = gunner.or_else(|| self.actors.values().next()).map(|a| a.ptr) {
                        let h = Handle(unsafe { engine::script_handle(body) });
                        let me = Handle(unsafe { engine::script_handle(local) });
                        let mut q = |hash: u64, args: &Args| self.native(hash).map(|n| unsafe { cmd::invoke(n, args, 1).bool() });
                        state = format!(
                            " task54={:?} task152={:?} ready_to_shoot={:?} armed={:?} facing_us={:?} shooting={:?} dist={:.1}",
                            q(0x3855_BEAA_4F89_FCCE, Args::new().handle(h).i32(0x54)),
                            q(0x3855_BEAA_4F89_FCCE, Args::new().handle(h).i32(0x152)),
                            q(0x0D0D_98B6_47F3_5D6B, Args::new().handle(h)),
                            q(0xF5C1_568E_3496_F097, Args::new().handle(h).i32(4)),
                            q(0xF5AB_A55C_28E9_B624, Args::new().handle(h).handle(me).f32(15.0)),
                            q(0x32F8_0E5E_CB9E_97D7, Args::new().handle(h)),
                            unsafe { engine::position(body) }.distance(here),
                        );
                    }
                    self.grey.log.push(format!(
                        "grey aim: t={t:.0}s handler={} on={on} side={} calls={} bodies={}{state}",
                        handler.is_some(),
                        t >= 45.0,
                        AIM_CALLS.load(Relaxed),
                        self.actors.len()
                    ));
                }
            }
            "density" => unsafe {
                // What the game left since our last tick (before we write anything this tick).
                let seen = [f(RANDOM_VEHICLE_MULT), f(PARKED_VEHICLE_MULT), f(PED_MULT), f(AMBIENT_PED_MULT), f(SCENARIO_PED_MULT)];
                let phase = if t < 30.0 { 0 } else if t < 60.0 { 1 } else if t < 90.0 { 2 } else { 3 };
                if phase != self.grey.phase {
                    self.grey.phase = phase;
                    let on = viper_rt::link::game_addr(OVERRIDE_ON);
                    if phase == 2 {
                        self.grey.saved = Some((crate::game::mem::read(on), f(OVERRIDE_RANDOM), f(OVERRIDE_PARKED)));
                        let ok = put_f(OVERRIDE_RANDOM, 0.0) & put_f(OVERRIDE_PARKED, 0.0) & crate::game::mem::write_bytes(on, &1i32.to_le_bytes());
                        self.grey.log.push(format!("grey density: override set ok={ok} was={:?}", self.grey.saved));
                    } else if let Some((was, r, p)) = self.grey.saved.take() {
                        let ok = crate::game::mem::write_bytes(on, &was.to_le_bytes()) & put_f(OVERRIDE_RANDOM, r) & put_f(OVERRIDE_PARKED, p);
                        self.grey.log.push(format!("grey density: override restored ok={ok}"));
                    }
                }
                if phase == 1 {
                    for hash in [
                        N_SET_VEHICLE_DENSITY_THIS_FRAME,
                        N_SET_PED_DENSITY_THIS_FRAME,
                        N_SET_SCENARIO_PED_DENSITY_THIS_FRAME,
                        N_SET_AMBIENT_PED_DENSITY_THIS_FRAME,
                    ] {
                        if let Some(h) = self.native(hash) {
                            cmd::invoke(h, Args::new().f32(0.0), 0);
                        }
                    }
                }
                if sample {
                    let after = [f(RANDOM_VEHICLE_MULT), f(PARKED_VEHICLE_MULT), f(PED_MULT), f(AMBIENT_PED_MULT), f(SCENARIO_PED_MULT)];
                    let here = engine::position(local);
                    let cars = engine::Pool::Vehicles.live();
                    let near_cars = cars.iter().filter(|&&c| engine::position(c).distance(here) <= 150.0).count();
                    let moving = cars
                        .iter()
                        .filter(|&&c| engine::velocity(c).is_some_and(|v| v.x * v.x + v.y * v.y + v.z * v.z >= 1.0))
                        .count();
                    let peds = engine::Pool::Peds.live();
                    let near_peds = peds.iter().filter(|&&p| engine::position(p).distance(here) <= 150.0).count();
                    self.grey.log.push(format!(
                        "grey density: t={t:.0}s phase={phase} at_tick_start={seen:?} after_calls={after:?} override=({},{:.2},{:.2}) cars={} near={near_cars} moving={moving} peds={} near={near_peds}",
                        crate::game::mem::read::<i32>(viper_rt::link::game_addr(OVERRIDE_ON)),
                        f(OVERRIDE_RANDOM),
                        f(OVERRIDE_PARKED),
                        cars.len(),
                        peds.len(),
                    ));
                }
            },
            "paint" => unsafe {
                if self.grey.paint_done || t < 12.0 {
                    return;
                }
                self.grey.paint_done = true;
                let Some(get) = self.native(N_GET_VEHICLE_CUSTOMIZATION_VALUE_BY_KEY) else {
                    self.grey.log.push("grey paint: handler missing".into());
                    return;
                };
                let here = engine::position(local);
                let mut cars: Vec<(f32, usize)> =
                    engine::Pool::Vehicles.live().iter().map(|&c| (engine::position(c).distance(here), c)).collect();
                cars.sort_by(|a, b| a.0.total_cmp(&b.0));
                for (d, car) in cars.into_iter().take(3) {
                    let handle = Handle(engine::script_handle(car));
                    let mut found = String::new();
                    for key in 0..120 {
                        let v = cmd::invoke(get, Args::new().handle(handle).i32(key), 1).i32();
                        if v != -1 {
                            found.push_str(&format!(" {key}:{v:#x}"));
                        }
                    }
                    self.grey.log.push(format!(
                        "grey paint: car model={:08x} dist={d:.1} keys_set=[{}]",
                        engine::model_of(car) as u32,
                        found.trim()
                    ));
                }
            },
            _ => {}
        }
    }
}

pub(super) static AIM_CALLS: AtomicU64 = AtomicU64::new(0);
/// A91: non-zero once REVIVED_AIM_TASK=1 found the aim task's handler.
pub(super) static AIM_HANDLER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
