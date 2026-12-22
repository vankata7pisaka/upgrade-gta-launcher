//! Upgrade GT(a): what is each player's own in Story Co-op, kept on their own PC.
//!
//! - **Wallet (the partner's cash).** The partner plays on a copy of the Story Host's save, so every time
//!   their game starts it starts with the host's cash. Their own cash is kept here instead, per protagonist:
//!   once in the world after the game started, the cash is set to what they had (`cash_jason=`,
//!   `cash_lucia=`), and from then on every change they make is written down. The first time there is
//!   nothing written down yet, and what they have then becomes theirs. The Story Host's cash is in their
//!   own save, as in single player, and is never touched.
//! - **Weapons (the partner's).** The same way (`guns.rs`): what they had is given back at the start.
//! - **Two car slots for each player.** The game's own parking spot and garage are in the host's save, so a
//!   car the partner leaves there is gone at the next sync. F8 > Story Co-op has two slots of each
//!   player's own (`car1=`, `car2=`): the model, the paint preset and the fitted parts of the car one sits
//!   in, and back out next to them later (through the trainer's spawner, then the parts go on).
//!
//! The file is `story-coop-mine.txt` next to the DLL (or `REVIVED_MINE_FILE`), `key=value` lines.

use super::*;
use revived_proto::coop_role;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// `joaat("CURRENCY_CASH")`: cash is an item in the protagonist's inventory (VIper's `Item::CURRENCY_CASH`).
const CASH: u32 = 0x7C40_7083;
/// The most the game's inventory takes in one transaction.
const MOST_AT_ONCE: u32 = 10_000_000;
/// In the world this long before the wallet is read (the save's cash is filled in after the spawn).
const SETTLE: Duration = Duration::from_secs(6);
/// Wallet checks and car work run this often.
const EVERY: Duration = Duration::from_millis(1000);
pub const SLOTS: usize = 2;

/// For the F8 menu (it has no access to `World`): the wallet line and each slot's car.
pub static VIEW: std::sync::Mutex<(String, [String; SLOTS])> =
    std::sync::Mutex::new((String::new(), [String::new(), String::new()]));

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SavedCar {
    pub model: u64,
    pub preset: u32,
    pub items: Vec<u32>,
}

impl SavedCar {
    fn to_line(&self) -> String {
        let items: Vec<String> = self.items.iter().map(|i| format!("{i:08x}")).collect();
        format!("{:016x};{:08x};{}", self.model, self.preset, items.join(","))
    }

    fn parse(v: &str) -> Option<Self> {
        let mut f = v.split(';');
        let model = u64::from_str_radix(f.next()?.trim(), 16).ok().filter(|m| *m != 0)?;
        let preset = f.next().and_then(|p| u32::from_str_radix(p.trim(), 16).ok()).unwrap_or(0);
        let mut items: Vec<u32> = f
            .next()
            .map(|l| l.split(',').filter_map(|i| u32::from_str_radix(i.trim(), 16).ok()).collect())
            .unwrap_or_default();
        items.sort_unstable();
        Some(Self { model, preset, items })
    }
}

/// What the file holds.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Book {
    /// Cash per protagonist (`coop_role`).
    pub cash: BTreeMap<u8, u32>,
    pub cars: [Option<SavedCar>; SLOTS],
    /// The partner's weapons and their ammo, per protagonist (`guns.rs`).
    pub guns: BTreeMap<u8, BTreeMap<u32, u32>>,
}

fn guns_line(guns: &BTreeMap<u32, u32>) -> String {
    guns.iter().map(|(h, n)| format!("{h:08x}:{n}")).collect::<Vec<_>>().join(",")
}

fn guns_parse(v: &str) -> BTreeMap<u32, u32> {
    v.split(',')
        .filter_map(|g| {
            let (h, n) = g.trim().split_once(':')?;
            Some((u32::from_str_radix(h, 16).ok().filter(|h| *h != 0)?, n.parse().ok()?))
        })
        .collect()
}

impl Book {
    pub fn parse(text: &str) -> Self {
        let mut b = Book::default();
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            match k {
                "cash_jason" => {
                    if let Ok(n) = v.parse() {
                        b.cash.insert(coop_role::JASON, n);
                    }
                }
                "cash_lucia" => {
                    if let Ok(n) = v.parse() {
                        b.cash.insert(coop_role::LUCIA, n);
                    }
                }
                "guns_jason" => {
                    b.guns.insert(coop_role::JASON, guns_parse(v));
                }
                "guns_lucia" => {
                    b.guns.insert(coop_role::LUCIA, guns_parse(v));
                }
                "car1" => b.cars[0] = SavedCar::parse(v),
                "car2" => b.cars[1] = SavedCar::parse(v),
                _ => {}
            }
        }
        b
    }

    pub fn text(&self) -> String {
        let mut out = String::from("# Upgrade GT(a) Story Co-op: your own cash, weapons and car slots (written by the game)\n");
        for (role, key) in [(coop_role::JASON, "cash_jason"), (coop_role::LUCIA, "cash_lucia")] {
            if let Some(n) = self.cash.get(&role) {
                out.push_str(&format!("{key}={n}\n"));
            }
        }
        for (role, key) in [(coop_role::JASON, "guns_jason"), (coop_role::LUCIA, "guns_lucia")] {
            if let Some(g) = self.guns.get(&role) {
                out.push_str(&format!("{key}={}\n", guns_line(g)));
            }
        }
        for (i, car) in self.cars.iter().enumerate() {
            if let Some(c) = car {
                out.push_str(&format!("car{}={}\n", i + 1, c.to_line()));
            }
        }
        out
    }
}

