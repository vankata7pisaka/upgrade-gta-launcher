//! A86 discovery probe: how a GTA VI car's paint is stored, so `VehicleState.colours` (B102) can be filled.
//!
//! GTA VI has no GTA V-style paint indices that we can name: the 816 ScriptHookVI names (A76) have no
//! GET/SET_VEHICLE_COLOURS. VIper models a car's look as **customisation items** ("recipes" in the SDK's names:
//! hashes, each with a slot, installed on the vehicle's appearance component) plus a **tint RGB** in the
//! drawable's shader parameters. This probe logs both for the nearest car, and (mode 2) tries a write, so a
//! runner job can tell which items are paint and whether the tint is the body colour.
//!
//! `REVIVED_PAINT_PROBE`: unset/0 = off (default, nothing runs); 1 = read only; 2 = read, then once per car:
//! set the tint to (255, 32, 32) and install the first allowed item that isn't installed, through VIper's
//! `ADD_VEHICLE_CUSTOM_ITEM` hash (`0xBAF45734DD937C4E`), then read back 3 s later. VIper and the SDK disagree
//! on that hash: the SDK calls `0xBAF4…` REMOVE_VEHICLE_RECIPE and `0xF8D9…` ADD_VEHICLE_RECIPE, VIper the
//! reverse. The readback settles it.
//!
//! The result goes into the dedicated report line as ` paint=...` (only while the probe is on).

use std::time::{Duration, Instant};

use viper_rt::{
    command::{self as cmd, Args, Handle},
    engine,
    layout::game as g,
};

#[derive(Default)]
pub struct PaintProbe {
    mode: u8,
    last_read: Option<Instant>,
    /// The car being watched (pointer) and when it was first seen.
    car: Option<(usize, Instant)>,
    /// Mode 2: (item tried, when written) once the write is done for this car.
    wrote: Option<(u32, Instant)>,
    /// Mode 2: the verdict for the current car, once read back.
    verdict: String,
    note: String,
    /// REVIVED_PAINT_ADD=sdk: install with 0xF8D9720AB9633C40 (the SDK's ADD_VEHICLE_RECIPE; a86-01 showed
    /// VIper's ADD hash 0xBAF4… removes an allowed item instead). Default: VIper's.
    add_sdk: bool,
    /// REVIVED_PAINT_TARGET=parked: skip the local player's own car.
    parked_only: bool,
    /// Mode 3: cars whose shader parameters were dumped already.
    dumped: Vec<usize>,
    /// Mode 4: writes done.
    writes: u32,
    /// Mode 3: lines for the menu log (one per car), taken by `take_log`.
    pub log: Vec<String>,
}

