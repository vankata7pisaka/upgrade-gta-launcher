//! A93: test driver. `REVIVED_CMD_FILE=<path>` (runner jobs only): the client reads that text file twice
//! a second and runs each new line once, on the game thread, with the game's own commands. This replaces
//! fake keyboard and mouse input in tests (focus, the weapon wheel and cutscenes made those unreliable).
//!
//! Lines (one command each; the file is re-read whole, lines already run are skipped by count):
//!   wait SECONDS              no further command for that long
//!   leave_car [FLAGS|warp]    TASK_LEAVE_VEHICLE (flags, default 16 = warp out); `warp` moves the ped beside the car
//!   goto X Y Z                long teleport of the local player (waits for the ground there, 10 s at most)
//!   wear [-]HASH[:VARIANT]..  A123: the local outfit with those items added (or removed), applied to ourselves
//!   objtest MODE [MODEL]      A123: glass|frag|shoot|loot|fix on the nearest fitting object within 14 m
//!   enter_car                 into the driver's seat of the nearest vehicle (SET_PED_INTO_VEHICLE)
//!   drive SPEED SECONDS       forward speed on our vehicle for that long
//!   walk METRES               walk that far straight ahead (the nav task bodies use)
//!   weapon HASH               put the weapon in the inventory if missing and make it the current one
//!   unarm                     put the weapon away
//!   aim on|off                SET_PLAYER_SIMULATE_AIMING (player 0)
//!   aim2 on|off               SET_PLAYER_FORCED_AIM (player 0)
//!   clock H M                 SET_CLOCK_TIME
//!   trainer ACTION ..         A137: god/wanted on|off, heal, repair, waypoint, spawn, model, intocar, chat, state
//!   bodypvp 0|1|2 / bodydmg LABEL / bodyshot [none]   A140: bodies open to our shots, report, one bullet
//!   strict on|off             A96 test: the old in_world rule (any non-gameplay camera = out of the world)
//!   kill                      local health to 0 (death and respawn checks)
//!   report LABEL              one `state:` line in the log: us, and every other player as this client has them
//! Every command logs `cmd: <line> -> <what happened>` to `<command file>.log`, written at once.
use super::*;

const N_CLEAR_PED_TASKS_IMMEDIATELY: u64 = 0x8A09_47B3_918C_D635;
const N_TASK_LEAVE_VEHICLE: u64 = 0x5B6F_41FD_2C24_319E;
const N_SET_PED_INTO_VEHICLE: u64 = 0x61E3_F9C2_08A4_F29D;
const N_SET_PLAYER_SIMULATE_AIMING: u64 = 0x7E33_202D_1FBB_8210;
const N_SET_PLAYER_FORCED_AIM: u64 = 0x514D_02F0_2A03_3E99;
pub(super) const N_SET_CLOCK_TIME: u64 = 0x04D2_1127_C5AD_3A60;
pub(super) const N_GET_CLOCK_HOURS: u64 = 0x3D4E_6E66_37D3_0DF7;
pub(super) const N_GET_CLOCK_MINUTES: u64 = 0x47DC_2440_B1E9_DDCE;
const N_IS_AIM_CAM_ACTIVE: u64 = 0x46F6_1F88_9670_BA90;
const N_IS_PLAYER_FREE_AIMING: u64 = 0xB41E_3162_6C90_6982;
const N_GET_IS_TASK_ACTIVE: u64 = 0x3855_BEAA_4F89_FCCE;

/// A99 counters: bodies snapped back to their player, stand-still holds issued.
pub(super) static FOOT_SNAPS: AtomicU64 = AtomicU64::new(0);
pub(super) static FOOT_HOLDS: AtomicU64 = AtomicU64::new(0);
/// A102/A98 counters.
pub(super) static JUMPS: AtomicU64 = AtomicU64::new(0);
pub(super) static VEL_DRIVES: AtomicU64 = AtomicU64::new(0);
pub(super) static CLIMBS: AtomicU64 = AtomicU64::new(0);
pub(super) static HEIGHT_FIXES: AtomicU64 = AtomicU64::new(0);
pub(super) static ARM_RETRIES: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
pub(super) struct Cmd {
    pub log: Vec<String>,
    done: usize,
    last_read: Option<Instant>,
    /// (hash, since): waiting for a given weapon to show up in the inventory.
    arming: Option<(u32, Instant)>,
    /// (speed, until): keep our vehicle at this forward speed.
    driving: Option<(f32, Instant)>,
    /// `wait`: no command is read before this.
    wait_until: Option<Instant>,
    /// `goto`: a pending long teleport (destination, since), stepped every tick like the menu's.
    travel: Option<(Vec3, Instant)>,
    /// `wear`: an outfit of ours being streamed for the local player (handle, since).
    wearing: Option<(u32, Instant)>,
    kill_tries: u32,
    /// `bodyfire`: (body, weapon, ammo before, IS_PED_SHOOTING ticks, since, mode).
    fire_watch: Option<(usize, u32, Option<i32>, u32, Instant, String)>,
    /// `enter_body`: (body, car, since, last line, label).
    enter_watch: Option<(usize, usize, Instant, Instant, String)>,
    /// `align`: time zero for `until`.
    zero: Option<Instant>,
}

fn path() -> Option<&'static str> {
    static P: OnceLock<Option<String>> = OnceLock::new();
    P.get_or_init(|| std::env::var("REVIVED_CMD_FILE").ok().filter(|p| !p.is_empty())).as_deref()
}

impl Cmd {
    /// Appends what the commands logged to `<command file>.log`, at once (the client log only takes one
    /// probe line every 5 s).
    pub(super) fn flush(&mut self) {
        if self.log.is_empty() {
            return;
        }
        let Some(path) = path() else { return };
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(format!("{path}.log")) {
            use std::io::Write;
            for line in self.log.drain(..) {
                // Wall clock (seconds of the day, UTC), so two games' logs line up.
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64() % 86_400.0);
                let _ = writeln!(f, "[{now:9.2}] {line}");
            }
        }
    }
}