fn file() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("REVIVED_MINE_FILE").filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(p));
    }
    crate::core::entry::dll_dir().map(|d| d.join("story-coop-mine.txt"))
}

#[derive(Default)]
pub struct Mine {
    book: Option<Book>,
    at: Option<Instant>,
    /// When the local player was first seen in the world, playable.
    playing_since: Option<Instant>,
    /// The protagonist the wallet was set for in this run, and whether it is done.
    wallet_for: Option<u8>,
    wallet_set: bool,
    /// Setting the wallet: when it was last asked for, and how many times.
    setting: Option<(Instant, u8)>,
    /// A slot's car on its way: (the car, asked for at), then its parts once the spawner made it.
    taking: Option<(SavedCar, Instant)>,
    log: Vec<String>,
}

impl Mine {
    pub(super) fn book(&mut self) -> &mut Book {
        self.book.get_or_insert_with(|| file().and_then(|f| std::fs::read_to_string(f).ok()).map(|t| Book::parse(&t)).unwrap_or_default())
    }

    pub(super) fn write(&mut self) {
        let text = self.book().text();
        if let Some(f) = file() {
            let tmp = f.with_extension("tmp");
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, &f);
            }
        }
    }
}

fn cash_of(local: usize) -> Option<(usize, u32)> {
    // SAFETY: the live local ped; the inventory the title returns for it.
    unsafe {
        let inv = engine::inventory(local);
        (inv != 0).then(|| (inv, engine::item_count(inv, CASH)))
    }
}