impl PaintProbe {
    pub fn from_env() -> Self {
        let mode = std::env::var("REVIVED_PAINT_PROBE").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0);
        let var = |k: &str| std::env::var(k).unwrap_or_default();
        PaintProbe { mode, add_sdk: var("REVIVED_PAINT_ADD") == "sdk", parked_only: var("REVIVED_PAINT_TARGET") == "parked", ..Default::default() }
    }

    pub fn on(&self) -> bool {
        self.mode > 0
    }

    /// Called from the world tick with the local player's ped (live, human). Reads every 2 s.
    pub fn tick(&mut self, local: usize) {
        if self.mode == 0 || self.last_read.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
            return;
        }
        self.last_read = Some(Instant::now());
        if self.mode == 3 {
            self.dump_near(local);
            return;
        }
        if self.mode == 4 {
            self.write_own(local);
            return;
        }
        // SAFETY: a live human ped (the caller checked); vehicles come from the live pool.
        let me = unsafe { engine::position(local) };
        let mine = unsafe { engine::ped_vehicle(local) };
        let parked_only = self.parked_only;
        let near = mine.filter(|_| !parked_only).or_else(|| {
            engine::Pool::Vehicles
                .live()
                .into_iter()
                .filter(|c| Some(*c) != mine || !parked_only)
                .map(|c| (unsafe { engine::position(c) }.distance(me), c))
                .filter(|(d, _)| *d < 30.0)
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .map(|(_, c)| c)
        });
        let Some(car) = near else {
            self.note = "no car within 30 m".into();
            return;
        };
        if self.car.map(|(p, _)| p) != Some(car) {
            self.car = Some((car, Instant::now()));
            self.wrote = None;
            self.verdict.clear();
        }
        // SAFETY: `car` is a live vehicle from the pool (or the ped's own vehicle).
        let (tint, appearance, installed, allowed) = unsafe {
            (
                engine::vehicle_tint(car),
                engine::has_vehicle_appearance(car),
                engine::vehicle_installed_custom_items(car),
                engine::vehicle_custom_items(car),
            )
        };
        let q = |x: f32| (x.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        let tint_s = tint.map_or("none".to_string(), |c| format!("{},{},{}", q(c[0]), q(c[1]), q(c[2])));
        // Installed items with their slot (from the allowed list; `?` = not in it).
        let slot_of = |h: u32| allowed.iter().find(|(a, _)| *a == h).map_or("?".to_string(), |(_, s)| s.to_string());
        let inst_s = installed.iter().take(16).map(|h| format!("{h:08x}/{}", slot_of(*h))).collect::<Vec<_>>().join(",");
        let mut slots: Vec<(u32, u32)> = Vec::new();
        for (_, s) in &allowed {
            match slots.iter_mut().find(|(k, _)| k == s) {
                Some((_, n)) => *n += 1,
                None => slots.push((*s, 1)),
            }
        }
        slots.sort();
        let slots_s = slots.iter().map(|(s, n)| format!("{s}:{n}")).collect::<Vec<_>>().join(",");

        if self.mode >= 2 && appearance {
            let since = self.car.map_or(Duration::ZERO, |(_, t)| t.elapsed());
            match self.wrote {
                None if since >= Duration::from_secs(4) => {
                    let want_slot: u32 = std::env::var("REVIVED_PAINT_SLOT").ok().and_then(|v| v.parse().ok()).unwrap_or(2);
                    let pick = allowed
                        .iter()
                        .filter(|(h, s)| *s == want_slot && !installed.contains(h))
                        .map(|(h, _)| *h)
                        .next()
                        .or_else(|| allowed.iter().map(|(h, _)| *h).find(|h| !installed.contains(h)));
                    // SAFETY: (Handle, i32, i32, i32) and (Handle, u32) per VIper's layout; the appearance
                    // component exists (VIper's guard for ADD).
                    unsafe {
                        let h = Handle(engine::script_handle(car));
                        cmd::call(&g::SET_VEHICLE_TINT_RGB, Args::new().handle(h).u32(255).u32(32).u32(32), 0);
                        if let Some(item) = pick {
                            // VIper names 0xF8D9… REMOVE_VEHICLE_CUSTOM_ITEM; the SDK names it ADD_VEHICLE_RECIPE.
                            let site = if self.add_sdk { &g::REMOVE_VEHICLE_CUSTOM_ITEM } else { &g::ADD_VEHICLE_CUSTOM_ITEM };
                            cmd::call(site, Args::new().handle(h).u32(item), 0);
                        }
                    }
                    self.wrote = Some((pick.unwrap_or(0), Instant::now()));
                }
                Some((item, at)) if self.verdict.is_empty() && at.elapsed() >= Duration::from_secs(3) => {
                    let tint_ok = tint.is_some_and(|c| q(c[0]) == 255 && q(c[1]) == 32 && q(c[2]) == 32);
                    let added = item != 0 && installed.contains(&item);
                    self.verdict = format!(
                        "write: tint_readback={} item={item:08x} via={} result={} allowed_after={}",
                        if tint_ok { "yes" } else { "no" },
                        if self.add_sdk { "0xF8D9" } else { "0xBAF4" },
                        if item == 0 { "n/a" } else if added { "installed" } else { "not_installed" },
                        allowed.len()
                    );
                }
                _ => {}
            }
        }
        // SAFETY: as above.
        let model = unsafe { engine::model_of(car) } as u32;
        self.note = format!(
            "car={model:08x} own={} appearance={} tint={tint_s} installed[{}]={inst_s} allowed[{}] slots={slots_s}{}{}",
            mine == Some(car),
            appearance,
            installed.len(),
            allowed.len(),
            if self.verdict.is_empty() { "" } else { " " },
            self.verdict
        );
    }

    /// Mode 3: the first 0x200 bytes of each nearby car's shader parameters (component 0x15 of its
    /// drawable, where the tint lives at +0x154) as f32, once per car, to diff cars of one model with
    /// different paint.
    fn dump_near(&mut self, local: usize) {
        // SAFETY: a live ped and live pool vehicles; reads are pointer-checked (`plausible` in VIper,
        // `read_into` here).
        let me = unsafe { engine::position(local) };
        let mut cars: Vec<(f32, usize)> = engine::Pool::Vehicles
            .live()
            .into_iter()
            .map(|c| (unsafe { engine::position(c) }.distance(me), c))
            .filter(|(d, c)| *d < 60.0 && !self.dumped.contains(c))
            .collect();
        cars.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (d, car) in cars.into_iter().take(3) {
            self.dumped.push(car);
            let drawable = unsafe { engine::rd::<usize>(car + g::ENTITY_DRAWABLE) };
            if !crate::game::mem::ptr_ok(drawable) {
                continue;
            }
            let f = unsafe {
                core::mem::transmute::<usize, extern "C" fn(usize) -> usize>(viper_rt::link::game_addr(g::ENTITY_SHADER_PARAMS.rva))
            };
            let params = f(drawable);
            if !crate::game::mem::ptr_ok(params) {
                continue;
            }
            let mut raw = [0u8; 0x200];
            if !crate::game::mem::read_into(params, &mut raw) {
                continue;
            }
            let vals: Vec<String> = raw
                .chunks_exact(4)
                .map(|c| {
                    let v = f32::from_le_bytes([c[0], c[1], c[2], c[3]]);
                    if v.is_finite() && v.abs() < 1.0e6 { format!("{v:.3}") } else { format!("x{:08x}", u32::from_le_bytes([c[0], c[1], c[2], c[3]])) }
                })
                .collect();
            let model = unsafe { engine::model_of(car) } as u32;
            self.log.push(format!("paint dump car={model:08x} ptr={car:x} dist={d:.0}m params+0..0x200: {}", vals.join(" ")));
        }
        self.note = format!("dumped {} cars", self.dumped.len());
    }

    /// The shader parameter block of a car's drawable (VIper's `ENTITY_SHADER_PARAMS`), if any.
    fn params_of(car: usize) -> Option<usize> {
        // SAFETY: `car` is a live vehicle; pointers are checked before use.
        let drawable = unsafe { engine::rd::<usize>(car + g::ENTITY_DRAWABLE) };
        if !crate::game::mem::ptr_ok(drawable) {
            return None;
        }
        let f = unsafe {
            core::mem::transmute::<usize, extern "C" fn(usize) -> usize>(viper_rt::link::game_addr(g::ENTITY_SHADER_PARAMS.rva))
        };
        let params = f(drawable);
        crate::game::mem::ptr_ok(params).then_some(params)
    }

    /// Mode 4 (a86-04): 8 s after the local player is in a car, write the two RGB triples at
    /// +0x1e4 and +0x1f0 of its shader parameters (REVIVED_PAINT_WRITE "r,g,b,r,g,b", 0..1; default red
    /// then blue), keep writing every 2 s, and log what was there and what reads back before each write.
    fn write_own(&mut self, local: usize) {
        // SAFETY: a live ped.
        let Some(car) = (unsafe { engine::ped_vehicle(local) }) else {
            self.note = "not in a car".into();
            return;
        };
        if self.car.map(|(p, _)| p) != Some(car) {
            self.car = Some((car, Instant::now()));
        }
        let Some(params) = Self::params_of(car) else {
            self.note = "no shader params".into();
            return;
        };
        let read6 = |at: usize| -> [f32; 6] {
            let mut raw = [0u8; 28];
            crate::game::mem::read_into(at + 0x1e4, &mut raw);
            let f = |i: usize| f32::from_le_bytes([raw[i], raw[i + 1], raw[i + 2], raw[i + 3]]);
            [f(0), f(4), f(8), f(12), f(16), f(20)]
        };
        let now = read6(params);
        let since = self.car.map_or(Duration::ZERO, |(_, t)| t.elapsed());
        if since < Duration::from_secs(8) {
            self.note = format!("car in {:.0}s: +0x1e4..0x1f8 = {:.3?}", since.as_secs_f32(), now);
            return;
        }
        let want: Vec<f32> = std::env::var("REVIVED_PAINT_WRITE")
            .ok()
            .map(|v| v.split(',').filter_map(|x| x.trim().parse().ok()).collect())
            .filter(|v: &Vec<f32>| v.len() == 6)
            .unwrap_or_else(|| vec![1.0, 0.0, 0.0, 0.0, 0.0, 1.0]);
        let mut bytes = Vec::with_capacity(28);
        // +0x1f0 follows +0x1ec directly: six packed floats.
        for v in &want {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        // SAFETY: inside the parameter block we just read (0x200 bytes long in a86-03).
        let ok = unsafe { crate::game::mem::write_bytes(params + 0x1e4, &bytes) };
        let held = (now[0] - want[0]).abs() < 1e-3 && (now[5] - want[5]).abs() < 1e-3;
        self.writes += 1;
        self.note = format!("writes={} write_ok={ok} before_this_write={:.3?} kept_since_last={held}", self.writes, now);
    }

    /// ` paint=...` for the report line, or nothing while off.
    pub fn report(&self) -> String {
        if self.mode == 0 {
            String::new()
        } else {
            format!(" paint=[{}]", self.note)
        }
    }
}