impl World {
    pub(super) fn run_commands(&mut self, local: usize, peers: &[Peer]) {
        let Some(path) = path() else { return };
        self.record_tick(local, peers);
        unsafe {
            // Things that span ticks.
            if let Some((bp, weapon, before, ticks, since, mode)) = self.cmd.fire_watch.take() {
                let live = self.actors.values().any(|x| x.ptr == bp && x.live());
                let shooting = live && self.native(0x32F8_0E5E_CB9E_97D7).is_some_and(|n| cmd::invoke(n, Args::new().handle(Handle(engine::script_handle(bp))), 1).bool());
                if !live || since.elapsed() >= Duration::from_millis(1500) {
                    let after = if live { ammo_of(bp, weapon) } else { None };
                    self.cmd.log.push(format!("bodyfire: mode={mode} live={live} ammo {before:?} -> {after:?} shooting_ticks={}", ticks + shooting as u32));
                } else {
                    self.cmd.fire_watch = Some((bp, weapon, before, ticks + shooting as u32, since, mode));
                }
            }
            if let Some((bp, car, since, last, label)) = self.cmd.enter_watch.take() {
                let live = self.actors.values().any(|x| x.ptr == bp && x.live()) && engine::Pool::Vehicles.slot_of(car).is_some();
                let inside = live && engine::ped_vehicle(bp) == Some(car);
                let due = last.elapsed() >= Duration::from_millis(500);
                if live && (due || inside) {
                    let h = Handle(engine::script_handle(bp));
                    let entering = self.native(N_GET_VEHICLE_PED_IS_ENTERING).map(|n| cmd::invoke(n, Args::new().handle(h).bool(false), 2).handle());
                    let seat = self.native(N_GET_SEAT_PED_IS_TRYING_TO_ENTER).map(|n| cmd::invoke(n, Args::new().handle(h), 1).i32());
                    let (at, to) = (engine::position(bp), engine::position(car));
                    let v = engine::velocity(bp).unwrap_or_default();
                    let pulls = self.native(N_GET_JACK_TARGET).map(|n| cmd::invoke(n, Args::new().handle(h), 2).handle()).is_some_and(|t| !t.is_none());
                    let me_in = engine::ped_vehicle(local).is_some();
                    self.cmd.log.push(format!("enter_body: {label} pulls={pulls} me_in={me_in} {:.1} s at=({:.2},{:.2},{:.2}) {:.2} m from it, speed {:.2}, entering={} seat={seat:?} inside={inside}",
                        since.elapsed().as_secs_f32(), at.x, at.y, at.z, at.distance(to), v.x.hypot(v.y), entering.is_some_and(|e| !e.is_none())));
                }
                if live && !inside && since.elapsed() < Duration::from_secs(9) {
                    self.cmd.enter_watch = Some((bp, car, since, if due { Instant::now() } else { last }, label));
                }
            }
            if let Some((h, since)) = self.cmd.wearing {
                let req = cmd::call(&g::OUTFIT_REQUEST_ID, Args::new().u32(h), 2);
                let (lo, hi) = (req.0[0], req.0[1] & 0xffff_ffff);
                if cmd::call(&g::OUTFIT_REQUEST_IS_LOADED, Args::new().u64(lo).u64(hi), 1).bool() {
                    let ok = cmd::call(&g::PED_APPLY_OUTFIT_REQUEST, Args::new().handle(Handle(engine::script_handle(local))).u64(lo).u64(hi).bool(false), 1).bool();
                    self.cmd.log.push(format!("cmd: wear applied={ok} after {:.1} s", since.elapsed().as_secs_f32()));
                    cmd::call(&g::OUTFIT_RELEASE, Args::new().u32(h), 0);
                    self.cmd.wearing = None;
                } else if since.elapsed() > Duration::from_secs(10) {
                    self.cmd.log.push("cmd: wear: not loaded in 10 s".to_string());
                    cmd::call(&g::OUTFIT_RELEASE, Args::new().u32(h), 0);
                    self.cmd.wearing = None;
                }
            }
            if let Some((to, since)) = self.cmd.travel {
                engine::request_collision_at(to);
                // c93-119/120: probed from 3 m above, game 2 found the jewellery store's roof (10.3) over its floor (7.6)
                // and stood on it, with the store's inside not loaded around it. From 1 m above: the floor.
                let ground = engine::ground_z(Vec3::new(to.x, to.y, to.z + 1.0)).filter(|z| (z - to.z).abs() <= 3.0);
                let waited = since.elapsed().as_secs_f32();
                if let Some(z) = ground {
                    engine::set_ped_position(local, Vec3::new(to.x, to.y, z + 0.2), true);
                    self.cmd.travel = None;
                    self.cmd.log.push(format!("cmd: goto landed at ({:.1},{:.1},{:.1}) after {waited:.1} s", to.x, to.y, z));
                } else if waited >= 10.0 {
                    self.cmd.travel = None;
                    self.cmd.log.push("cmd: goto: no ground in 10 s, stayed".to_string());
                }
            }
            if let Some((speed, until)) = self.cmd.driving {
                match engine::ped_vehicle(local) {
                    Some(veh) if Instant::now() < until => {
                        engine::set_forward_speed(veh, speed);
                    }
                    _ => self.cmd.driving = None,
                }
            }
            if let Some((hash, since)) = self.cmd.arming {
                let inv = engine::inventory(local);
                let item = if inv == 0 { 0 } else { engine::find_item(inv, hash) };
                if item != 0 {
                    if engine::weapons_enabled(local) == Some(false) {
                        engine::enable_weapons(local);
                    }
                    cmd::call(&g::SET_CURRENT_PED_WEAPON, Args::new().handle(Handle(engine::script_handle(local))).u32(hash).bool(true), 0);
                    let drawn = engine::draw_item(local, item);
                    self.cmd.arming = None;
                    self.cmd.log.push(format!("cmd: weapon {hash:08x} -> in the inventory, set current, draw_item={drawn}"));
                } else if since.elapsed() > Duration::from_secs(5) {
                    self.cmd.arming = None;
                    self.cmd.log.push(format!("cmd: weapon {hash:08x} -> never appeared in the inventory"));
                }
            }
        }
        if self.cmd.last_read.is_some_and(|l| l.elapsed() < Duration::from_millis(500)) || self.cmd.wait_until.is_some_and(|u| Instant::now() < u) {
            return;
        }
        self.cmd.last_read = Some(Instant::now());
        let Ok(text) = std::fs::read_to_string(path) else { return };
        let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).collect();
        // One command a read, so each gets its own tick and log line.
        let Some(line) = lines.get(self.cmd.done).copied() else { return };
        self.cmd.done += 1;
        let mut words = line.split_whitespace();
        let verb = words.next().unwrap_or("");
        crumb(&format!("cmd:{line}"));
        let a = words.next();
        let b = words.next();
        let c = words.next();
        let me = Handle(unsafe { engine::script_handle(local) });
        // `ready NAME [NAME..]`: holds the script until every named player has a dressed body here (so both
        // games' scripts can be written before the games have loaded and start together).
        if verb == "ready" {
            let missing: Vec<&str> = line
                .split_whitespace()
                .skip(1)
                .filter(|n| !peers.iter().any(|p| p.name == *n && self.actors.get(&p.id).is_some_and(|a| a.live() && a.dressed)))
                .collect();
            if !missing.is_empty() {
                self.cmd.done -= 1;
                self.cmd.wait_until = Some(Instant::now() + Duration::from_millis(1000));
                return;
            }
        }
        let result = unsafe {
            match verb {
                "ready" => "everyone named is here".to_string(),
                // `align N`: waits for the next wall-clock multiple of N seconds (both games share the PC's
                // clock), and makes that moment time zero for `until`.
                "align" => {
                    let n = a.and_then(|v| v.parse::<u64>().ok()).unwrap_or(20).max(1);
                    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
                    let wait = n as f64 - now.rem_euclid(n as f64);
                    let at = Instant::now() + Duration::from_secs_f64(wait);
                    self.cmd.wait_until = Some(at);
                    self.cmd.zero = Some(at);
                    format!("time zero in {wait:.1} s")
                }
                // `until T`: waits until T seconds after time zero (see `align`); no wait if that has passed.
                "until" => match (a.and_then(|v| v.parse::<f32>().ok()), self.cmd.zero) {
                    (Some(t), Some(z)) => {
                        let at = z + Duration::from_secs_f32(t.max(0.0));
                        let late = Instant::now().saturating_duration_since(at).as_secs_f32();
                        self.cmd.wait_until = Some(at);
                        if late > 0.0 { format!("t={t} already passed by {late:.1} s") } else { format!("t={t}") }
                    }
                    _ => "no time zero (use align first)".into(),
                },
                "wait" => {
                    let secs: f32 = a.and_then(|v| v.parse().ok()).unwrap_or(1.0);
                    self.cmd.wait_until = Some(Instant::now() + Duration::from_secs_f32(secs));
                    format!("{secs} s")
                }
                // c93-07: CLEAR_PED_TASKS_IMMEDIATELY left the player in the seat. TASK_LEAVE_VEHICLE with the
                // warp-out flag (16) first; `leave_car warp` moves the ped 2.5 m to the car's side instead.
                "leave_car" => match engine::ped_vehicle(local) {
                    None => "not in a vehicle".to_string(),
                    Some(veh) if a == Some("warp") => {
                        let at = engine::position(veh);
                        let (fx, fy): (f32, f32) = (crate::game::mem::read(veh + 0x50), crate::game::mem::read(veh + 0x54));
                        engine::set_ped_position(local, Vec3::new(at.x - fy * 2.5, at.y + fx * 2.5, at.z + 0.3), true);
                        "warped 2.5 m to the side".into()
                    }
                    Some(veh) => match self.native(N_TASK_LEAVE_VEHICLE) {
                        Some(n) => {
                            let flags: i32 = a.and_then(|v| v.parse().ok()).unwrap_or(16);
                            cmd::invoke(n, Args::new().handle(me).handle(Handle(engine::script_handle(veh))).i32(flags).handle(Handle([0, 0])).u64(0).i32(0), 0);
                            format!("TASK_LEAVE_VEHICLE flags {flags}")
                        }
                        None => match self.native(N_CLEAR_PED_TASKS_IMMEDIATELY) {
                            Some(n) => {
                                cmd::invoke(n, Args::new().handle(me), 0);
                                "CLEAR_PED_TASKS_IMMEDIATELY".into()
                            }
                            None => "native missing".into(),
                        },
                    },
                },
                // Tester 2026-12-08: put him at the jewellery store instead of a 4 minute drive.
                "goto" => {
                    let v: Vec<f32> = line.split_whitespace().skip(1).filter_map(|x| x.parse().ok()).collect();
                    if v.len() == 3 {
                        if let Some(veh) = engine::ped_vehicle(local) {
                            let at = engine::position(veh);
                            engine::set_ped_position(local, Vec3::new(at.x, at.y, at.z + 2.0), true);
                        }
                        self.cmd.travel = Some((Vec3::new(v[0], v[1], v[2]), Instant::now()));
                        format!("long teleport to ({:.1},{:.1},{:.1}) pending", v[0], v[1], v[2])
                    } else {
                        "usage: goto X Y Z".into()
                    }
                }
                // A123 test: the local player's own outfit plus (or, with a leading `-`, minus) the given items,
                // applied the title's way: what putting a mask or body armor on does to the list.
                "wear" => {
                    let cur = read_outfit(local).unwrap_or_default();
                    let (items, _, _) = outfit_unpack(&cur);
                    let mut items = items.to_vec();
                    let before = items.len();
                    for w in line.split_whitespace().skip(1) {
                        let (minus, w) = w.strip_prefix('-').map_or((false, w), |r| (true, r));
                        let (h, v) = w.split_once(':').unwrap_or((w, "44e21c90"));
                        let (Ok(h), Ok(v)) = (u32::from_str_radix(h, 16), u32::from_str_radix(v, 16)) else { continue };
                        items.retain(|[a, _]| *a != h);
                        if !minus {
                            items.push([h, v]);
                        }
                    }
                    let h = cmd::call(&g::OUTFIT_CREATE, &Args::new(), 1).u32();
                    if h & 0xffff == 0xffff {
                        "no outfit handle".to_string()
                    } else {
                        let mut refused = 0;
                        if !outfit_fill(h, &items) {
                            for [hash, variant] in &items {
                                refused += !cmd::call(&g::OUTFIT_ADD_ITEM, Args::new().u32(h).u64(*hash as u64 | (*variant as u64) << 32), 1).bool() as u32;
                            }
                        }
                        if engine::outfit_request(h) {
                            self.cmd.wearing = Some((h, Instant::now()));
                            format!("{before} -> {} items ({refused} refused), streaming", items.len())
                        } else {
                            cmd::call(&g::OUTFIT_RELEASE, Args::new().u32(h), 0);
                            format!("request refused ({refused} items refused)")
                        }
                    }
                }
                // A123 experiment: what makes an object "broken" / "looted" the way a player's smash-and-grab does.
                // objtest glass|frag|shoot|loot|fix [MODEL]: the nearest object within 14 m (of that model) that
                // is not yet broken (loot: not yet looted). The recorder (`record on`) logs what changes.
                "objtest" => {
                    let me_at = engine::position(local);
                    let mode = a.unwrap_or("");
                    let want: Option<u32> = b.and_then(|m| u32::from_str_radix(m, 16).ok());
                    let n_broken = self.native(0xB633_BC1D_7540_48F3);
                    let n_looted = self.native(0xFD17_A8A9_721B_E166);
                    let mut best: Option<(f32, usize)> = None;
                    for o in engine::Pool::Objects.live() {
                        let d = engine::position(o).distance(me_at);
                        if d > 14.0 || want.is_some_and(|m| engine::model_of(o) as u32 != m) {
                            continue;
                        }
                        let ho = Handle(engine::script_handle(o));
                        let done = if mode == "loot" {
                            n_looted.is_some_and(|n| cmd::invoke(n, Args::new().handle(ho), 1).bool())
                        } else if mode == "fix" {
                            !n_broken.is_some_and(|n| cmd::invoke(n, Args::new().handle(ho).bool(false), 1).bool())
                        } else {
                            n_broken.is_some_and(|n| cmd::invoke(n, Args::new().handle(ho).bool(false), 1).bool())
                        };
                        if !done && best.is_none_or(|(bd, _)| d < bd) {
                            best = Some((d, o));
                        }
                    }
                    match best {
                        None => "no such object within 14 m".to_string(),
                        Some((d, o)) => {
                            let ho = Handle(engine::script_handle(o));
                            let at = engine::position(o);
                            let did = match mode {
                                "glass" => self.native(0x091C_F70C_D19B_72E9).map(|n| {
                                    // objtest glass MODEL [P9] [P10]: the int and the flag after the damage.
                                    let p9 = c.and_then(|v| v.parse::<i32>().ok()).unwrap_or(0);
                                    let p10 = line.split_whitespace().nth(4).is_none_or(|v| v != "0");
                                    cmd::invoke(n, Args::new().handle(ho).vec3(at).f32(3.0).vec3(Vec3::new(0.0, 0.0, -1.0)).f32(1000.0).i32(p9).bool(p10), 0);
                                    "BREAK_ENTITY_GLASS"
                                }),
                                "frag" => self.native(0x4064_66F5_5553_0CC3).map(|n| {
                                    for i in 0..96 {
                                        cmd::invoke(n, Args::new().handle(ho).i32(i), 0);
                                    }
                                    "_DAMAGE_OBJECT_FRAGMENT_BY_INDEX 0..96"
                                }),
                                "shoot" => self.native(N_SHOOT_SINGLE_BULLET_IGNORE_ENTITY).map(|n| {
                                    let from = Vec3::new(at.x + (me_at.x - at.x) / d.max(0.5), at.y + (me_at.y - at.y) / d.max(0.5), at.z + 0.6);
                                    let me_h = Handle(engine::script_handle(local));
                                    cmd::invoke(n, Args::new().vec3(from).vec3(Vec3::new(at.x, at.y, at.z + 0.1)).i32(25).bool(true).u32(0x7f02_43fe).handle(Handle::NONE).bool(true).f32(-1.0).bool(false).handle(Handle::NONE).handle(Handle::NONE), 0);
                                    let _ = me_h;
                                    "bullet from 1 m"
                                }),
                                "loot" => self.native(0x7001_6772_9430_A0C2).map(|n| {
                                    cmd::invoke(n, Args::new().handle(ho).bool(true), 0);
                                    "_SET_ENTITY_FULLY_LOOTED true"
                                }),
                                "fix" => self.native(0xB837_42EA_063E_97EC).map(|n| {
                                    cmd::invoke(n, Args::new().handle(ho), 0);
                                    "FIX_OBJECT_FRAGMENT"
                                }),
                                // 0.0.87: the counter case's glass top (tester: "glass breaking on the table top glass
                                // did not synch").
                                "bones" => self.native(0xBE5A_A490_7B9D_41DC).map(|n| {
                                    cmd::invoke(n, Args::new().handle(ho), 0);
                                    "BREAK_ALL_OBJECT_FRAGMENT_BONES"
                                }),
                                _ => None,
                            };
                            format!("{} on #{:05x} model={:08x} at=({:.1},{:.1},{:.1}) d={d:.1}", did.unwrap_or("nothing (mode or native missing)"), engine::entity_id(o) & 0x1ffff, engine::model_of(o) as u32, at.x, at.y, at.z)
                        }
                    }
                }
                "objs" => {
                    use objects::{OBJ_ALREADY, OBJ_APPLIED, OBJ_GAVE_UP, OBJ_IN, OBJ_PASS_US_MAX, OBJ_SCANNED, OBJ_SENT, OBJ_TRIES};
                    self.cmd.log.push(format!("objsync: label={} scanned={} pass_us_max={} sent={} in={} applied={} already={} tries={} gave_up={} pending={}", a.unwrap_or(""), OBJ_SCANNED.load(Relaxed), OBJ_PASS_US_MAX.load(Relaxed), OBJ_SENT.load(Relaxed), OBJ_IN.load(Relaxed), OBJ_APPLIED.load(Relaxed), OBJ_ALREADY.load(Relaxed), OBJ_TRIES.load(Relaxed), OBJ_GAVE_UP.load(Relaxed), self.objs.pending.len()));
                    "logged".to_string()
                }
                "enter_car" => {
                    let here = engine::position(local);
                    // `enter_car body [SEAT]` (A125): into the nearest other player's car (our copy of it) as a
                    // passenger, seat SEAT (0 = front passenger, the default).
                    if a == Some("body") {
                        let seat = b.and_then(|v| v.parse::<i32>().ok()).unwrap_or(0);
                        let nearest = self.cars.iter().filter(|(_, c)| c.live()).map(|(k, c)| (engine::position(c.ptr).distance(here), *k, c.ptr)).min_by(|x, y| x.0.total_cmp(&y.0));
                        match (nearest, self.native(N_SET_PED_INTO_VEHICLE)) {
                            (Some((d, k, car)), Some(n)) if d < 25.0 => {
                                cmd::invoke(n, Args::new().handle(me).handle(Handle(engine::script_handle(car))).i32(seat), 0);
                                format!("into player #{k}'s car {:08x}, seat {seat}, {d:.1} m away; in a car now: {}", engine::model_of(car) as u32, engine::ped_vehicle(local).is_some())
                            }
                            (Some((d, k, _)), _) => format!("player #{k}'s car is {d:.0} m away"),
                            _ => "no other player's car here".into(),
                        }
                    } else {
                    // `enter_car walk`: as `other`, but walking there and getting in as the player's button does.
                    let walk = a == Some("walk");
                    // `enter_car other`: the nearest empty car that is neither ours nor a player's (a world car).
                    let other = walk || a == Some("other");
                    let skip: Vec<usize> = if other {
                        let peds = engine::Pool::Peds.live();
                        let used: Vec<usize> = peds.iter().filter_map(|p| engine::ped_vehicle(*p)).collect();
                        self.local_cars.iter().copied().chain(self.cars.values().map(|c| c.ptr)).chain(self.parked.iter().map(|c| c.ptr)).chain(used).collect()
                    } else {
                        Vec::new()
                    };
                    let nearest = engine::Pool::Vehicles
                        .live()
                        .into_iter()
                        .filter(|c| !skip.contains(c))
                        .map(|c| (engine::position(c).distance(here), c))
                        .min_by(|x, y| x.0.total_cmp(&y.0));
                    match (nearest, self.native(N_SET_PED_INTO_VEHICLE)) {
                        (Some((d, car)), _) if walk && d < 25.0 => match self.native(N_TASK_ENTER_VEHICLE) {
                            Some(n) => {
                                cmd::invoke(n, Args::new().handle(me).handle(Handle(engine::script_handle(car))).i32(-1).i32(-1).f32(1.0).i32(1), 0);
                                format!("walking to {:08x} {d:.1} m away, handle {:x?}, theirs {:x?}", engine::model_of(car) as u32, engine::script_handle(car),
                                    self.cars.values().map(|c| engine::script_handle(c.ptr)).collect::<Vec<_>>())
                            }
                            None => "native missing".into(),
                        },
                        (Some((d, car)), Some(n)) if d < 25.0 => {
                            cmd::invoke(n, Args::new().handle(me).handle(Handle(engine::script_handle(car))).i32(-1), 0);
                            format!("into {:08x} {d:.1} m away", engine::model_of(car) as u32)
                        }
                        (Some((d, _)), _) => format!("nearest vehicle is {d:.0} m away"),
                        _ => "no vehicle".into(),
                    }
                }
                }
                "drive" => {
                    let speed: f32 = a.and_then(|v| v.parse().ok()).unwrap_or(4.0);
                    let secs: f32 = b.and_then(|v| v.parse().ok()).unwrap_or(3.0);
                    if engine::ped_vehicle(local).is_some() {
                        self.cmd.driving = Some((speed, Instant::now() + Duration::from_secs_f32(secs)));
                        format!("{speed} m/s for {secs} s")
                    } else {
                        "not in a vehicle".into()
                    }
                }
                "walk" => {
                    let d: f32 = a.and_then(|v| v.parse().ok()).unwrap_or(5.0);
                    let here = engine::position(local);
                    let (fx, fy): (f32, f32) = (crate::game::mem::read(local + 0x50), crate::game::mem::read(local + 0x54));
                    let to = Vec3::new(here.x + fx * d, here.y + fy * d, here.z);
                    cmd::call(&g::TASK_NAV_TO_COORD, Args::new().handle(me).vec3(to).f32(1.0), 0);
                    format!("to {:.1}, {:.1}", to.x, to.y)
                }
                "weapon" => match a.and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok()) {
                    Some(hash) => {
                        let inv = engine::inventory(local);
                        let had = inv != 0 && engine::find_item(inv, hash) != 0;
                        let given = inv != 0 && (had || engine::give_items(inv, hash, 1));
                        if given {
                            self.cmd.arming = Some((hash, Instant::now()));
                        }
                        format!("known={} had={had} give={given}", engine::weapon_exists(hash))
                    }
                    None => "bad hash".into(),
                },
                "unarm" => match a {
                    // c93-84-dry: the plain call left the pistol in the player's hand. Other ways, to find the
                    // one that puts a weapon away (a body must be able to do what its player did).
                    Some("hide") => match self.native(0x21C3_9C13_0333_7791) {
                        Some(n) => {
                            let how = b.and_then(|v| v.parse::<i32>().ok()).unwrap_or(2);
                            cmd::invoke(n, Args::new().handle(me).i32(how).bool(true), 0);
                            format!("_HIDE_PED_WEAPONS {how} true")
                        }
                        None => "no native".into(),
                    },
                    Some("draw") => {
                        let inv = engine::inventory(local);
                        let item = if inv == 0 { 0 } else { engine::find_item(inv, 0xA271_9263) };
                        if item != 0 {
                            engine::draw_item(local, item);
                        }
                        format!("draw_item(unarmed) item_found={}", item != 0)
                    }
                    Some("full") => {
                        let at = b.and_then(|v| v.parse::<i32>().ok()).unwrap_or(0);
                        cmd::call(&g::SET_CURRENT_PED_WEAPON, Args::new().handle(me).u32(0xA271_9263).bool(true).i32(at).bool(false).bool(false).i32(0), 0);
                        format!("SET_CURRENT_PED_WEAPON unarmed true {at} false false 0")
                    }
                    Some("visible") => match self.native(0x0212_658F_F8DA_5B33) {
                        Some(n) => {
                            cmd::invoke(n, Args::new().handle(me).bool(false).bool(true).bool(true), 0);
                            "SET_PED_CURRENT_WEAPON_VISIBLE false true true".into()
                        }
                        None => "no native".into(),
                    },
                    _ => {
                        cmd::call(&g::SET_CURRENT_PED_WEAPON, Args::new().handle(me).u32(0xA271_9263).bool(true), 0);
                        "sent".into()
                    }
                },
                "aim" | "aim2" => {
                    let on = a == Some("on");
                    let hash = if verb == "aim" { N_SET_PLAYER_SIMULATE_AIMING } else { N_SET_PLAYER_FORCED_AIM };
                    match self.native(hash) {
                        Some(n) if verb == "aim" => {
                            cmd::invoke(n, Args::new().i32(0).bool(on), 0);
                            format!("simulate aiming {on}")
                        }
                        Some(n) => {
                            cmd::invoke(n, Args::new().i32(0).bool(on).handle(Handle([0, 0])).i32(0).bool(false).bool(false), 0);
                            format!("forced aim {on}")
                        }
                        None => "native missing".into(),
                    }
                }
                "clock" => match (a.and_then(|v| v.parse::<i32>().ok()), self.native(N_SET_CLOCK_TIME)) {
                    (Some(h), Some(n)) => {
                        let m = b.and_then(|v| v.parse::<i32>().ok()).unwrap_or(0);
                        cmd::invoke(n, Args::new().i32(h).i32(m).i32(0).bool(true), 0);
                        format!("set {h:02}:{m:02}")
                    }
                    _ => "bad time or native missing".into(),
                },
                "traffic" => {
                    // Host: what it sent last. Guest: every traffic copy's distance from where the host says it is.
                    let errs: Vec<(f32, f32)> = self
                        .amb_cars
                        .values()
                        .filter(|(c, _, _)| c.live())
                        .map(|(c, e, _)| {
                            let at = engine::position(c.ptr);
                            ((at.x - e.pos[0] as f32).hypot(at.y - e.pos[1] as f32), e.vel[0].hypot(e.vel[1]))
                        })
                        .collect();
                    let models: Vec<String> = self.amb_cars.values().map(|(c, _, _)| format!("{:08x}", c.model)).collect();
                    self.cmd.log.push(format!("traffic-models: label={} {}", a.unwrap_or("-"), models.join(" ")));
                    let owned = self
                        .amb_cars
                        .values()
                        .filter(|(c, _, _)| c.live())
                        .filter(|(c, _, _)| {
                            let f = core::mem::transmute::<usize, extern "C" fn(usize) -> usize>(viper_rt::link::game_addr(g::ENTITY_SCRIPT_OWNER.rva));
                            f(c.ptr) != 0
                        })
                        .count();
                    let perr: Vec<f32> = self
                        .amb_peds
                        .values()
                        .filter(|(p, _, _, _)| p.live())
                        .map(|(p, e, _, _)| {
                            let at = engine::position(p.ptr);
                            (at.x - e.pos[0] as f32).hypot(at.y - e.pos[1] as f32)
                        })
                        .collect();
                    let pmean = if perr.is_empty() { 0.0 } else { perr.iter().sum::<f32>() / perr.len() as f32 };
                    self.cmd.log.push(format!(
                        "peds: label={} copies={} mean_err={pmean:.2} max_err={:.2} made={} drivers={} script_owned_cars={owned} cap={}",
                        a.unwrap_or("-"), perr.len(), perr.iter().copied().fold(0.0f32, f32::max), self.amb_peds_made, self.amb_drivers, TEST_AMB_CAP.load(Relaxed)
                    ));
                    let mean = if errs.is_empty() { 0.0 } else { errs.iter().map(|e| e.0).sum::<f32>() / errs.len() as f32 };
                    let max = errs.iter().map(|e| e.0).fold(0.0f32, f32::max);
                    let list: Vec<String> = errs.iter().map(|(e, v)| format!("{e:.1}m@{v:.0}mps")).collect();
                    self.cmd.log.push(format!(
                        "traffic: label={} copies={} mean_err={mean:.2} max_err={max:.2} [{}] made={} gone={} warps={} parked_have={} spot_cleared={} late_deletes={} mission={} unsettled_ticks={} never_settled={} {} host_seen=[{}]",
                        a.unwrap_or("-"), errs.len(), list.join(" "), self.amb_made, self.amb_gone, self.amb_warps, self.amb_parked.len(), self.spot_cleared, GRAVE_DELETED.load(Relaxed), MISSION_MARKED.load(Relaxed), UNSETTLED_TICKS.load(Relaxed), GRAVE_LEFT.load(Relaxed), world_tables_line(), self.ambient_seen
                    ));
                    "logged".into()
                }
                "watch" | "ambient" => {
                    let off = a == Some("off");
                    if verb == "watch" { TEST_WATCH_OFF.store(off, Relaxed) } else { TEST_AMBIENT_OFF.store(off, Relaxed) }
                    format!("{verb} off = {off}")
                }
                "threads" => {
                    let line = stall::sample(HOME.load(Relaxed) as u32);
                    self.cmd.log.push(format!("threads: label={} {line}", a.unwrap_or("-")));
                    "sampled".into()
                }
                "amb" if a == Some("radius") => {
                    let n = b.and_then(|v| v.parse::<u32>().ok()).unwrap_or(150);
                    TEST_AMB_RADIUS.store(n, Relaxed);
                    format!("traffic copies only within {n} m")
                }
                "amb" if a == Some("finish") => {
                    // amb finish off|drop|post: how a vehicle we made is finished (see `veh_finish`).
                    let m = match b { Some("off") => 0, Some("post") => 2, _ => 1 };
                    FINISH_MODE.store(m, Relaxed);
                    format!("vehicle finish mode = {m}")
                }
                "pedscan" => {
                    // pedscan LABEL [N]: what the N nearest NPCs on foot are doing (A109).
                    let n = b.and_then(|v| v.parse::<usize>().ok()).unwrap_or(12);
                    for l in self.ped_scan(local, n, c == Some("copies")) {
                        self.cmd.log.push(format!("pedscan: label={} {l}", a.unwrap_or("-")));
                    }
                    "logged".into()
                }
                "amb" if a == Some("act") => {
                    // amb act on|off: ped copies take the host ped's scenario (A109).
                    let on = b == Some("on");
                    ACT_ON.store(on, Relaxed);
                    format!("ped copies mimic scenarios = {on}")
                }
                "ko" | "kocopy" => {
                    // ko [N]: knock out the N nearest real NPCs (host); kocopy [N]: the N nearest copies (A110).
                    let n = a.and_then(|v| v.parse::<usize>().ok()).unwrap_or(1);
                    let me = engine::position(local);
                    let copies: Vec<(u16, usize)> = self.amb_peds.iter().map(|(k, (c, _, _, _))| (*k, c.ptr)).collect();
                    let ours: Vec<usize> = self.actors.values().map(|x| x.ptr).chain(copies.iter().map(|x| x.1)).collect();
                    let mut near: Vec<(f32, u32, usize)> = if verb == "kocopy" {
                        copies.iter().map(|(k, p)| (engine::position(*p).distance(me), *k as u32, *p)).collect()
                    } else {
                        engine::Pool::Peds.live().into_iter().filter(|p| *p != local && !ours.contains(p) && crate::game::puppet::human_ped(*p)).map(|p| (engine::position(p).distance(me), engine::entity_id(p) & 0xffff, p)).collect()
                    };
                    near.retain(|(_, _, p)| engine::ped_vehicle(*p).is_none() && engine::death_state(*p) < g::death_state::DYING && ped_has_tasks(*p));
                    near.sort_by(|x, y| x.0.total_cmp(&y.0));
                    match self.native(N_TASK_KNOCKED_OUT) {
                        Some(f) => {
                            let done: Vec<String> = near.iter().take(n).map(|(d, k, p)| { cmd::invoke(f, Args::new().handle(Handle(engine::script_handle(*p))).i32(KO_MS).bool(false), 0); format!("#{k:04x}@{d:.0}m") }).collect();
                            format!("knocked out [{}]", done.join(" "))
                        }
                        None => "no knock-out native".into(),
                    }
                }
                "cower" => {
                    // cower [N]: our N nearest real NPCs on foot get the title's cower task for 12 s (A123: the
                    // host's side of a cowering NPC; the report and the copies must follow).
                    let n = a.and_then(|v| v.parse::<usize>().ok()).unwrap_or(1);
                    let me_at = engine::position(local);
                    let ours: Vec<usize> = self.actors.values().map(|x| x.ptr).chain(self.amb_peds.values().map(|(c, _, _, _)| c.ptr)).collect();
                    let mut near: Vec<(f32, usize)> = engine::Pool::Peds
                        .live()
                        .into_iter()
                        .filter(|p| *p != local && !ours.contains(p) && crate::game::puppet::human_ped(*p) && engine::ped_vehicle(*p).is_none() && engine::death_state(*p) == 0 && ped_has_tasks(*p))
                        .map(|p| (engine::position(p).distance(me_at), p))
                        .collect();
                    near.sort_by(|x, y| x.0.total_cmp(&y.0));
                    match self.native(N_TASK_COWER) {
                        Some(f) => {
                            let done: Vec<String> = near.iter().take(n).map(|(d, p)| { cmd::invoke(f, Args::new().handle(Handle(engine::script_handle(*p))).i32(12_000).handle(Handle::NONE).i32(0), 0); format!("#{:04x}@{d:.0}m", engine::entity_id(*p) & 0xffff) }).collect();
                            format!("cower task on [{}]", done.join(" "))
                        }
                        None => "no cower native".into(),
                    }
                }
                "react" => {
                    // react cower|hands|intim|intimn|clear [K]: the K-th nearest real NPC on foot gets the
                    // title's cower, hands-up or intimidated task (towards us), to see which task types each
                    // puts in its list (pedscan) next to what a threatened guard has by himself (366, 358, 367).
                    let k = b.and_then(|v| v.parse::<usize>().ok()).unwrap_or(1).max(1);
                    let me_at = engine::position(local);
                    let ours: Vec<usize> = self.actors.values().map(|x| x.ptr).chain(self.amb_peds.values().map(|(c, _, _, _)| c.ptr)).collect();
                    let mut near: Vec<(f32, usize)> = engine::Pool::Peds
                        .live()
                        .into_iter()
                        .filter(|p| *p != local && !ours.contains(p) && crate::game::puppet::human_ped(*p) && engine::ped_vehicle(*p).is_none() && engine::death_state(*p) == 0 && ped_has_tasks(*p))
                        .map(|p| (engine::position(p).distance(me_at), p))
                        .collect();
                    near.sort_by(|x, y| x.0.total_cmp(&y.0));
                    match near.get(k - 1).copied() {
                        None => "no such NPC".to_string(),
                        Some((d, p)) => {
                            let hp = Handle(engine::script_handle(p));
                            let did = match a {
                                Some("cower") => self.native(N_TASK_COWER).map(|n| {
                                    cmd::invoke(n, Args::new().handle(hp).i32(15_000).handle(Handle::NONE).i32(0), 0);
                                    "TASK_COWER 15 s".to_string()
                                }),
                                Some("hands") => self.native(N_TASK_HANDS_UP).map(|n| {
                                    cmd::invoke(n, Args::new().handle(hp).i32(15_000).handle(me).i32(-1).i32(0), 0);
                                    "TASK_HANDS_UP 15 s".to_string()
                                }),
                                Some("intim") | Some("intimn") => self.native(N_TASK_INTIMIDATED).map(|n| {
                                    let p2 = if a == Some("intimn") { -1 } else { 0 };
                                    let r = cmd::invoke(n, Args::new().handle(hp).handle(me).i32(p2).bool(false).bool(false).bool(false).bool(false).bool(false), 1).bool();
                                    format!("_TASK_INTIMIDATED_2 p2={p2} -> {r}")
                                }),
                                Some("clear") => self.native(0xE950_0D32_1E10_C3ED).map(|n| {
                                    cmd::invoke(n, Args::new().handle(hp).bool(false).bool(false), 0);
                                    "CLEAR_PED_TASKS".to_string()
                                }),
                                _ => None,
                            };
                            format!("{} on #{:04x}@{d:.0}m", did.unwrap_or_else(|| "nothing (mode or native missing)".into()), engine::entity_id(p) & 0xffff)
                        }
                    }
                }
                "reactcopy" => {
                    // reactcopy cower|surrender|clear [K]: our K-th nearest copy of the host's NPCs is treated as
                    // if the host reported it cowering / intimidated (the same path a real report takes).
                    if a == Some("clear") {
                        self.test_act.clear();
                        "no copy is forced any more".to_string()
                    } else {
                        let k = b.and_then(|v| v.parse::<usize>().ok()).unwrap_or(1).max(1);
                        let me_at = engine::position(local);
                        let mut near: Vec<(f32, u16)> = self
                            .amb_peds
                            .iter()
                            .filter(|(_, (c, e, _, _))| c.live() && engine::ped_vehicle(c.ptr).is_none() && e.flags & revived_proto::ambient_flags::DEAD == 0 && ped_has_tasks(c.ptr))
                            .map(|(key, (c, _, _, _))| (engine::position(c.ptr).distance(me_at), *key))
                            .collect();
                        near.sort_by(|x, y| x.0.total_cmp(&y.0));
                        match near.get(k - 1).copied() {
                            None => "no such copy".to_string(),
                            Some((d, key)) => {
                                let f = if a == Some("cower") { act::COWER } else { act::SURRENDER };
                                self.test_act.insert(key, f);
                                format!("copy #{key:04x}@{d:.0}m forced act={f:02x}")
                            }
                        }
                    }
                }
                "reactmode" => {
                    // reactmode intim|hands|cower: how an intimidated original's copy shows it (SURRENDER_MODE).
                    let m = match a { Some("hands") => 1, Some("cower") => 2, _ => 0 };
                    SURRENDER_MODE.store(m, Relaxed);
                    format!("surrender mode {m}")
                }
                "view" => {
                    // view body | view react | view npc K | view obj MODEL | view X Y Z, then an optional
                    // distance: stands us so that the camera, as it points now, looks at that from D metres
                    // (2.2) past our shoulder. For screenshots that show what a test did.
                    let words: Vec<&str> = line.split_whitespace().skip(1).collect();
                    let me_at = engine::position(local);
                    let nearest = |it: &mut dyn Iterator<Item = usize>| it.map(|p| (engine::position(p).distance(me_at), p)).min_by(|x, y| x.0.total_cmp(&y.0)).map(|x| engine::position(x.1));
                    let (target, rest): (Option<Vec3>, usize) = match a {
                        Some("body") => (nearest(&mut self.actors.values().filter(|x| x.live()).map(|x| x.ptr)), 1),
                        Some("react") => (nearest(&mut self.amb_peds.iter().filter(|(k, (c, _, _, _))| c.live() && self.test_act.contains_key(k)).map(|(_, (c, _, _, _))| c.ptr)), 1),
                        Some("flagged") => (nearest(&mut self.amb_peds.values().filter(|(c, e, _, _)| c.live() && ped_act(e).flags & (act::COWER | act::SURRENDER) != 0).map(|(c, _, _, _)| c.ptr)), 1),
                        Some("npc") => {
                            let k = b.and_then(|v| v.parse::<usize>().ok()).unwrap_or(1).max(1);
                            let ours: Vec<usize> = self.actors.values().map(|x| x.ptr).chain(self.amb_peds.values().map(|(c, _, _, _)| c.ptr)).collect();
                            let mut near: Vec<(f32, usize)> = engine::Pool::Peds.live().into_iter().filter(|p| *p != local && !ours.contains(p) && crate::game::puppet::human_ped(*p) && engine::ped_vehicle(*p).is_none()).map(|p| (engine::position(p).distance(me_at), p)).collect();
                            near.sort_by(|x, y| x.0.total_cmp(&y.0));
                            (near.get(k - 1).map(|x| engine::position(x.1)), 2)
                        }
                        Some("obj") => {
                            let want = b.and_then(|m| u32::from_str_radix(m, 16).ok());
                            (nearest(&mut engine::Pool::Objects.live().into_iter().filter(|o| want.is_some_and(|m| engine::model_of(*o) as u32 == m) && engine::position(*o).distance(me_at) <= 14.0)), 2)
                        }
                        _ => {
                            let v: Vec<f32> = words.iter().take(3).filter_map(|w| w.parse::<f32>().ok()).collect();
                            (if v.len() == 3 { Some(Vec3::new(v[0], v[1], v[2])) } else { None }, 3)
                        }
                    };
                    let dist = words.get(rest).and_then(|w| w.parse::<f32>().ok()).unwrap_or(2.2).clamp(0.8, 8.0);
                    match target {
                        None => "nothing to look at".to_string(),
                        Some(t) => {
                            // On our side of it (a wall display has a wall behind it), facing it, and the
                            // camera cut to behind us (`_CUT_GAMEPLAY_CAM_TO_RELATIVE_HEADING_AND_PITCH`,
                            // fn 0x3CE3DB0: two floats).
                            let (dx, dy) = (me_at.x - t.x, me_at.y - t.y);
                            let l = dx.hypot(dy);
                            let (ux, uy) = if l > 0.3 { (dx / l, dy / l) } else { (1.0, 0.0) };
                            // Looking along (-ux,-uy); we stand 0.6 m to the right of that line.
                            let to = Vec3::new(t.x + ux * dist - uy * 0.6, t.y + uy * dist + ux * 0.6, me_at.z);
                            engine::set_entity_position(local, to, true);
                            engine::set_entity_heading(local, ux.atan2(-uy));
                            let cut = self.native(0x19A2_2EB7_9460_2C16).map(|n| cmd::invoke(n, Args::new().f32(0.0).f32(0.0), 0)).is_some();
                            format!("looking at ({:.1},{:.1},{:.1}) from ({:.1},{:.1},{:.1}), {dist:.1} m, camera cut={cut}", t.x, t.y, t.z, to.x, to.y, to.z)
                        }
                    }
                }
                "bodyref" => {
                    // bodyref MODE [inject]: how players' extra outfit asset (the stash bag) is put on their
                    // bodies here (dedicated::body_ref_mode), and with `inject` every player is treated as
                    // carrying the bag. Bodies are dressed anew.
                    let mode = a.and_then(|v| v.parse::<u8>().ok()).filter(|m| *m <= 3).unwrap_or(0);
                    BODY_REF_TEST.store(mode, Relaxed);
                    if let Ok(mut g) = BODY_REF_INJECT.lock() {
                        *g = (b == Some("inject")).then_some([0x38c6_b1c7, 0x44e2_1c90, 0xff0f_0401]);
                    }
                    self.body_extra.clear();
                    self.body_worn.clear();
                    format!("body ref mode {mode}, inject={}", b == Some("inject"))
                }
                "enter_body" => {
                    // enter_body [SEAT] [car=MODEL]: the nearest player's body on foot gets into the vehicle nearest to it (of that
                    // kind), as `Story::Board` does it; logged every 0.5 s for 9 s.
                    let seat = a.and_then(|w| w.parse::<i32>().ok()).unwrap_or(0);
                    let kind = line.split_whitespace().find_map(|w| w.strip_prefix("car=")).and_then(|m| u32::from_str_radix(m, 16).ok());
                    let me_at = engine::position(local);
                    let body = self.actors.iter().filter(|(_, x)| x.live() && engine::ped_vehicle(x.ptr).is_none()).map(|(id, x)| (engine::position(x.ptr).distance(me_at), *id, x.ptr)).min_by(|x, y| x.0.total_cmp(&y.0));
                    let car = body.and_then(|(_, _, bp)| engine::Pool::Vehicles.live().into_iter().filter(|c| kind.is_none_or(|m| engine::model_of(*c) as u32 == m)).map(|c| (engine::position(c).distance(engine::position(bp)), c)).min_by(|x, y| x.0.total_cmp(&y.0)));
                    // `group=HASH`: only puts all bodies in that relationship group.
                    let group = line.split_whitespace().find_map(|w| w.strip_prefix("group=")).and_then(|m| u32::from_str_radix(m, 16).ok());
                    match (body, car) {
                        _ if group.is_some() => {
                            for x in self.actors.values().filter(|x| x.live()) {
                                cmd::call(&g::SET_PED_RELATIONSHIP_GROUP, Args::new().handle(Handle(engine::script_handle(x.ptr))).u32(group.unwrap_or(0)), 0);
                            }
                            "grouped".to_string()
                        }
                        (Some((_, id, bp)), Some((d, car))) => {
                            self.board_start(local, id, bp, car, seat);
                            self.cmd.enter_watch = Some((bp, car, Instant::now(), Instant::now() - Duration::from_secs(1), format!("seat {seat}")));
                            format!("#{id} into {:08x} {d:.1} m away", engine::model_of(car) as u32)
                        }
                        _ => "no body on foot, or no car".into(),
                    }
                }
                "bodyfire" => {
                    // bodyfire MODE: make the nearest player's body fire its gun 30 m ahead, to find what plays
                    // the gun's own firing (A123: other players' shooting looks wrong). trig =
                    // _SHOOT_TRIGGER_AT_COORDS, coord = SET_PED_SHOOTS_AT_COORD, force = the fire task NPC
                    // copies get, at us. Logged 1.5 s later: ammo before/after and ticks IS_PED_SHOOTING said yes.
                    let me_at = engine::position(local);
                    let body = self.actors.values().filter(|x| x.live()).map(|x| (engine::position(x.ptr).distance(me_at), x.ptr, x.weapon_shown)).min_by(|x, y| x.0.total_cmp(&y.0));
                    match body {
                        None => "no body".to_string(),
                        Some((_, bp, weapon)) => {
                            let hb = Handle(engine::script_handle(bp));
                            let at = engine::position(bp);
                            let h = engine::heading(bp);
                            let target = Vec3::new(at.x - h.sin() * 30.0, at.y + h.cos() * 30.0, at.z + 0.4);
                            let ammo = ammo_of(bp, weapon);
                            let did = match a {
                                Some("trig") => self.native(0xEAAB_194F_B3A8_0D82).map(|n| {
                                    cmd::invoke(n, Args::new().handle(hb).vec3(target).bool(true).f32(1.0).i32(0).f32(1.0), 2);
                                    "_SHOOT_TRIGGER_AT_COORDS"
                                }),
                                Some("coord") => {
                                    cmd::call(&g::SET_PED_SHOOTS_AT_COORD, Args::new().handle(hb).vec3(target).bool(true), 0);
                                    Some("SET_PED_SHOOTS_AT_COORD")
                                }
                                Some("force") => self.native(0xCE08_AD99_DBE9_13D0).map(|n| {
                                    cmd::invoke(n, Args::new().handle(hb).handle(Handle(engine::script_handle(local))).i32(900).u32(0xD6FF_6D61).bool(false), 0);
                                    "_TASK_FORCE_FIRE_AT_ENTITY_WHILE_AIMING at us"
                                }),
                                _ => None,
                            };
                            self.cmd.fire_watch = Some((bp, weapon, ammo, 0, Instant::now(), a.unwrap_or("").to_string()));
                            format!("{} weapon={weapon:08x} ammo={ammo:?}", did.unwrap_or("nothing"))
                        }
                    }
                }
                "killnpc" => {
                    // killnpc [N]: kill our N nearest real NPCs on foot (the host's side of a death; A123).
                    let n = a.and_then(|v| v.parse::<usize>().ok()).unwrap_or(1);
                    let me_at = engine::position(local);
                    let ours: Vec<usize> = self.actors.values().map(|x| x.ptr).chain(self.amb_peds.values().map(|(c, _, _, _)| c.ptr)).collect();
                    let mut near: Vec<(f32, usize)> = engine::Pool::Peds
                        .live()
                        .into_iter()
                        .filter(|p| *p != local && !ours.contains(p) && crate::game::puppet::human_ped(*p) && engine::ped_vehicle(*p).is_none() && engine::death_state(*p) < g::death_state::DYING)
                        .map(|p| (engine::position(p).distance(me_at), p))
                        .collect();
                    near.sort_by(|x, y| x.0.total_cmp(&y.0));
                    let (n_force, n_bullet) = (self.native(N_FORCE_PED_DEATH), self.native(N_SHOOT_SINGLE_BULLET_IGNORE_ENTITY));
                    let done: Vec<String> = near
                        .iter()
                        .take(n)
                        .map(|(d, p)| {
                            let how = if kill_npc(*p, n_force) {
                                "health"
                            } else if let Some(f) = n_bullet {
                                self.cmd.kill_tries += 1;
                                deadly_bullet(f, *p, Handle::NONE, self.cmd.kill_tries);
                                "bullet"
                            } else {
                                "nothing"
                            };
                            format!("#{:04x}@{d:.0}m({how},health_comp={})", engine::entity_id(*p) & 0xffff, ped_has_health(*p))
                        })
                        .collect();
                    format!("killed [{}]", done.join(" "))
                }
                "killcopy" => {
                    // killcopy [N]: kill our N nearest copies of the host's peds (A110: the host's must die too).
                    let n = a.and_then(|v| v.parse::<usize>().ok()).unwrap_or(1);
                    let me = engine::position(local);
                    let mut near: Vec<(f32, u16, usize)> = self.amb_peds.iter().filter(|(_, (c, e, _, _))| c.live() && e.flags & revived_proto::ambient_flags::DEAD == 0 && engine::death_state(c.ptr) < g::death_state::DYING && engine::ped_vehicle(c.ptr).is_none() && ped_has_health(c.ptr)).map(|(k, (c, _, _, _))| (engine::position(c.ptr).distance(me), *k, c.ptr)).collect();
                    near.sort_by(|x, y| x.0.total_cmp(&y.0));
                    let n_force = self.native(N_FORCE_PED_DEATH);
                    let done: Vec<String> = near.iter().take(n).map(|(d, k, p)| { let was = engine::death_state(*p); kill_npc(*p, n_force); format!("#{k:04x}@{d:.0}m(state {was})") }).collect();
                    format!("killed copies [{}]", done.join(" "))
                }
                "facenpc" => {
                    // 0.0.87 `facenpc [MODEL]`: turn us and the camera to the nearest copy of the host's peds (of
                    // that model), for threat tests with the runner's `fire`.
                    let want: Option<u32> = a.and_then(|m| u32::from_str_radix(m, 16).ok());
                    let here = engine::position(local);
                    let best = self
                        .amb_peds
                        .iter()
                        .filter(|(_, (x, e, _, _))| x.live() && want.is_none_or(|m| e.model == m))
                        .map(|(k, (x, e, _, _))| (engine::position(x.ptr).distance(here), *k, x.ptr, e.model))
                        .min_by(|x, y| x.0.total_cmp(&y.0));
                    match best {
                        None => "no copy".into(),
                        Some((d, k, p, m)) => {
                            let at = engine::position(p);
                            let rad = (-(at.x - here.x)).atan2(at.y - here.y);
                            engine::set_ped_heading(local, rad);
                            if let Some(n) = self.native(0x224E_1DBA_852E_7778) {
                                cmd::invoke(n, Args::new().f32(rad.to_degrees()), 0);
                            }
                            format!("facing copy #{k:04x} model={m:08x} {d:.1} m")
                        }
                    }
                }
                "ownpeds" => {
                    // A117 `ownpeds R LABEL`: our own peds (not made by ReVIved) within R m: model, distance, ambient
                    // or script-owned, deletable so far, hidden, and the nearest copy of the host's (same model / any).
                    let r: f32 = a.and_then(|v| v.parse().ok()).unwrap_or(25.0);
                    let here = engine::position(local);
                    let ours: Vec<usize> = self.actors.values().map(|x| x.ptr).chain(self.amb_peds.values().map(|(x, _, _, _)| x.ptr)).collect();
                    let copies: Vec<(u32, Vec3)> = self.amb_peds.values().filter(|(x, _, _, _)| x.live()).map(|(x, e, _, _)| (e.model, engine::position(x.ptr))).collect();
                    let mut rows = Vec::new();
                    for p in engine::Pool::Peds.live() {
                        if p == local || ours.contains(&p) || !super::super::puppet::human_ped(p) {
                            continue;
                        }
                        let at = engine::position(p);
                        let d = at.distance(here);
                        if d > r {
                            continue;
                        }
                        let m = engine::model_of(p) as u32;
                        let same = copies.iter().filter(|(cm, _)| *cm == m).map(|(_, c)| c.distance(at)).fold(f32::INFINITY, f32::min);
                        let any = copies.iter().map(|(_, c)| c.distance(at)).fold(f32::INFINITY, f32::min);
                        rows.push(format!(
                            "{m:08x} d={d:.1} ambient={} tasks={} in_car={} undeletable={} hidden={} copy_same={same:.1} copy_any={any:.1}",
                            engine::is_ambient(p),
                            ped_has_tasks(p),
                            engine::ped_vehicle(p).is_some(),
                            self.undeletable.contains_key(&p),
                            self.staff_hidden.contains(&p) || self.own_hidden.contains(&p)
                        ));
                    }
                    let line = format!("ownpeds: label={} r={r} own={} copies={} | {}", b.unwrap_or("-"), rows.len(), copies.len(), rows.join(" | "));
                    self.cmd.log.push(line);
                    "logged".into()
                }
                "npcs" => {
                    // npcs LABEL: NPC sync counters and, for our copies, how they compare to the host's report.
                    let mut errs: Vec<f32> = Vec::new();
                    let (mut dead_host, mut dead_here, mut in_scn, mut scn_here, mut phone, mut talking, mut dressed) = (0, 0, 0, 0, 0, 0, 0);
                    for (c, e, _, _) in self.amb_peds.values() {
                        if !c.live() { continue; }
                        let act = ped_act(e);
                        let d_here = engine::death_state(c.ptr) >= g::death_state::DYING;
                        dead_host += (e.flags & revived_proto::ambient_flags::DEAD != 0) as u32;
                        dead_here += d_here as u32;
                        in_scn += (act.scenario != 0) as u32;
                        phone += (act.flags & act::PHONE != 0) as u32;
                        talking += (act.flags & act::TALKING != 0) as u32;
                        dressed += c.dressed as u32;
                        if engine::ped_vehicle(c.ptr).is_none() && !d_here {
                            errs.push(engine::position(c.ptr).distance(Vec3::new(e.pos[0] as f32, e.pos[1] as f32, e.pos[2] as f32)));
                        }
                    }
                    scn_here += self.amb_ped_scn.len();
                    let host_down = self.amb_peds.values().filter(|(_, e, _, _)| ped_act(e).flags & act::DOWN != 0).count();
                    let warp_top = PED_WARP_LOG.lock().map(|w| {
                        let mut v: Vec<_> = w.iter().map(|(k, r)| (*k, *r)).collect();
                        v.sort_by(|x, y| y.1.0.cmp(&x.1.0));
                        v.iter().take(4).map(|(k, (n, e, dz, sp))| format!("#{k:04x}x{n} err={e:.1} dz={dz:.1} v={sp:.1}")).collect::<Vec<_>>().join(" ")
                    }).unwrap_or_default();
                    // Clothing: each copy's items read back from the game against the items the host sent for
                    // that ped (up to 100 copies per call): exact = the same set of [item, variant] pairs.
                    let sent = crate::game::AMBIENT_OUTFITS_IN.lock().map(|m| m.clone()).unwrap_or_default();
                    let (mut cmp, mut exact, mut no_host, mut host_items, mut copy_items, mut shared) = (0u32, 0u32, 0u32, 0usize, 0usize, 0usize);
                    let mut missing: BTreeMap<u32, u32> = BTreeMap::new();
                    let mut undressed = 0u32;
                    let mut worst: Option<(usize, String)> = None;
                    let mut refs = (0usize, 0usize, 0usize, 0usize);
                    let mut ab = [(0u32, 0u32, 0usize, 0usize, 0usize); 2];
                    for (k, (c, _, _, _)) in self.amb_peds.iter().filter(|(_, (c, _, _, _))| c.live()).take(100) {
                        let Some(want) = sent.get(k) else { no_host += 1; continue };
                        let have = read_outfit(c.ptr).unwrap_or_default();
                        // The asset references (A115) are compared on their own; the items below without them.
                        let (want, _, want_refs) = outfit_unpack(want);
                        let (have_items, _, have_refs) = outfit_unpack(&have);
                        let have = have_items.to_vec();
                        refs.0 += want_refs.len();
                        refs.1 += have_refs.len();
                        refs.2 += want_refs.iter().filter(|r| have_refs.contains(r)).count();
                        refs.3 += (!want_refs.is_empty() && want_refs == have_refs) as usize;
                        // The copy with the most items missing, in full (A115: which items do not take?).
                        let lacking = want.iter().filter(|i| !have.contains(i)).count();
                        if lacking > worst.as_ref().map_or(0, |w| w.0) {
                            let list = |v: &[[u32; 2]]| v.iter().map(|[h, x]| format!("{h:08x}:{x:x}")).collect::<Vec<_>>().join(",");
                            worst = Some((lacking, format!("#{k:04x} model={:08x} dressed={} host=[{}] copy=[{}]", engine::model_of(c.ptr) as u32, c.dressed, list(want), list(&have))));
                        }
                        cmp += 1;
                        host_items += want.len();
                        copy_items += have.len();
                        let same = want.iter().filter(|i| have.contains(i)).count();
                        for i in want.iter().filter(|i| !have.contains(i)) {
                            *missing.entry(i[0]).or_insert(0u32) += 1;
                        }
                        if !c.dressed { undressed += 1; }
                        shared += same;
                        exact += (same == want.len() && have.len() == want.len()) as u32;
                        // By key parity (A115 A/B: even = outfit asset alone, odd = asset then items).
                        let g = &mut ab[(*k % 2) as usize];
                        g.0 += 1;
                        g.1 += (same == want.len() && have.len() == want.len()) as u32;
                        g.2 += want.len();
                        g.3 += have.len();
                        g.4 += same;
                    }
                    let mut top: Vec<(u32, u32)> = missing.into_iter().collect();
                    top.sort_by(|x, y| y.1.cmp(&x.1));
                    let hidden_now = self.amb_peds.values().filter(|(c, _, _, _)| c.live() && c.pinned).count();
                    self.cmd.log.push(format!("outfit_state: label={} copies_hidden_now={hidden_now} bodies_allowed={} items_bound={} adds_refused={} host_resent={} redressed={} refs_set={} refs[host={} copy={} shared={} copies_with_same_refs={}] preset[mode={} streamed={} applied={} gave_up={} provisional={}] even[compared={} exact={} host_items={} copy_items={} shared={}] odd[compared={} exact={} host_items={} copy_items={} shared={}]", a.unwrap_or("-"), OUTFIT_BODIES_ALLOWED.load(Relaxed), OUTFIT_ITEMS_BOUND.load(Relaxed), OUTFIT_ADD_REFUSED.load(Relaxed), OUTFITS_RESENT.load(Relaxed), OUTFITS_REDRESSED.load(Relaxed), OUTFIT_REFS_SET.load(Relaxed), refs.0, refs.1, refs.2, refs.3, outfit_preset_mode(), PRESETS_STREAMED.load(Relaxed), PRESETS_APPLIED.load(Relaxed), PRESETS_GAVE_UP.load(Relaxed), PRESETS_PROVISIONAL.load(Relaxed), ab[0].0, ab[0].1, ab[0].2, ab[0].3, ab[0].4, ab[1].0, ab[1].1, ab[1].2, ab[1].3, ab[1].4));
                    if let Some((_, w)) = worst {
                        self.cmd.log.push(format!("outfit_sample: label={} filled={} adds_refused={} bodies_allowed={} items_bound={} resent={} redressed={} {w}", a.unwrap_or("-"), OUTFITS_FILLED.load(Relaxed), OUTFIT_ADD_REFUSED.load(Relaxed), OUTFIT_BODIES_ALLOWED.load(Relaxed), OUTFIT_ITEMS_BOUND.load(Relaxed), OUTFITS_RESENT.load(Relaxed), OUTFITS_REDRESSED.load(Relaxed)));
                    }
                    let outfit_line = format!("outfits[compared={cmp} exact={exact} not_yet_dressed={undressed} host_items={host_items} copy_items={copy_items} shared={shared} no_outfit_from_host={no_host} missing_top=[{}]]", top.iter().take(6).map(|(h, n)| format!("{h:08x}x{n}")).collect::<Vec<_>>().join(" "));
                    let mean = if errs.is_empty() { 0.0 } else { errs.iter().sum::<f32>() / errs.len() as f32 };
                    let over1 = errs.iter().filter(|e| **e > 1.0).count();
                    self.cmd.log.push(format!(
                        "npcs: label={} copies={} on_foot={} mean_err={mean:.2} max_err={:.2} over_1m={over1} warps={} unseated={} dressed={dressed} host_dead={dead_host} dead_here={dead_here} kills_sent={} kills_applied={} downs_sent={} kos_applied={} kos_copied={} kills_waiting={} kills_dropped={} forced_deaths={} host_down={host_down} warp_top=[{warp_top}] host_in_scenario={in_scn} scenarios_started={} in_scenario_here={scn_here} host_phone={phone} host_talking={talking} act_on={} {outfit_line}",
                        a.unwrap_or("-"), self.amb_peds.len(), errs.len(), errs.iter().copied().fold(0.0f32, f32::max), PED_WARPS.load(Relaxed), PED_UNSEATED.load(Relaxed), NPC_KILLS_SENT.load(Relaxed), NPC_KILLS_APPLIED.load(Relaxed), NPC_DOWNS_SENT.load(Relaxed), NPC_KOS_APPLIED.load(Relaxed), NPC_KOS_COPIED.load(Relaxed), self.amb_kill_wait.len(), NPC_KILLS_DROPPED.load(Relaxed), NPC_FORCED_DEATHS.load(Relaxed), ACT_SCENARIOS.load(Relaxed), ACT_ON.load(Relaxed)
                    ));
                    self.cmd.log.push(format!(
                        "jolts: label={} total={} near_a_car_copy={} near_a_ped_copy={} last=[{}] car_rest_ticks={} jacks_blocked={} traffic_yield_ticks={} moving_ticks={} with_ped_copy_touching={} with_car_copy_near={} last=[{}] by_kind=[{}] no_collide_ticks={} copies_seen_within_3m={} npcs_scared={} hidden_until_dressed={}",
                        a.unwrap_or("-"), JOLTS.load(Relaxed), JOLTS_BY_CAR.load(Relaxed), JOLTS_BY_PED.load(Relaxed), JOLT_NOTE.lock().map(|n| n.clone()).unwrap_or_default(), CAR_REST_TICKS.load(Relaxed), JACKS_BLOCKED.load(Relaxed), AMB_YIELDS.load(Relaxed), MOVE_TICKS.load(Relaxed), MOVE_BY_PED.load(Relaxed), MOVE_BY_CAR.load(Relaxed), MOVE_NOTE.lock().map(|n| n.clone()).unwrap_or_default(), MOVE_KINDS.lock().map(|m| m.iter().map(|(k, v)| format!("{k}x{v}")).collect::<Vec<_>>().join(" ")).unwrap_or_default(), NO_COLLIDE_TICKS.load(Relaxed), NO_COLLIDE_NEAR.load(Relaxed), NPC_SCARED.load(Relaxed), HIDDEN_UNDRESSED.load(Relaxed)
                    ));
                    "logged".into()
                }
                "door" => {
                    // door open|shut|break N [near|left]: a door of the car we sit in, of the car we last sat in (left), or (near) of the nearest
                    // vehicle within 20 m that no player is in (A114 test).
                    let idx = b.and_then(|v| v.parse::<i32>().ok()).unwrap_or(0);
                    let me = engine::position(local);
                    let car = if c == Some("left") {
                        // The car we last sat in (the trunk check: "opened trunk on host side, client did not see it").
                        self.veh_last_mine.map(|(v, _)| v).filter(|v| engine::Pool::Vehicles.slot_of(*v).is_some())
                    } else if c == Some("near") {
                        let used: Vec<usize> = engine::Pool::Peds.live().into_iter().filter_map(|p| engine::ped_vehicle(p)).collect();
                        engine::Pool::Vehicles.live().into_iter().filter(|v| !used.contains(v)).map(|v| (engine::position(v).distance(me), v)).filter(|(d, _)| *d < 20.0).min_by(|x, y| x.0.total_cmp(&y.0)).map(|(_, v)| v)
                    } else {
                        engine::ped_vehicle(local)
                    };
                    match (car, VehNatives::get(self)) {
                        (Some(car), Some(n)) => {
                            let have = n.read(car);
                            let mut want = have;
                            match a {
                                Some("open") => want[0] |= 1 << idx,
                                Some("shut") => want[0] &= !(1 << idx),
                                Some("break") => want[1] |= 1 << idx,
                                Some("damage") => { want[4] = want[4].saturating_sub(100); want[5] = want[5].saturating_sub(60); }
                                Some("tyre") => want[2] |= 1 << idx,
                                Some("fix") => want = VEH_PRISTINE,
                                _ => {}
                            }
                            n.apply(car, have, want);
                            format!("vehicle #{:04x} {:08x} parts {have:02x?} -> {want:02x?}", engine::entity_id(car) & 0xffff, engine::model_of(car) as u32)
                        }
                        _ => "no vehicle, or a native is missing".into(),
                    }
                }
                "vstat" => {
                    // vstat LABEL: the part states of the car we sit in, of other players' cars and of the
                    // 8 nearest other vehicles, as this game has them (A114).
                    let me = engine::position(local);
                    let line = match VehNatives::get(self) {
                        Some(n) => {
                            let mine = engine::ped_vehicle(local);
                            let mut v: Vec<(f32, String)> = engine::Pool::Vehicles.live().into_iter().map(|car| {
                                let d = engine::position(car).distance(me);
                                let kind = if Some(car) == mine { "mine".to_string() } else if let Some((id, _)) = self.cars.iter().find(|(_, k)| k.ptr == car) { format!("player{id}") } else if let Some((k, _)) = self.amb_cars.iter().chain(self.amb_parked.iter()).find(|(_, k)| k.0.ptr == car) { format!("copy#{k:04x}") } else { format!("world#{:04x}", engine::entity_id(car) & 0xffff) };
                                (d, format!("{kind}@{d:.0}m={:02x?}", n.read(car)))
                            }).filter(|(d, _)| *d < 60.0).collect();
                            v.sort_by(|x, y| x.0.total_cmp(&y.0));
                            v.into_iter().take(9).map(|x| x.1).collect::<Vec<_>>().join(" ")
                        }
                        None => "a native is missing".into(),
                    };
                    self.cmd.log.push(format!("vstat: label={} sent={} applied={} left_reads={} {line}", a.unwrap_or("-"), VEH_STATUS_SENT.load(Relaxed), VEH_STATUS_APPLIED.load(Relaxed), VEH_STATUS_LEFT_READ.load(Relaxed)));
                    "logged".into()
                }
                "cloth" => {
                    // cloth LABEL [copies]: the clothing component of the 8 nearest peds on foot (the title's own,
                    // or with `copies` ours of the host's): body entries, body kind, equipped item instances,
                    // and how many items the title's capture lists (A115).
                    let me = engine::position(local);
                    let want_copies = b == Some("copies");
                    let bodies: Vec<usize> = self.actors.values().map(|a| a.ptr).collect();
                    let mine: Vec<(u16, usize)> = self.amb_peds.iter().map(|(k, (a, _, _, _))| (*k, a.ptr)).collect();
                    let mut v: Vec<(f32, String)> = Vec::new();
                    let mut sum = (0u32, 0u32, 0u32, 0u32);
                    for p in engine::Pool::Peds.live() {
                        let key = mine.iter().find(|(_, q)| *q == p).map(|(k, _)| *k);
                        if p == local || bodies.contains(&p) || key.is_some() != want_copies || !crate::game::puppet::human_ped(p) || engine::ped_vehicle(p).is_some() {
                            continue;
                        }
                        let d = engine::position(p).distance(me);
                        let c = ped_cloth(p);
                        // All of them within 100 m: how many have no body at all (drawn as a bare low-detail
                        // model) and how many wear under 10 items (accessories without clothes).
                        if d <= 100.0 {
                            sum.0 += 1;
                            match c {
                                Some((0, _, _)) | None => sum.1 += 1,
                                Some((_, _, eq)) if eq < 10 => sum.2 += 1,
                                _ => {}
                            }
                            if key.is_some_and(|k| self.amb_peds.get(&k).is_some_and(|(a, _, _, _)| a.pinned)) {
                                sum.3 += 1;
                            }
                        }
                        if d > 40.0 {
                            continue;
                        }
                        v.push((d, format!("#{:04x}/{:08x}@{d:.0}m:{}", key.map_or(engine::entity_id(p) & 0xffff, u32::from), engine::model_of(p) as u32,
                            c.map_or("none".to_string(), |(n, kind, eq)| format!("bodies={n},kind={kind},equipped={eq}")))));
                    }
                    v.sort_by(|x, y| x.0.total_cmp(&y.0));
                    self.cmd.log.push(format!("cloth: label={} {} within_100m={} no_body={} under_10_items={} hidden_copies={} [{}]", a.unwrap_or("-"), if want_copies { "copies" } else { "own" }, sum.0, sum.1, sum.2, sum.3, v.into_iter().take(8).map(|x| x.1).collect::<Vec<_>>().join(" ")));
                    "logged".into()
                }
                "law" => {
                    // law LABEL [copies]: the police (and anyone armed) within 120 m, one line each (A116).
                    let lines = self.law_scan(local, b == Some("copies"));
                    let n = lines.len();
                    for l in lines {
                        self.cmd.log.push(format!("law: label={} {l}", a.unwrap_or("-")));
                    }
                    format!("{n} lines")
                }
                "wanted" => {
                    // wanted N: raise the local player's wanted level to N (0 clears it). A116 tests.
                    let n: i32 = a.and_then(|v| v.parse().ok()).unwrap_or(1);
                    let me = Handle(engine::script_handle(local));
                    match (n, self.native(N_VI_RAISE_PLAYER_WANTED_LEVEL), self.native(N_CLEAR_PLAYER_WANTED_LEVEL)) {
                        (0, _, Some(f)) => { cmd::invoke(f, Args::new().handle(me), 0); "cleared".into() }
                        (n, Some(f), _) if n > 0 => { cmd::invoke(f, Args::new().handle(me).i32(n), 0); format!("raised to {n}") }
                        _ => "native missing".into(),
                    }
                }
                "outfitdump" => {
                    // outfitdump LABEL [copies]: the title's capture of the 4 nearest peds on foot (its own, or
                    // with `copies` ours of the host's), everything the outfit holds (A115).
                    let me = engine::position(local);
                    let want_copies = b == Some("copies");
                    let bodies: Vec<usize> = self.actors.values().map(|a| a.ptr).collect();
                    let mine: Vec<(u16, usize)> = self.amb_peds.iter().map(|(k, (a, _, _, _))| (*k, a.ptr)).collect();
                    let mut v: Vec<(f32, usize, u32)> = engine::Pool::Peds
                        .live()
                        .into_iter()
                        .filter(|p| *p != local && !bodies.contains(p) && crate::game::puppet::human_ped(*p) && engine::ped_vehicle(*p).is_none())
                        .filter_map(|p| {
                            let key = mine.iter().find(|(_, q)| *q == p).map(|(k, _)| *k);
                            (key.is_some() == want_copies).then(|| (engine::position(p).distance(me), p, key.map_or(engine::entity_id(p) & 0xffff, u32::from)))
                        })
                        .collect();
                    v.sort_by(|x, y| x.0.total_cmp(&y.0));
                    let mut n = 0;
                    for (d, p, key) in v.into_iter().take(4) {
                        let h = cmd::call(&g::OUTFIT_CREATE, &Args::new(), 1).u32();
                        if h & 0xffff == 0xffff {
                            break;
                        }
                        let ok = cmd::call(&g::OUTFIT_CAPTURE_PED, Args::new().handle(Handle(engine::script_handle(p))).u32(h), 1).bool();
                        self.cmd.log.push(format!("outfitdump: label={} {} #{key:04x} model={:08x} d={d:.0} cloth={:?} captured={ok} {}", a.unwrap_or("-"), if want_copies { "copy" } else { "own" }, engine::model_of(p) as u32, ped_cloth(p), outfit_dump(h)));
                        cmd::call(&g::OUTFIT_RELEASE, Args::new().u32(h), 0);
                        n += 1;
                    }
                    format!("{n} lines")
                }
                "record" => {
                    // record on|off: the A123 recorder (record.rs); F4 in the game window writes a marker.
                    self.rec.on = a != Some("off");
                    format!("recorder {}", if self.rec.on { "on" } else { "off" })
                }
                "hurtcopy" => {
                    // hurtcopy N: the nearest copy on foot loses N health as if our shot had hit it (A119 test).
                    self.test_hurt_copy = if a == Some("real") { 999.0 } else { a.and_then(|v| v.parse().ok()).unwrap_or(20.0f32).clamp(1.0, 250.0) };
                    "next pass".into()
                }
                "hits" => {
                    // hits LABEL: the A119 counters on this game.
                    self.cmd.log.push(format!(
                        "hits: label={} sent={} by_damage_record={} | host: in={} bullets={} health_checked_landed={} health_set={} no_health_bullet_only={} of_those_recorded_as_damage={} last=[{}]",
                        a.unwrap_or("-"),
                        NPC_HITS_SENT.load(Relaxed), NPC_HITS_BY_RECORD.load(Relaxed), NPC_HITS_IN.load(Relaxed), NPC_HITS_BULLET.load(Relaxed), NPC_HITS_LANDED.load(Relaxed),
                        NPC_HITS_FORCED.load(Relaxed), NPC_HITS_DROPPED.load(Relaxed), NPC_HITS_RECORDED.load(Relaxed), NPC_HIT_LAST.lock().map(|s| s.clone()).unwrap_or_default()
                    ));
                    "1 line".into()
                }
                "copyfire" => {
                    // copyfire N: every armed copy plays N shots as if its original had fired (A116 test).
                    self.test_copy_fire = a.and_then(|v| v.parse().ok()).unwrap_or(2u8).min(4);
                    format!("{} armed copies", self.amb_combat.len())
                }
                "combat" => {
                    // combat LABEL: armed NPCs as this game has them. A host: its own armed peds (weapon,
                    // target player, flags, shots seen), the police it knows and the relationship groups of
                    // the peds on foot within 60 m. A follower: what the host sent and what its copies hold.
                    let me = engine::position(local);
                    let host: Vec<String> = self.npc_combat.iter().take(10).map(|(k, c)| {
                        format!("#{k:04x}:w={:08x} target={} flags={:02x} shots={} ammo={:?} d={:.0}", c.weapon, c.target, c.flags, c.shots, c.ammo, if engine::Pool::Peds.slot_of(c.ped).is_some() { engine::position(c.ped).distance(me) } else { -1.0 })
                    }).collect();
                    let copies: Vec<String> = self.amb_combat.iter().take(10).map(|(k, (w, t, f, n))| {
                        let shown = self.amb_peds.get(k).map_or(0, |(a, _, _, _)| a.weapon_shown);
                        format!("#{k:04x}:w={w:08x} target={t} flags={f:02x} shots={n} copy_holds={shown:08x}")
                    }).collect();
                    let mut groups: BTreeMap<u32, u32> = BTreeMap::new();
                    if let Some(n) = self.native(0x9D26_A0FB_8242_2FB7) {
                        let skip: Vec<usize> = self.actors.values().map(|a| a.ptr).chain(self.amb_peds.values().map(|(a, _, _, _)| a.ptr)).collect();
                        for p in engine::Pool::Peds.live() {
                            if p == local || skip.contains(&p) || !crate::game::puppet::human_ped(p) || engine::position(p).distance(me) > 60.0 || !ped_has_tasks(p) {
                                continue;
                            }
                            *groups.entry(cmd::invoke(n, Args::new().handle(Handle(engine::script_handle(p))), 1).u32()).or_insert(0) += 1;
                        }
                    }
                    self.cmd.log.push(format!(
                        "combat: label={} scared_by_aim={} wanted_here={} wanted_caps={} wanted_heard={:?} host_armed={} [{}] law_peds={} law_sent={} shots_seen={} by_ammo={} sent={} | heard={} copies_armed={} [{}] aim_tasks={} shots_played={} fire_tasks={} copy_shooting_ticks={} self_shooting_ticks={} body_hits_ignored={} | groups_60m=[{}]",
                        a.unwrap_or("-"), NPC_SCARED_BY_AIM.load(Relaxed), LOCAL_WANTED.load(Relaxed), WANTED_CAPS.load(Relaxed), self.wanted.iter().map(|(id, (l, _))| (*id, *l)).collect::<Vec<_>>(),
                        self.npc_combat.len(), host.join(" "), self.law_peds.len(), LAW_SENT.load(Relaxed), NPC_SHOTS_SEEN.load(Relaxed), NPC_SHOTS_BY_AMMO.load(Relaxed), NPC_COMBAT_SENT.load(Relaxed),
                        NPC_COMBAT_HEARD.load(Relaxed), self.amb_combat.len(), copies.join(" "), NPC_AIM_TASKS.load(Relaxed), NPC_SHOTS_PLAYED.load(Relaxed),
                        NPC_FIRE_TASKS.load(Relaxed), NPC_COPY_SHOOTING_TICKS.load(Relaxed), SELF_SHOOTING_TICKS.load(Relaxed), self.hits_ignored,
                        groups.iter().map(|(g, c)| format!("{g:08x}x{c}")).collect::<Vec<_>>().join(" ")
                    ));
                    "logged".into()
                }
                "vlook" => {
                    // vlook LABEL: the look (preset hash, fitted parts) of the 12 nearest vehicles as this game
                    // has them, keyed like the host's report, and how many of our copies match what the host
                    // sent (A114).
                    let me = engine::position(local);
                    let mine = engine::ped_vehicle(local);
                    let fold = |v: &[u32]| look_fold(v);
                    let mut v: Vec<(f32, String)> = engine::Pool::Vehicles.live().into_iter().map(|car| {
                        let d = engine::position(car).distance(me);
                        let kind = if Some(car) == mine {
                            "mine".to_string()
                        } else if let Some((id, _)) = self.cars.iter().find(|(_, k)| k.ptr == car) {
                            format!("player{id}")
                        } else if let Some((k, _)) = self.amb_cars.iter().chain(self.amb_parked.iter()).find(|(_, c)| c.0.ptr == car) {
                            format!("copy#{k:04x}")
                        } else {
                            format!("world#{:04x}", engine::entity_id(car) & 0xffff)
                        };
                        let items = veh_items(car);
                        (d, format!("{kind}@{d:.0}m/{:08x}={:08x}/{}:{:08x}", engine::model_of(car) as u32, veh_preset(car), items.len(), fold(&items)))
                    }).filter(|(d, _)| *d < 60.0).collect();
                    v.sort_by(|x, y| x.0.total_cmp(&y.0));
                    let (mut compared, mut same) = (0u32, 0u32);
                    for (k, (c, _, _)) in self.amb_cars.iter().chain(self.amb_parked.iter()) {
                        if let Some(want) = self.veh_preset_want.get(k).filter(|_| c.live()) {
                            compared += 1;
                            same += (veh_preset(c.ptr) == *want) as u32;
                        }
                    }
                    // The parts: each copy's fitted items against the list the host sent for that key.
                    let (mut lists, mut same_items, mut missing, mut extra) = (0u32, 0u32, 0usize, 0usize);
                    let mut worst: Option<(usize, String)> = None;
                    for (k, (c, _, _)) in self.amb_cars.iter().chain(self.amb_parked.iter()).filter(|(_, (c, _, _))| c.live()) {
                        let Some(want) = self.veh_look_want.get(&(0, *k)) else { continue };
                        let have = veh_items(c.ptr);
                        lists += 1;
                        same_items += (have == *want) as u32;
                        let (m, x) = (want.iter().filter(|i| !have.contains(i)).count(), have.iter().filter(|i| !want.contains(i)).count());
                        missing += m;
                        extra += x;
                        if m + x > worst.as_ref().map_or(0, |w| w.0) {
                            let list = |v: Vec<&u32>| v.iter().take(8).map(|h| format!("{h:08x}")).collect::<Vec<_>>().join(",");
                            worst = Some((m + x, format!("#{k:04x} model={:08x} host_has={} copy_has={} lacking=[{}] beyond=[{}]", engine::model_of(c.ptr) as u32, want.len(), have.len(),
                                list(want.iter().filter(|i| !have.contains(i)).collect()), list(have.iter().filter(|i| !want.contains(i)).collect()))));
                        }
                    }
                    self.cmd.log.push(format!(
                        "vparts: label={} lists_sent={} lists_heard={} copies_with_list={lists} same_parts={same_items} parts_lacking={missing} parts_beyond={extra} calls={} gave_up={} worst=[{}]",
                        a.unwrap_or("-"), VEH_LOOKS_SENT.load(Relaxed), self.veh_look_want.len(), VEH_LOOK_CALLS.load(Relaxed), VEH_LOOKS_GIVEN_UP.load(Relaxed), worst.map_or(String::new(), |w| w.1)
                    ));
                    self.cmd.log.push(format!(
                        "vlook: label={} copies_compared={compared} same_preset={same} applied={} gave_up={} [{}]",
                        a.unwrap_or("-"), VEH_PRESETS_APPLIED.load(Relaxed), VEH_PRESETS_REFUSED.load(Relaxed),
                        v.into_iter().take(12).map(|x| x.1).collect::<Vec<_>>().join(" ")
                    ));
                    "logged".into()
                }
                "weather" => {
                    // weather blend X | weather next HEX: change the local weather state (A113 test: on the
                    // authority, the others must follow).
                    let cur = crate::game::LOCAL_WEATHER.lock().ok().and_then(|w| *w);
                    match (cur, self.native(N_SET_CURR_WEATHER_STATE), a, b) {
                        (Some((p, n, _)), Some(f), Some("blend"), Some(x)) => {
                            let x: f32 = x.parse().unwrap_or(0.5);
                            cmd::invoke(f, Args::new().u32(p).u32(n).f32(x).bool(true), 0);
                            format!("weather set to {p:08x}>{n:08x}@{x:.2}")
                        }
                        (Some((_, n, _)), Some(f), Some("next"), Some(h)) => {
                            let h = u32::from_str_radix(h.trim_start_matches("0x"), 16).unwrap_or(n);
                            cmd::invoke(f, Args::new().u32(n).u32(h).f32(0.5).bool(true), 0);
                            format!("weather set to {n:08x}>{h:08x}@0.50")
                        }
                        _ => "no weather state read yet, or no native".into(),
                    }
                }
                "world" => {
                    let w = crate::game::LOCAL_WEATHER.lock().ok().and_then(|w| *w);
                    self.cmd.log.push(format!("world: label={} {} weather={} weather_sets={}", a.unwrap_or("-"), world_tables_line(), w.map_or("?".into(), |(p, n, b)| format!("{p:08x}>{n:08x}@{b:.2}")), WEATHER_SETS.load(Relaxed)));
                    // A118: who hosts the world here, what we took over, and how many NPCs and cars are around.
                    let host = AMBIENT_HOST.load(Relaxed);
                    let me = engine::position(local);
                    let bodies: Vec<usize> = self.actors.values().map(|a| a.ptr).collect();
                    let (mut on_foot, mut in_cars) = (0u32, 0u32);
                    for p in engine::Pool::Peds.live() {
                        if p == local || bodies.contains(&p) || !crate::game::puppet::human_ped(p) || engine::position(p).distance(me) > 100.0 {
                            continue;
                        }
                        if engine::ped_vehicle(p).is_some() { in_cars += 1 } else { on_foot += 1 }
                    }
                    let cars_100 = engine::Pool::Vehicles.live().into_iter().filter(|v| engine::position(*v).distance(me) <= 100.0).count();
                    self.cmd.log.push(format!(
                        "area: label={} host={} hosting={} handbacks={} claimed_peds={} claimed_cars={} handovers={} taken_peds={} taken_cars={} taken_removed={} copies_peds={} copies_cars={} copies_parked={} peds_on_foot_100m={on_foot} peds_in_cars_100m={in_cars} cars_100m={cars_100} at=({:.0},{:.0},{:.0}) claim_miss[no_ped_of_model={} too_far={} mean_far_m={:.1} unfit={} lacks_tasks/4fa1860/4e371c0/4ef6280/4e59150={:?} made_fit={}] swap[pairs_now={} swapped={} lost={}] note=[{}]",
                        a.unwrap_or("-"), host & 0xff, host & 0x100 != 0, HANDBACKS.load(Relaxed), PEDS_CLAIMED.load(Relaxed), CARS_CLAIMED.load(Relaxed), HANDOVERS.load(Relaxed), self.handed_peds.len(), self.handed_cars.len(), HANDED_REMOVED.load(Relaxed),
                        self.amb_peds.len(), self.amb_cars.len(), self.amb_parked.len(), me.x, me.y, me.z,
                        CLAIM_MISS.0.load(Relaxed), CLAIM_MISS.1.load(Relaxed), CLAIM_MISS.3.load(Relaxed) as f32 / 10.0 / CLAIM_MISS.1.load(Relaxed).max(1) as f32, CLAIM_MISS.2.load(Relaxed), CLAIM_LACKS.iter().map(|c| c.load(Relaxed)).collect::<Vec<_>>(), CLAIM_MADE_FIT.load(Relaxed), self.amb_swap.len(), PEDS_SWAPPED.load(Relaxed), PEDS_SWAP_LOST.load(Relaxed),
                        HANDOVER_NOTE.lock().map(|n| n.clone()).unwrap_or_default()
                    ));
                    "logged".into()
                }
                "amb" if a == Some("cap") => {
                    let n = b.and_then(|v| v.parse::<u32>().ok()).unwrap_or(24);
                    TEST_AMB_CAP.store(n, Relaxed);
                    format!("traffic copies capped at {n}")
                }
                "amb" => {
                    // amb parked|traffic|clear on|off: parts of ambient sync on this client (test only).
                    let bit = match a { Some("parked") => 1, Some("traffic") => 2, Some("clear") => 4, Some("steer") => 8, Some("spin") => 16, _ => 0 };
                    if b == Some("off") {
                        TEST_AMB_PARTS_OFF.fetch_or(bit, Relaxed);
                    } else {
                        TEST_AMB_PARTS_OFF.fetch_and(!bit, Relaxed);
                    }
                    format!("parts off = {:#b}", TEST_AMB_PARTS_OFF.load(Relaxed))
                }
                "footvel" => {
                    let on = a == Some("on");
                    FOOT_VEL.store(on as u32, Relaxed);
                    format!("velocity-driven following = {on}")
                }
                "track" => {
                    // N samples, one per 0.5 s (each command slot), of how far each body is from its player.
                    let line: Vec<String> = peers
                        .iter()
                        .filter_map(|p| {
                            let a = self.actors.get(&p.id)?;
                            let bp = engine::position(a.ptr);
                            Some(format!("{}:err={:.2} speed={:.1}", p.name, (bp.x - p.at.x).hypot(bp.y - p.at.y), p.velocity[0].hypot(p.velocity[1])))
                        })
                        .collect();
                    self.cmd.log.push(format!("track: label={} vel_drives={} {}", a.unwrap_or("-"), VEL_DRIVES.load(Relaxed), line.join(" ")));
                    "logged".into()
                }
                "menu" => {
                    // A143: drive the new F8 menu from runner jobs: `menu open|close`, `menu key up|down|left|right|
                    // enter|back|shiftenter|search` (one press each, taken on the next tick), `menu type TEXT`.
                    match a {
                        Some("open") => {
                            self.menu.open = true;
                            "open".into()
                        }
                        Some("close") => {
                            self.menu.open = false;
                            "closed".into()
                        }
                        Some("key") => match b {
                            Some(k) if crate::game::menu::inject(k) => format!("key {k}"),
                            _ => "keys: up down left right enter back shiftenter search".into(),
                        },
                        Some("type") => {
                            let text: String = line.split_whitespace().skip(2).collect::<Vec<_>>().join(" ");
                            crate::game::menu::inject_text(&text);
                            format!("typed {text:?}")
                        }
                        _ => "menu open|close|key K|type TEXT".into(),
                    }
                }
                "trainer" => {
                    // A137: the F8 menu's trainer actions, for runner jobs. trainer god on|off, wanted on|off, heal,
                    // repair, waypoint, spawn HASH | spawn CATEGORY N, model HASH | model own | model near N,
                    // intocar ID, chat TEXT.., state LABEL.
                    use crate::game::menu::Action;
                    let on = b == Some("on");
                    let action = match a {
                        Some("god") => Some(Action::God(on)),
                        Some("wanted") => Some(Action::NeverWanted(on)),
                        Some("heal") => Some(Action::Heal),
                        Some("repair") => Some(Action::Repair),
                        Some("intocar") => match b.and_then(|v| v.parse().ok()) {
                            Some(id) => Some(Action::IntoCar(id)),
                            // No id: the nearest other player's car.
                            None => {
                                let here = engine::position(local);
                                self.cars.iter().filter(|(_, c)| c.live()).map(|(k, c)| (engine::position(c.ptr).distance(here), *k)).min_by(|x, y| x.0.total_cmp(&y.0)).map(|(_, k)| Action::IntoCar(k))
                            }
                        },
                        Some("chat") => Some(Action::Chat(line.splitn(3, ' ').nth(2).unwrap_or("").to_string())),
                        Some("spawn") => {
                            if self.trainer.vehicles.is_empty() {
                                self.trainer.read_vehicles();
                            }
                            match (b, c.and_then(|v| v.parse::<usize>().ok())) {
                                (Some(cat), Some(n)) => self.trainer.vehicles.iter().find(|(name, _)| name.eq_ignore_ascii_case(cat)).and_then(|(_, l)| l.get(n)).map(|(h, _)| Action::Spawn(*h)),
                                (Some(h), None) => u64::from_str_radix(h.trim_start_matches("0x"), 16).ok().map(Action::Spawn),
                                _ => None,
                            }
                        }
                        Some("model") => match b {
                            Some("own") => Some(Action::Model(None)),
                            Some("near") => {
                                let n: usize = c.and_then(|v| v.parse().ok()).unwrap_or(0);
                                let here = engine::position(local);
                                let mut near: Vec<(f32, u64)> = engine::Pool::Peds.live().into_iter().filter(|p| *p != local && !self.actors.values().any(|x| x.ptr == *p) && super::super::puppet::human_ped(*p)).map(|p| (engine::position(p).distance(here), engine::model_of(p))).collect();
                                near.sort_by(|x, y| x.0.total_cmp(&y.0));
                                near.dedup_by_key(|x| x.1);
                                near.get(n).map(|x| Action::Model(Some(x.1)))
                            }
                            Some(h) => u64::from_str_radix(h.trim_start_matches("0x"), 16).ok().map(|h| Action::Model(Some(h))),
                            None => None,
                        },
                        _ => None,
                    };
                    match (a, action) {
                        (Some("waypoint"), _) => self.menu.waypoint(local),
                        (Some("state"), _) => {
                            let counts: Vec<String> = self.trainer.vehicles.iter().map(|(c, l)| format!("{c}={}", l.len())).collect();
                            format!(
                                "trainer: label={} god={} never_wanted={} wanted={} max_wanted={} min_dmg_mult={:?} in_car={} model={:08x} result={:?} vehicles=[{}]",
                                b.unwrap_or("-"), self.trainer.god_on, self.trainer.never_wanted, engine::wanted_level(local), engine::max_wanted_level(),
                                engine::damage_multipliers(local).map(|m| m.iter().copied().fold(f32::INFINITY, f32::min)), engine::ped_vehicle(local).is_some(),
                                engine::model_of(local) as u32, self.trainer.result, counts.join(" ")
                            )
                        }
                        (_, Some(act)) => {
                            let text = format!("{act:?}");
                            self.menu.actions.push(act);
                            format!("queued {text}")
                        }
                        _ => "usage: trainer god|wanted on|off, heal, repair, waypoint, spawn HASH|CATEGORY N, model HASH|own|near N, intocar ID, chat TEXT, state LABEL".into(),
                    }
                }
                "bodypvp" => {
                    // A140: bodies and our shots: 0 as the game makes them, 1 always open, 2 follow PvP (default).
                    let m: u8 = a.and_then(|v| v.parse().ok()).unwrap_or(2).min(2);
                    trainer::BODY_PVP_MODE.store(m, Relaxed);
                    format!("body pvp mode {m}")
                }
                "bodydmg" => {
                    let line = self.body_report(a.unwrap_or("-"));
                    self.cmd.log.push(line);
                    "logged".into()
                }
                "bodyshot" => self.body_shot(local, a.unwrap_or("us")),
                "bodyaim" => {
                    let args: Vec<&str> = line.split_whitespace().skip(1).collect();
                    let out = self.body_aim(local, &args);
                    if out.len() > 200 {
                        self.cmd.log.push(out);
                        "logged".into()
                    } else {
                        out
                    }
                }
                "strict" => {
                    let on = a == Some("on");
                    crate::game::IN_WORLD_STRICT.store(on, Relaxed);
                    format!("in_world strict (old rule) = {on}")
                }
                // Upgrade GT(a): every marker on this game's map, as the shared mission markers see them.
                "blips" => {
                    let lines = self.blips_dump();
                    let n = lines.len();
                    self.cmd.log.extend(lines);
                    format!("{n} markers, mission flag {}", coop::mission_flag_active())
                }
                "flag" => {
                    // (Without a number: only said. It used to clear the game's own.)
                    if let Some(v) = a {
                        coop::set_mission_flag_byte(u8::from(v == "1"));
                    }
                    format!("mission flag {} own mission {} waiting {}", coop::mission_flag_active(), self.scripts.own_mission(), self.scripts.waiting())
                }
                // `wrecks [LABEL]`: the six nearest cars, how whole they are and whether something is blowing up there.
                "wrecks" => {
                    let here = engine::position(local);
                    let mine = engine::ped_vehicle(local);
                    let mut near: Vec<(f32, usize)> = engine::Pool::Vehicles.live().into_iter().map(|c| (engine::position(c).distance(here), c)).collect();
                    near.sort_by(|x, y| x.0.total_cmp(&y.0));
                    let parts = VehNatives::get(self);
                    for (d, c) in near.into_iter().take(6) {
                        let (h, max) = engine::health_and_max(c);
                        let at = engine::position(c);
                        let going_off = cmd::call(&g::IS_EXPLOSION_IN_SPHERE, Args::new().i32(-1).vec3(at).f32(5.0), 1).bool();
                        let of = self.cars.iter().find(|(_, k)| k.ptr == c).map(|(id, _)| *id);
                        self.cmd.log.push(format!(
                            "car: label={} {:08x} at=({:.1},{:.1},{:.1}) d={d:.1} health={h:.2}/{max:.2} parts={:?} explosion={going_off} mine={} player={of:?} settled={}",
                            a.unwrap_or("-"), engine::model_of(c) as u32, at.x, at.y, at.z, parts.as_ref().map(|n| n.read(c)), mine == Some(c), !world_pending(c)
                        ));
                    }
                    "logged".into()
                }
                // `scripts [LABEL]`: every script that runs, by the hash of its name.
                "scripts" => {
                    let mut t = scripts::running();
                    t.sort_unstable_by_key(|t| t.id);
                    let list: Vec<String> = t.iter().map(|t| format!("{}:{:08x}/{}/{}", t.id, t.name, t.state, scripts::turn(t))).collect();
                    self.cmd.log.push(format!("scripts: label={} n={} {}", a.unwrap_or("-"), t.len(), list.join(" ")));
                    "logged".into()
                }
                // `script_stop HASH`: the game takes it down. `script_mods HASH`: what it is linked with.
                "script_stop" => match a.and_then(|v| u32::from_str_radix(v, 16).ok()) {
                    Some(name) => format!("{:?}", scripts::running().iter().filter(|t| t.name == name).map(|t| (t.id, scripts::stop(t))).collect::<Vec<_>>()),
                    None => "usage: script_stop HASH".into(),
                },
                "script_mods" => {
                    for t in scripts::running() {
                        let m: Vec<String> = scripts::modules(t.at).iter().map(|h| format!("{h:08x}")).collect();
                        self.cmd.log.push(format!("mods: {}:{:08x} n={} {}", t.id, t.name, m.len(), m.join(" ")));
                    }
                    "logged".into()
                }
                // `script_hold on|off`: every mission script.
                "script_hold" => {
                    let on = a == Some("on");
                    let all: Vec<_> = scripts::running().into_iter().filter(scripts::is_mission).collect();
                    format!("{:?}", all.iter().map(|t| (t.id, format!("{:08x}", t.name), scripts::turn(t), scripts::hold(t, on, 0))).collect::<Vec<_>>())
                }
                // `script_state HASH N`: that byte into the state of every script of that name.
                "script_state" => match (a.and_then(|v| u32::from_str_radix(v, 16).ok()), b.and_then(|v| v.parse::<u8>().ok())) {
                    (Some(name), Some(v)) => {
                        let hit: Vec<scripts::Script> = scripts::running().into_iter().filter(|t| t.name == name).collect();
                        for t in &hit {
                            std::ptr::write_volatile((t.at + viper_rt::layout::game::script_thread::STATE) as *mut u8, v);
                        }
                        format!("{hit:?}")
                    }
                    _ => "usage: script_state HASH N".into(),
                },
                // `stage LABEL [M]`: the scenes that run, and everybody within M metres with what they wear.
                // `cast`: how the game holds the people and cars of every cutscene it has loaded.
                "cast" => {
                    let lines = crate::game::dedicated::together::cast_lines();
                    let n = lines.len();
                    self.cmd.log.extend(lines);
                    format!("{n} lines")
                }
                "stage" => {
                    let label = a.unwrap_or("-");
                    for s in engine::anim_scenes().iter().filter(|s| engine::is_cutscene(s) || s.def_flags & 0x44 != 0) {
                        self.cmd.log.push(format!("stage: label={label} scene {:08x} id={} kind={} state={} time={:.1}/{:.1} flags={:02x}", s.name_hash, s.id, s.kind, s.state, s.time, s.duration, s.def_flags));
                    }
                    let (here, most) = (engine::position(local), b.and_then(|v| v.parse().ok()).unwrap_or(40.0));
                    let mut near: Vec<(f32, usize)> = engine::Pool::Peds.live().into_iter().map(|p| (engine::position(p).distance(here), p)).filter(|(d, _)| *d < most).collect();
                    near.sort_by(|x, y| x.0.total_cmp(&y.0));
                    for (d, p) in near.into_iter().take(40) {
                        let who = if p == local {
                            "me".into()
                        } else if let Some((id, x)) = self.actors.iter().find(|(_, x)| x.ptr == p) {
                            format!("player#{id} dressed={}", x.dressed)
                        } else if let Some((k, (x, ..))) = self.amb_peds.iter().find(|(_, (x, ..))| x.ptr == p) {
                            format!("copy#{k:04x} dressed={}", x.dressed)
                        } else {
                            "own".into()
                        };
                        let worn = read_outfit(p).unwrap_or_default();
                        let (items, _, refs) = outfit_unpack(&worn);
                        let at = engine::position(p);
                        self.cmd.log.push(format!("stage: label={label} {d:.1} m {:08x} {who} at=({:.1},{:.1},{:.1}) items={} refs={refs:x?} default={:x?}", engine::model_of(p) as u32, at.x, at.y, at.z, items.len(), preset_default(engine::model_of(p))));
                    }
                    "logged".into()
                }
                // `skip`: F8 "Skip this mission", confirmed.
                "skip" => {
                    crate::game::COOP_SKIP_MISSION_REQ.store(true, std::sync::atomic::Ordering::Release);
                    "asked".into()
                }
                // `guns`: what we carry. `gift HASH AMMO`: as if the host's mission gave it.
                "guns" => format!("{:x?} told {} got {}", self.guns_of(local), self.guns.told, self.guns.got),
                "gift" => match (a.and_then(|v| u32::from_str_radix(v, 16).ok()), b.and_then(|v| v.parse().ok())) {
                    (Some(w), Some(n)) => {
                        self.gift_heard(local, w, n);
                        "asked".into()
                    }
                    _ => "usage: gift HASH AMMO".into(),
                },
                // `shootcar N DAMAGE`: N real bullets of ours into the other player's car.
                "shootcar" => {
                    let n = a.and_then(|v| v.parse::<u32>().ok()).unwrap_or(1).min(60);
                    let damage = b.and_then(|v| v.parse::<i32>().ok()).unwrap_or(40);
                    let car = self.cars.values().find(|k| k.live()).map(|k| k.ptr);
                    match (car, self.native(N_SHOOT_SINGLE_BULLET_IGNORE_ENTITY)) {
                        (Some(car), Some(f)) => {
                            let at = engine::position(car);
                            let gun = held_item(local);
                            for i in 0..n {
                                let from = Vec3::new(at.x + 3.0, at.y + 3.0, at.z + 1.0);
                                let to = Vec3::new(at.x, at.y + (i % 5) as f32 * 0.4 - 0.8, at.z);
                                cmd::invoke(f, Args::new().vec3(from).vec3(to).i32(damage).bool(true).u32(gun).handle(Handle::NONE).bool(true).f32(-1.0).bool(false).handle(Handle::NONE).handle(Handle::NONE), 0);
                            }
                            self.last_local_shot = Some(Instant::now());
                            format!("{n} bullets of {damage} into {:08x}, gun {gun:08x}", engine::model_of(car) as u32)
                        }
                        _ => "no other player's car, or no such command".into(),
                    }
                }
                // `boom KIND [mine|player] [DAMAGE]`: an explosion under the nearest other car, ours, or another player's.
                "boom" => {
                    let kind: u32 = a.and_then(|v| v.parse().ok()).unwrap_or(0);
                    let scale: f32 = c.and_then(|v| v.parse().ok()).unwrap_or(1.0);
                    let here = engine::position(local);
                    let mine = engine::ped_vehicle(local);
                    let car = match b {
                        Some("mine") => mine,
                        Some("player") => self.cars.values().find(|k| k.live()).map(|k| k.ptr),
                        _ => engine::Pool::Vehicles.live().into_iter().filter(|k| Some(*k) != mine)
                            .min_by(|x, y| engine::position(*x).distance(here).total_cmp(&engine::position(*y).distance(here))),
                    };
                    match car {
                        Some(car) => {
                            let at = engine::position(car);
                            self.last_local_shot = Some(Instant::now()); // as if we had fired
                            cmd::call(&g::ADD_EXPLOSION, Args::new().vec3(at).u32(kind).u32(0).f32(scale).bool(true).bool(false).f32(1.0), 0);
                            format!("kind {kind} at {:08x}, {:.1} m away", engine::model_of(car) as u32, at.distance(here))
                        }
                        None => "no such car".into(),
                    }
                }
                "kill" => {
                    set_health(local, 0.0);
                    "health set to 0".into()
                }
                "jump" | "climb" => match self.native(if verb == "jump" { N_TASK_JUMP } else { N_TASK_CLIMB }) {
                    Some(n) => {
                        cmd::invoke(n, Args::new().handle(Handle(engine::script_handle(local))).bool(false), 0);
                        "task given to the local player".into()
                    }
                    None => "native missing".into(),
                },
                "up" => {
                    // Put the local player M metres up (default 1.2) and a little forward: onto what is there.
                    if a == Some("car") {
                        // Onto the roof of the nearest vehicle within 15 m.
                        let me = engine::position(local);
                        let near = engine::Pool::Vehicles.live().into_iter().map(|c| (engine::position(c).distance(me), c)).filter(|(d, _)| *d < 15.0).min_by(|x, y| x.0.total_cmp(&y.0));
                        match near {
                            Some((d, c)) => {
                                let at = engine::position(c);
                                engine::set_ped_position(local, Vec3::new(at.x, at.y, at.z + 1.6), true);
                                self.cmd.log.push(format!("cmd: {line} -> onto {:08x} {d:.1} m away", engine::model_of(c) as u32));
                            }
                            None => self.cmd.log.push(format!("cmd: {line} -> no vehicle within 15 m")),
                        }
                        return;
                    }
                    let m = a.and_then(|v| v.parse::<f32>().ok()).unwrap_or(1.2);
                    let at = engine::position(local);
                    let h = engine::heading(local);
                    let fwd = b.and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
                    engine::set_ped_position(local, Vec3::new(at.x - h.sin() * fwd, at.y + h.cos() * fwd, at.z + m), true);
                    format!("moved up {m} m, forward {fwd} m")
                }
                "shoot" => {
                    // A synthetic shot event (transport + display on the other side); real shots come from
                    // the runner's live `fire` line, which clicks the mouse.
                    let n = a.and_then(|v| v.parse::<usize>().ok()).unwrap_or(1).min(8);
                    let at = engine::position(local);
                    let h = engine::heading(local);
                    let w = held_item(local);
                    let dir = shot_dir(at, h, crate::game::real::live_camera_aim());
                    if let Ok(mut q) = crate::game::LOCAL_SHOTS.lock() {
                        for _ in 0..n {
                            q.push(([at.x as f64, at.y as f64, at.z as f64 + 0.6], dir, w));
                        }
                    }
                    format!("queued {n} shot events, weapon {w:08x}, dir={:.2},{:.2},{:.2} target={:.1},{:.1},{:.1}", dir[0], dir[1], dir[2], at.x + dir[0] * 60.0, at.y + dir[1] * 60.0, at.z + 0.6 + dir[2] * 60.0)
                }
                "cars" => {
                    // Vehicles within R m (default 60): model, place, speed and what this client thinks each is.
                    let r = a.and_then(|v| v.parse::<f32>().ok()).unwrap_or(60.0);
                    let me = engine::position(local);
                    let mine = engine::ped_vehicle(local);
                    let mut v: Vec<(f32, String)> = engine::Pool::Vehicles
                        .live()
                        .into_iter()
                        .filter_map(|c| {
                            let at = engine::position(c);
                            let d = at.distance(me);
                            (d <= r).then(|| {
                                let kind = if Some(c) == mine {
                                    "mine"
                                } else if self.cars.values().any(|k| k.ptr == c) {
                                    "player"
                                } else if self.parked.iter().any(|k| k.ptr == c) {
                                    "left"
                                } else if self.amb_cars.values().any(|k| k.0.ptr == c) {
                                    "ambient-copy"
                                } else if let Some(k) = self.amb_parked.values().find(|k| k.0.ptr == c) {
                                    if k.0.adopted { "parked-same" } else { "parked-copy" }
                                } else {
                                    "world"
                                };
                                let sp = engine::velocity(c).map_or(0.0, |v| v.x.hypot(v.y));
                                (d, format!("{:08x}@{:.0},{:.0},{:.0}/{sp:.0}mps/{kind}", engine::model_of(c) as u32, at.x, at.y, at.z))
                            })
                        })
                        .collect();
                    v.sort_by(|x, y| x.0.total_cmp(&y.0));
                    let n = v.len();
                    let list: Vec<String> = v.into_iter().take(90).map(|x| x.1).collect();
                    self.cmd.log.push(format!("cars: label={} n={n} within={r:.0}m {}", b.unwrap_or("-"), list.join(" ")));
                    format!("{n} vehicles")
                }
                "report" => {
                    let s = self.state_line(local, peers);
                    self.cmd.log.push(format!("state: label={} {s}", a.unwrap_or("-")));
                    "logged".into()
                }
                _ => "unknown command".into(),
            }
        };
        self.cmd.log.push(format!("cmd: {line} -> {result}"));
    }

    /// Us, then every other player as this client has them: what the network said (`net_*`) and what the
    /// body in this game is actually doing (`body_*`).
    pub(super) unsafe fn state_line(&mut self, local: usize, peers: &[Peer]) -> String {
        let me = Handle(engine::script_handle(local));
        let at = engine::position(local);
        let veh = engine::ped_vehicle(local);
        let q0 = |w: &mut World, hash: u64| w.native(hash).map(|n| cmd::invoke(n, &Args::new(), 1).i32());
        let hours = q0(self, N_GET_CLOCK_HOURS);
        let minutes = q0(self, N_GET_CLOCK_MINUTES);
        let aim_cam = self.native(N_IS_AIM_CAM_ACTIVE).map(|n| cmd::invoke(n, &Args::new(), 1).bool());
        let free_aim = self.native(N_IS_PLAYER_FREE_AIMING).map(|n| cmd::invoke(n, Args::new().i32(0), 1).bool());
        let gun_task = self.native(N_GET_IS_TASK_ACTIVE).map(|n| cmd::invoke(n, Args::new().handle(me).i32(0x152), 1).bool());
        let mut s = format!(
            "snaps={} holds={} me=[in_world={} pos={:.1},{:.1},{:.1} vehicle={} weapon={:#x} aim_cam={aim_cam:?} free_aim={free_aim:?} gun_task={gun_task:?} clock={:02}:{:02}]",
            FOOT_SNAPS.load(Relaxed),
            FOOT_HOLDS.load(Relaxed),
            INTERACTIVE.load(Relaxed),
            at.x,
            at.y,
            at.z,
            veh.map_or("none".to_string(), |v| format!("{:08x}", engine::model_of(v) as u32)),
            engine::held_weapon(local) as u64 & 0x1_ffff_ffff,
            hours.unwrap_or(-1),
            minutes.unwrap_or(-1),
        );
        let (sa, sb) = equip_slots(local).unwrap_or((0, 0));
        s.push_str(&format!(
            " item={:08x} slots={sa:08x}/{sb:08x} srv_clock={} clock_sets={} shots_sent={} shots_played={} amb=[copies={} made={} gone={} reports={} seen={}] parked=[have={} made={} same={} cleared={} gone={}] {}",
            held_item(local),
            server_minutes().map_or("none".to_string(), |m| format!("{:02}:{:02}", m as u32 / 60, m as u32 % 60)),
            CLOCK_SETS.load(Relaxed),
            self.shots_sent,
            self.shots_bullet,
            self.amb_cars.len(),
            self.amb_made,
            self.amb_gone,
            self.ambient_reports,
            self.ambient_seen,
            self.amb_parked.len(),
            self.park_made,
            self.park_adopted,
            self.park_cleared,
            self.park_gone,
            INFO_NOTE.lock().map(|n| n.clone()).unwrap_or_default(),
        ));
        let lw = crate::game::LOCAL_WEAPON.load(Relaxed);
        s.push_str(&format!(
            " move=[jump={} climb={} duck={}] body_fx=[jumps={} climbs={} height_fixes={} arm_retries={}]",
            lw >> 33 & 1, lw >> 34 & 1, lw >> 35 & 1,
            JUMPS.load(Relaxed), CLIMBS.load(Relaxed), HEIGHT_FIXES.load(Relaxed), ARM_RETRIES.load(Relaxed),
        ));
        let la = crate::game::LOCAL_AIM.load(Relaxed);
        let cam = crate::game::real::live_camera_aim().map(|(_, f)| ((-f[0]).atan2(f[1]).to_degrees(), f[2].clamp(-1.0, 1.0).asin().to_degrees()));
        s.push_str(&format!(
            " aim=[sent={} cam_yaw={:.0} cam_pitch={:.0} body_heading={:.0}] last_shot_seen=[{}] bodies_fired_real={} body_ammo={} body_shooting_ticks={}",
            la >> 63,
            cam.map_or(f32::NAN, |c| c.0),
            cam.map_or(f32::NAN, |c| c.1),
            engine::heading(local).to_degrees(),
            LAST_SHOT_SEEN.lock().map(|l| l.clone()).unwrap_or_default(),
            self.shots_fired_real,
            self.gunner_ammo,
            BODY_SHOOTING_TICKS.load(Relaxed),
        ));
        for p in peers {
            s.push_str(&format!(
                " net_aim[{}]=[aiming={} yaw={:.0} pitch={} body_heading={:.0} aim_calls={}]",
                p.name,
                p.aiming as u8,
                p.heading.to_degrees(),
                p.aim_pitch.map_or("none".to_string(), |v| format!("{:.0}", v.to_degrees())),
                self.actors.get(&p.id).map_or(f32::NAN, |a| engine::heading(a.ptr).to_degrees()),
                grey::AIM_CALLS.load(Relaxed),
            ));
            s.push_str(&format!(" net_move[{}]=[jump={} climb={} duck={} pinned={}]", p.name, p.jumping as u8, p.climbing as u8, p.crouching as u8,
                self.actors.get(&p.id).is_some_and(|a| a.pinned) as u8));
        }
        for p in peers {
            let body = self.actors.get(&p.id).map(|a| (a.ptr, a.weapon_shown));
            let car = self.cars.get(&p.id).map(|c| (c.model, c.seated, c.adopted));
            let (body_pos, body_veh, body_gun, body_held) = match body {
                Some((ptr, _)) => {
                    let h = Handle(engine::script_handle(ptr));
                    let gun = self.native(N_GET_IS_TASK_ACTIVE).map(|n| cmd::invoke(n, Args::new().handle(h).i32(0x152), 1).bool());
                    let bp = engine::position(ptr);
                    (
                        format!("{:.1},{:.1},{:.1}", bp.x, bp.y, bp.z),
                        engine::ped_vehicle(ptr).map_or("none".to_string(), |v| format!("{:08x}", engine::model_of(v) as u32)),
                        gun,
                        engine::held_weapon(ptr) as u64 & 0x1_ffff_ffff,
                    )
                }
                None => ("none".into(), "none".into(), None, 0),
            };
            let err = body.map_or(f32::NAN, |(ptr, _)| {
                let bp = engine::position(ptr);
                (bp.x - p.at.x).hypot(bp.y - p.at.y)
            });
            s.push_str(&format!(
                " peer[{}]=[err={err:.1}m speed={:.1} net_pos={:.1},{:.1},{:.1} net_weapon={:#x} net_aiming={} net_vehicle={} net_dead={} body_pos={body_pos} body_vehicle={body_veh} body_weapon={body_held:#x} body_shown={:#x} body_gun_task={body_gun:?} car={car:?}]",
                p.name,
                p.velocity[0].hypot(p.velocity[1]),
                p.at.x,
                p.at.y,
                p.at.z,
                p.weapon,
                p.aiming,
                p.vehicle.as_ref().map_or("none".to_string(), |v| format!("{:08x}", v.model)),
                p.dead,
                body.map_or(0, |b| b.1),
            ));
        }
        s
    }
}