fn car_label(vehicles: &[(&'static str, Vec<(u64, String)>)], model: u64) -> String {
    vehicles
        .iter()
        .flat_map(|(_, l)| l.iter())
        .find(|(h, _)| *h == model)
        .map_or_else(|| format!("car {:08x}", model as u32), |(_, l)| l.clone())
}

impl World {
    /// Every game-thread tick, from `coop_tick` (only in Story Co-op).
    pub(super) fn mine_tick(&mut self, local: usize, my_role: u8, is_host: bool) {
        let playing = INTERACTIVE.load(Relaxed) && !IN_MENU.load(Relaxed);
        if !playing {
            return;
        }
        let since = *self.mine.playing_since.get_or_insert_with(Instant::now);
        if self.mine.at.is_some_and(|t| t.elapsed() < EVERY) {
            return;
        }
        self.mine.at = Some(Instant::now());
        if since.elapsed() >= SETTLE && !is_host && my_role != coop_role::NONE {
            self.wallet_step(local, my_role);
        } else if is_host {
            self.mine.wallet_for = None;
        }
        self.taking_step(local);
        self.mine_view(local, is_host);
        if self.menu.log.is_none() && !self.mine.log.is_empty() {
            self.menu.log = Some(self.mine.log.remove(0));
        }
    }

    fn wallet_step(&mut self, local: usize, role: u8) {
        let Some((inv, have)) = cash_of(local) else { return };
        if self.mine.wallet_for != Some(role) {
            self.mine.wallet_for = Some(role);
            self.mine.wallet_set = false;
            self.mine.setting = None;
        }
        let want = self.mine.book().cash.get(&role).copied();
        if !self.mine.wallet_set {
            let Some(want) = want else {
                // Nothing written down yet: what they have now is theirs.
                self.mine.book().cash.insert(role, have);
                self.mine.write();
                self.mine.wallet_set = true;
                self.mine.log.push(format!("story-coop: your own cash starts at ${have}"));
                return;
            };
            if have == want {
                self.mine.wallet_set = true;
                if self.mine.setting.is_some() {
                    self.mine.log.push(format!("story-coop: your own cash is back: ${want}"));
                }
                self.mine.setting = None;
                return;
            }
            // Transactions land on a later frame: ask, then look again 2 s later; at most 4 times.
            let (asked, tries) = self.mine.setting.unwrap_or((Instant::now() - Duration::from_secs(10), 0));
            if asked.elapsed() < Duration::from_secs(2) {
                return;
            }
            if tries >= 4 {
                self.mine.wallet_set = true;
                self.mine.log.push(format!("story-coop: the game kept ${have} (your own: ${want})"));
                return;
            }
            // SAFETY: the live local ped's inventory; cash is an item the title defines.
            unsafe {
                if want > have {
                    engine::give_items(inv, CASH, (want - have).min(MOST_AT_ONCE));
                } else {
                    engine::take_items(inv, CASH, (have - want).min(MOST_AT_ONCE));
                }
            }
            self.mine.setting = Some((Instant::now(), tries + 1));
            return;
        }
        if want != Some(have) {
            self.mine.book().cash.insert(role, have);
            self.mine.write();
        }
    }

    /// F8: the car we sit in into `slot`.
    pub(super) fn car_store(&mut self, local: usize, slot: usize) {
        // SAFETY: the live local ped.
        let Some(car) = (unsafe { engine::ped_vehicle(local) }) else {
            self.trainer.done("get in the car you want to keep first".into());
            return;
        };
        // SAFETY: a live vehicle the title gave for our ped.
        let model = unsafe { engine::model_of(car) };
        if model == 0 || slot >= SLOTS {
            self.trainer.done("the game did not say which car this is".into());
            return;
        }
        let saved = SavedCar { model, preset: veh_preset(car), items: veh_items(car) };
        let label = car_label(&self.trainer.vehicles, model);
        self.mine.book().cars[slot] = Some(saved);
        self.mine.write();
        self.trainer.done(format!("{label} kept in your slot {}", slot + 1));
    }

    /// F8: the car in `slot` next to us (the trainer's spawner makes it and seats us; the parts go on after).
    pub(super) fn car_take(&mut self, slot: usize) {
        let Some(car) = self.mine.book().cars.get(slot).cloned().flatten() else {
            self.trainer.done(format!("your slot {} is empty", slot + 1));
            return;
        };
        self.trainer.spawn_wait = Some((car.model, Instant::now()));
        self.models.pending.remove(&trainer::SPAWN_KEY);
        self.mine.taking = Some((car, Instant::now()));
    }

    fn taking_step(&mut self, _local: usize) {
        let Some((car, asked)) = self.mine.taking.clone() else { return };
        if asked.elapsed() > Duration::from_secs(25) {
            self.mine.taking = None;
            return;
        }
        let Some(ptr) = self.trainer.spawned else { return };
        // SAFETY: the trainer's car while the pool still has it.
        if engine::Pool::Vehicles.slot_of(ptr).is_none() || unsafe { engine::model_of(ptr) } != car.model {
            return;
        }
        if asked.elapsed() < Duration::from_millis(2500) {
            return;
        }
        let h = Handle(unsafe { engine::script_handle(ptr) });
        if car.preset != 0 && veh_preset(ptr) != car.preset {
            if let Some(n) = self.native(N_APPLY_VEHICLE_PRESET_BY_HASH) {
                // SAFETY: a live, settled vehicle; (vehicle, preset hash) as the title declares it.
                unsafe { cmd::invoke(n, Args::new().handle(h).u32(car.preset), 0) };
            }
        }
        if let (Some(n_add), Some(n_remove)) = (self.native(N_VEHICLE_ADD_ITEM), self.native(N_VEHICLE_REMOVE_ITEM)) {
            let have = veh_items(ptr);
            // SAFETY: as `veh_preset_tick`: (vehicle, item hash); an unknown hash does nothing.
            unsafe {
                for item in have.iter().filter(|i| car.items.binary_search(i).is_err()) {
                    cmd::invoke(n_remove, Args::new().handle(h).u32(*item), 0);
                }
                for item in car.items.iter().filter(|i| have.binary_search(i).is_err()) {
                    cmd::invoke(n_add, Args::new().handle(h).u32(*item), 0);
                }
            }
        }
        if asked.elapsed() > Duration::from_secs(6) {
            self.mine.taking = None;
        }
    }

    fn mine_view(&mut self, local: usize, is_host: bool) {
        let wallet = if is_host {
            "your own save's".to_string()
        } else {
            match cash_of(local) {
                Some((_, n)) if self.mine.wallet_set => format!("${n}, kept on your PC"),
                Some(_) => "being set...".into(),
                None => String::new(),
            }
        };
        let vehicles = &self.trainer.vehicles;
        let book = self.mine.book.clone().unwrap_or_default();
        let slots = [0, 1].map(|i| book.cars[i].as_ref().map_or_else(|| "empty".to_string(), |c| car_label(vehicles, c.model)));
        if let Ok(mut v) = VIEW.lock() {
            *v = (wallet, slots);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_book_reads_back_what_it_wrote() {
        let mut b = Book::default();
        b.cash.insert(coop_role::JASON, 1234);
        b.cash.insert(coop_role::LUCIA, 0);
        b.cars[1] = Some(SavedCar { model: 0x1234_5678_9abc_def0, preset: 0xdead_beef, items: vec![1, 0xffff_ffff] });
        b.guns.insert(coop_role::JASON, BTreeMap::from([(0x298D_4E30, 120), (0xA271_9263, 0)]));
        b.guns.insert(coop_role::LUCIA, BTreeMap::new());
        let again = Book::parse(&b.text());
        assert_eq!(again, b);
    }

    #[test]
    fn a_damaged_line_is_left_out() {
        let b = Book::parse("cash_jason=12x\ncar1=zz;0;\ncar2=00000000000000ff;;\nother=1\n");
        assert!(b.cash.is_empty());
        assert_eq!(b.cars[0], None);
        assert_eq!(b.cars[1], Some(SavedCar { model: 0xff, preset: 0, items: vec![] }));
    }
}
