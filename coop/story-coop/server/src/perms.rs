//! B127 part 2 (ROADMAP P3.1): roles and named permission nodes, checked by the server before it acts on or
//! relays any trainer or admin request. Rate-limited and logged.
//!
//! - **Roles**, highest first: `host`, `admin`, `moderator`, `player`, `guest`. A higher role has every node of
//!   the roles below it by default ([`default_nodes`]).
//! - **Nodes** are dotted names from [`NODES`] (`trainer.vehicle.spawn`, `players.kick`, `world.weather`, ...).
//!   A grant may end in `.*` (`trainer.self.*`) or be `*` (everything).
//! - **Who has which role** (revived-server.toml; names are matched without case):
//!   ```toml
//!   host = "Peyton"                      # the server's owner: every node
//!   admins = "Choccy, Sam"
//!   moderators = "Kim"
//!   guests = ""                          # named guests (e.g. someone muted from the trainer)
//!   default_role = "player"              # everyone else; "guest" for a locked-down public server
//!   nodes.player = "-trainer.vehicle.*, +trainer.self.god"   # change a role's defaults: + adds, - removes
//!   ```
//!   `nodes.<role>` entries apply in order on top of the defaults; start with `-*` to build a role from nothing.
//!   A node name that isn't in [`NODES`] (or a wildcard that matches none) is a config error, so typos show.
//! - **Rate limit** ([`Perms::check`]): every request spends one token from the player's bucket
//!   ([`BURST`] tokens, refilled at [`REFILL_PER_S`]/s); heavy nodes also have a per-node cooldown
//!   ([`cooldown_us`]). The host is never rate-limited.
//! - **Log**: every decision goes into a ring of the last [`LOG_LEN`] ([`Perms::log`]) and the counters
//!   ([`PermStats`]), for the server's console and its status line.
//! - **Roles at runtime**: `/role NAME ROLE` (node `players.role`) sets a role below your own on a player below
//!   your own, until the server restarts. `/role` and `/perms` show your own. [`Perms::command`] answers them like
//!   pvp.rs does for `/pvp`.
//!
//! Identity is the player's name until B126 gives players keys: a role is only as safe as the server password
//! and the server's one-player-per-name rule.
//!
//! Not wired into lib.rs yet (its status belonged to the lead when this was written): the lead's request event
//! for the trainer (A137) calls [`Perms::check`] with the node it needs. Until then this module is declared from
//! config.rs.

use std::collections::{HashMap, VecDeque};

use crate::pvp::Reply;

/// Every node the server knows. Config grants must name one of these (or a wildcard that matches one).
pub const NODES: &[&str] = &[
    // P3.4 self
    "trainer.self.heal",
    "trainer.self.armor",
    "trainer.self.god",
    "trainer.self.wanted",
    "trainer.self.model",
    "trainer.self.outfit",
    "trainer.self.noclip",
    // P3.5 vehicles
    "trainer.vehicle.spawn",
    "trainer.vehicle.repair",
    "trainer.vehicle.delete",
    "trainer.vehicle.colour",
    // P3.6 weapons
    "trainer.weapon.give",
    "trainer.weapon.ammo",
    "trainer.weapon.remove",
    // P3.7 teleport
    "trainer.teleport.waypoint",
    "trainer.teleport.player",
    "trainer.teleport.place",
    "trainer.teleport.coords",
    "trainer.teleport.back",
    // P3.8 world (changes everyone's game)
    "world.time",
    "world.weather",
    "world.density",
    // admin
    "players.kick",
    "players.ban",
    "players.mute",
    "players.role",
    "server.config",
];

/// Tokens a player starts with (and the most it saves up).
pub const BURST: f64 = 10.0;
/// Tokens back per second.
pub const REFILL_PER_S: f64 = 2.0;
/// Decisions kept in [`Perms::log`].
pub const LOG_LEN: usize = 256;

/// Extra per-node wait between two granted uses, for requests that make things or change everyone's game.
pub fn cooldown_us(node: &str) -> u64 {
    match node {
        "trainer.vehicle.spawn" => 2_000_000,
        "world.time" | "world.weather" | "world.density" => 3_000_000,
        "players.kick" | "players.ban" | "players.role" => 1_000_000,
        _ => 0,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Role {
    Guest,
    #[default]
    Player,
    Moderator,
    Admin,
    Host,
}

impl Role {
    pub const ALL: [Role; 5] = [Role::Guest, Role::Player, Role::Moderator, Role::Admin, Role::Host];

    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "guest" => Some(Role::Guest),
            "player" => Some(Role::Player),
            "moderator" | "mod" => Some(Role::Moderator),
            "admin" => Some(Role::Admin),
            "host" => Some(Role::Host),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Role::Guest => "guest",
            Role::Player => "player",
            Role::Moderator => "moderator",
            Role::Admin => "admin",
            Role::Host => "host",
        }
    }
}

/// A role's nodes before `nodes.<role>` changes them. Each role adds to the one below it.
pub fn default_nodes(role: Role) -> Vec<String> {
    let own: &[&str] = match role {
        Role::Guest => &[],
        // Free roam: fix yourself and your car, get around. No god, noclip, wanted, spawning or world changes.
        Role::Player => &[
            "trainer.self.heal",
            "trainer.self.armor",
            "trainer.self.model",
            "trainer.self.outfit",
            "trainer.vehicle.repair",
            "trainer.vehicle.colour",
            "trainer.weapon.ammo",
            "trainer.teleport.waypoint",
            "trainer.teleport.place",
            "trainer.teleport.back",
        ],
        Role::Moderator => &["trainer.vehicle.*", "trainer.weapon.*", "trainer.teleport.*", "players.kick", "players.mute"],
        Role::Admin => &["trainer.*", "world.*", "players.*"],
        Role::Host => &["*"],
    };
    let mut v = match role {
        Role::Guest => Vec::new(),
        r => default_nodes(Role::ALL[r as usize - 1]),
    };
    v.extend(own.iter().map(|s| s.to_string()));
    v
}

/// `grant` covers `node`: equal, `*`, or a `prefix.*` that `node` starts with.
pub fn covers(grant: &str, node: &str) -> bool {
    grant == "*" || grant == node || grant.strip_suffix(".*").is_some_and(|p| node.len() > p.len() && node.starts_with(p) && node.as_bytes()[p.len()] == b'.')
}

/// A grant names a known node, or a wildcard that matches at least one.
pub fn known(grant: &str) -> bool {
    NODES.iter().any(|n| covers(grant, n))
}

/// The roles part of revived-server.toml.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RolesConfig {
    pub default_role: Role,
    /// Lower-case name -> role, for named players.
    pub named: HashMap<String, Role>,
    /// Each role's grants after `nodes.<role>` (index = `Role as usize`).
    pub nodes: [Vec<String>; 5],
}

impl Default for RolesConfig {
    fn default() -> Self {
        Self { default_role: Role::Player, named: HashMap::new(), nodes: Role::ALL.map(default_nodes) }
    }
}

impl RolesConfig {
    /// `key` belongs to the roles part of revived-server.toml.
    pub fn is_key(key: &str) -> bool {
        matches!(key, "host" | "admins" | "moderators" | "guests" | "default_role") || key.starts_with("nodes.")
    }

    /// One revived-server.toml key, already unquoted. `Ok(false)`: not a roles key.
    pub fn set(&mut self, key: &str, value: &str) -> Result<bool, String> {
        let names = |v: &str| v.split(',').map(|n| n.trim().to_ascii_lowercase()).filter(|n| !n.is_empty()).collect::<Vec<_>>();
        let role = match key {
            "host" => Role::Host,
            "admins" => Role::Admin,
            "moderators" => Role::Moderator,
            "guests" => Role::Guest,
            "default_role" => {
                let r = Role::parse(value.trim()).ok_or_else(|| format!("default_role: {value:?} is not a role"))?;
                if r >= Role::Admin {
                    return Err("default_role: must be guest, player or moderator".into());
                }
                self.default_role = r;
                return Ok(true);
            }
            k => {
                let Some(r) = k.strip_prefix("nodes.") else { return Ok(false) };
                let r = Role::parse(r).ok_or_else(|| format!("{k}: {r:?} is not a role"))?;
                let list = &mut self.nodes[r as usize];
                for e in value.split(',').map(str::trim).filter(|e| !e.is_empty()) {
                    let (add, g) = match e.as_bytes()[0] {
                        b'-' => (false, e[1..].trim()),
                        b'+' => (true, e[1..].trim()),
                        _ => (true, e),
                    };
                    if !known(g) {
                        return Err(format!("{k}: unknown node {g:?}"));
                    }
                    if add {
                        if !list.iter().any(|x| x == g) {
                            list.push(g.to_string());
                        }
                    } else {
                        // Removing takes every grant the removed one covers, and a wider grant that covers it is
                        // narrowed: "-trainer.vehicle.spawn" on "trainer.*" keeps the rest of trainer.*.
                        let wider: Vec<String> = list.iter().filter(|x| covers(x, g) && !covers(g, x)).cloned().collect();
                        list.retain(|x| !covers(g, x) && !wider.contains(x));
                        for w in wider {
                            for n in NODES.iter().filter(|n| covers(&w, n) && !covers(g, n)) {
                                if !list.iter().any(|x| covers(x, n)) {
                                    list.push(n.to_string());
                                }
                            }
                        }
                    }
                }
                return Ok(true);
            }
        };
        for n in names(value) {
            if revived_net::proto::MAX_NAME < n.len() {
                return Err(format!("{key}: name {n:?} is too long"));
            }
            self.named.insert(n, role);
        }
        Ok(true)
    }

    pub fn role_of(&self, name: &str) -> Role {
        self.named.get(&name.to_ascii_lowercase()).copied().unwrap_or(self.default_role)
    }

    pub fn allows(&self, role: Role, node: &str) -> bool {
        self.nodes[role as usize].iter().any(|g| covers(g, node))
    }
}

/// Why a request was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Denied {
    /// The player's role doesn't have the node.
    NoNode,
    /// The node isn't in [`NODES`] (a client sending something the server doesn't know).
    UnknownNode,
    /// Out of tokens.
    RateLimited,
    /// The node's cooldown hasn't run out (microseconds left).
    Cooldown(u64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogEntry {
    pub at_us: u64,
    pub name: String,
    pub role: Role,
    pub node: String,
    pub result: Result<(), Denied>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PermStats {
    pub granted: u64,
    pub no_node: u64,
    pub unknown_node: u64,
    pub rate_limited: u64,
    pub cooldown: u64,
}

#[derive(Clone, Copy, Debug)]
struct Bucket {
    tokens: f64,
    at_us: u64,
}

#[derive(Debug, Default)]
pub struct Perms {
    pub cfg: RolesConfig,
    /// `/role` changes until restart, lower-case name -> role (wins over the config).
    changed: HashMap<String, Role>,
    buckets: HashMap<String, Bucket>,
    /// (lower-case name, node) -> last granted use.
    last_use: HashMap<(String, String), u64>,
    log: VecDeque<LogEntry>,
    pub stats: PermStats,
}

impl Perms {
    pub fn new(cfg: RolesConfig) -> Self {
        Self { cfg, ..Default::default() }
    }

    pub fn role(&self, name: &str) -> Role {
        self.changed.get(&name.to_ascii_lowercase()).copied().unwrap_or_else(|| self.cfg.role_of(name))
    }

    /// Has the node, without spending anything (for menus: grey out what you can't use).
    pub fn has(&self, name: &str, node: &str) -> bool {
        self.cfg.allows(self.role(name), node)
    }

    /// Every node `name` has, in [`NODES`] order (for `/perms` and a future menu list).
    pub fn nodes_of(&self, name: &str) -> Vec<&'static str> {
        let r = self.role(name);
        NODES.iter().copied().filter(|n| self.cfg.allows(r, n)).collect()
    }

    /// A player left: drop its bucket and cooldowns (a `/role` change stays until restart).
    pub fn leave(&mut self, name: &str) {
        let k = name.to_ascii_lowercase();
        self.buckets.remove(&k);
        self.last_use.retain(|(n, _), _| *n != k);
    }

    /// `name` asks to use `node` now. Checks the node, then the cooldown, then spends a token. Logged either way.
    pub fn check(&mut self, name: &str, node: &str, now_us: u64) -> Result<(), Denied> {
        let role = self.role(name);
        let result = self.decide(name, role, node, now_us);
        match result {
            Ok(()) => self.stats.granted += 1,
            Err(Denied::NoNode) => self.stats.no_node += 1,
            Err(Denied::UnknownNode) => self.stats.unknown_node += 1,
            Err(Denied::RateLimited) => self.stats.rate_limited += 1,
            Err(Denied::Cooldown(_)) => self.stats.cooldown += 1,
        }
        if self.log.len() == LOG_LEN {
            self.log.pop_front();
        }
        // Clip what a client could make long (the node comes off the wire).
        let node_logged: String = node.chars().take(48).collect();
        self.log.push_back(LogEntry { at_us: now_us, name: name.to_string(), role, node: node_logged, result });
        result
    }

    fn decide(&mut self, name: &str, role: Role, node: &str, now_us: u64) -> Result<(), Denied> {
        if !NODES.contains(&node) {
            return Err(Denied::UnknownNode);
        }
        if !self.cfg.allows(role, node) {
            return Err(Denied::NoNode);
        }
        if role == Role::Host {
            return Ok(());
        }
        let k = name.to_ascii_lowercase();
        let cd = cooldown_us(node);
        let lk = (k.clone(), node.to_string());
        if let Some(&t) = self.last_use.get(&lk) {
            if now_us < t + cd {
                return Err(Denied::Cooldown(t + cd - now_us));
            }
        }
        let b = self.buckets.entry(k).or_insert(Bucket { tokens: BURST, at_us: now_us });
        let dt = now_us.saturating_sub(b.at_us) as f64 / 1e6;
        b.tokens = (b.tokens + dt * REFILL_PER_S).min(BURST);
        b.at_us = now_us;
        if b.tokens < 1.0 {
            return Err(Denied::RateLimited);
        }
        b.tokens -= 1.0;
        if cd > 0 {
            self.last_use.insert(lk, now_us);
        }
        Ok(())
    }

    /// The last [`LOG_LEN`] decisions, oldest first.
    pub fn log(&self) -> impl Iterator<Item = &LogEntry> {
        self.log.iter()
    }

    /// `by` sets `target`'s role until restart. Needs `players.role`; both the old and the new role must be
    /// below `by`'s own (the host may set anyone's but its own).
    pub fn set_role(&mut self, by: &str, target: &str, role: Role, now_us: u64) -> Result<(), String> {
        let mine = self.role(by);
        if !self.has(by, "players.role") {
            let _ = self.check(by, "players.role", now_us); // logged and counted as refused
            return Err("You can't change roles.".into());
        }
        if by.eq_ignore_ascii_case(target) {
            return Err("You can't change your own role.".into());
        }
        let theirs = self.role(target);
        if theirs >= mine || role >= mine {
            return Err(format!("A {} can only set roles below {} on players below it.", mine.name(), mine.name()));
        }
        // Spent only on a valid change, so a refused try doesn't start the cooldown.
        if self.check(by, "players.role", now_us).is_err() {
            return Err("Too fast: try again in a moment.".into());
        }
        self.changed.insert(target.to_ascii_lowercase(), role);
        Ok(())
    }

    /// A chat line from `name`. `None`: not a roles command. `Some`: the server's answer (pvp.rs's shape).
    pub fn command(&mut self, name: &str, text: &str, now_us: u64) -> Option<Reply> {
        let mut words = text.split_whitespace();
        let cmd = words.next()?.to_ascii_lowercase();
        let args: Vec<&str> = words.collect();
        let me = |t: String| Some(Reply { to_sender: t, to_others: None });
        match (cmd.as_str(), args.as_slice()) {
            ("/role", []) => me(format!("Your role: {}.", self.role(name).name())),
            ("/perms", []) => {
                let n = self.nodes_of(name);
                me(if n.is_empty() { format!("Your role ({}) has no trainer or admin nodes.", self.role(name).name()) } else { format!("{}: {}", self.role(name).name(), n.join(", ")) })
            }
            ("/role", [target, role]) => {
                let Some(r) = Role::parse(role) else { return me(format!("{role:?} is not a role: guest, player, moderator, admin.")) };
                match self.set_role(name, target, r, now_us) {
                    Ok(()) => Some(Reply { to_sender: format!("{target} is now a {}.", r.name()), to_others: Some(format!("{name} made {target} a {}.", r.name())) }),
                    Err(e) => me(e),
                }
            }
            ("/role" | "/perms", _) => me("Use /role, /perms, or /role NAME ROLE.".into()),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn perms(lines: &[(&str, &str)]) -> Perms {
        let mut c = RolesConfig::default();
        for (k, v) in lines {
            assert!(c.set(k, v).unwrap(), "{k}");
        }
        Perms::new(c)
    }

    #[test]
    fn every_default_grant_is_known_and_roles_stack() {
        for r in Role::ALL {
            for g in default_nodes(r) {
                assert!(known(&g), "{g}");
            }
        }
        let p = perms(&[]);
        for w in Role::ALL.windows(2) {
            for n in NODES {
                assert!(!p.cfg.allows(w[0], n) || p.cfg.allows(w[1], n), "{n}: {:?} has it, {:?} doesn't", w[0], w[1]);
            }
        }
        assert!(p.cfg.allows(Role::Host, "server.config"));
        assert!(!p.cfg.allows(Role::Admin, "server.config"));
        assert!(!p.cfg.allows(Role::Guest, "trainer.self.heal"));
    }

    #[test]
    fn wildcards_match_whole_segments() {
        assert!(covers("trainer.*", "trainer.self.god"));
        assert!(covers("trainer.self.*", "trainer.self.god"));
        assert!(!covers("trainer.self.*", "trainer.selfish"));
        assert!(!covers("trainer.*", "trainer"));
        assert!(covers("*", "players.ban"));
        assert!(!known("trainer.self.fly"));
        assert!(!known("nope.*"));
    }

    #[test]
    fn config_names_roles_and_changes_nodes() {
        let p = perms(&[
            ("host", "Peyton"),
            ("admins", "Choccy, Sam ,"),
            ("moderators", "kim"),
            ("guests", "Troll"),
            ("nodes.player", "-trainer.teleport.*, +trainer.self.god"),
            ("nodes.admin", "-trainer.vehicle.spawn"),
        ]);
        assert_eq!(p.role("peyton"), Role::Host);
        assert_eq!(p.role("SAM"), Role::Admin);
        assert_eq!(p.role("Kim"), Role::Moderator);
        assert_eq!(p.role("troll"), Role::Guest);
        assert_eq!(p.role("someone"), Role::Player);
        assert!(p.has("someone", "trainer.self.god"));
        assert!(!p.has("someone", "trainer.teleport.waypoint"));
        // The admin's trainer.* was narrowed, the rest of it kept.
        assert!(!p.has("sam", "trainer.vehicle.spawn"));
        assert!(p.has("sam", "trainer.vehicle.repair"));
        assert!(p.has("sam", "trainer.self.noclip"));
        // nodes.<role> doesn't reach the roles above it.
        assert!(p.has("kim", "trainer.teleport.waypoint"));
    }

    #[test]
    fn config_errors() {
        let mut c = RolesConfig::default();
        assert!(c.set("nodes.player", "trainer.self.fly").is_err());
        assert!(c.set("nodes.wizard", "*").is_err());
        assert!(c.set("default_role", "admin").is_err());
        assert!(c.set("default_role", "boss").is_err());
        assert_eq!(c.set("port", "1"), Ok(false));
        assert_eq!(c.set("default_role", "guest"), Ok(true));
        assert_eq!(c.default_role, Role::Guest);
        let mut c = RolesConfig::default();
        c.set("nodes.player", "-*, trainer.self.heal").unwrap();
        assert_eq!(c.nodes[Role::Player as usize], vec!["trainer.self.heal".to_string()]);
    }

    #[test]
    fn a_player_without_the_node_is_refused_and_logged() {
        let mut p = perms(&[("admins", "boss")]);
        assert_eq!(p.check("bob", "trainer.self.god", 0), Err(Denied::NoNode));
        assert_eq!(p.check("bob", "trainer.self.heal", 0), Ok(()));
        assert_eq!(p.check("boss", "trainer.self.god", 0), Ok(()));
        assert_eq!(p.check("bob", "trainer.self.fly", 0), Err(Denied::UnknownNode));
        assert_eq!(p.stats, PermStats { granted: 2, no_node: 1, unknown_node: 1, ..Default::default() });
        let log: Vec<_> = p.log().map(|e| (e.name.as_str(), e.node.as_str(), e.result)).collect();
        assert_eq!(log[0], ("bob", "trainer.self.god", Err(Denied::NoNode)));
        assert_eq!(log.len(), 4);
    }

    #[test]
    fn rate_limit_and_cooldowns() {
        let mut p = perms(&[("admins", "boss"), ("host", "owner")]);
        for i in 0..10 {
            assert_eq!(p.check("bob", "trainer.self.heal", i), Ok(()), "{i}");
        }
        assert_eq!(p.check("bob", "trainer.self.heal", 10), Err(Denied::RateLimited));
        // 0.5 s later one token is back.
        assert_eq!(p.check("bob", "trainer.self.heal", 500_010), Ok(()));
        assert_eq!(p.check("bob", "trainer.self.heal", 500_020), Err(Denied::RateLimited));
        // Spawning has its own 2 s cooldown on top.
        assert_eq!(p.check("boss", "trainer.vehicle.spawn", 0), Ok(()));
        assert_eq!(p.check("boss", "trainer.vehicle.spawn", 1_000_000), Err(Denied::Cooldown(1_000_000)));
        assert_eq!(p.check("boss", "trainer.vehicle.repair", 1_000_000), Ok(()));
        assert_eq!(p.check("boss", "trainer.vehicle.spawn", 2_000_000), Ok(()));
        // The host isn't limited.
        for i in 0..50 {
            assert_eq!(p.check("owner", "trainer.vehicle.spawn", i), Ok(()));
        }
        // Leaving forgets the bucket.
        p.leave("Bob");
        assert_eq!(p.check("bob", "trainer.self.heal", 500_030), Ok(()));
    }

    #[test]
    fn log_is_bounded_and_clips_nodes() {
        let mut p = perms(&[]);
        let long = "x".repeat(500);
        for i in 0..(LOG_LEN as u64 + 10) {
            let _ = p.check("bob", &long, i);
        }
        assert_eq!(p.log().count(), LOG_LEN);
        assert_eq!(p.log().next().unwrap().node.len(), 48);
        assert_eq!(p.log().next().unwrap().at_us, 10);
    }

    #[test]
    fn roles_set_only_below_your_own() {
        let mut p = perms(&[("host", "owner"), ("admins", "boss, boss2"), ("moderators", "kim")]);
        assert!(p.set_role("bob", "kim", Role::Guest, 0).is_err()); // no node
        assert!(p.set_role("boss", "boss2", Role::Guest, 0).is_err()); // not below
        assert!(p.set_role("boss", "bob", Role::Admin, 0).is_err()); // can't make an equal
        assert_eq!(p.set_role("boss", "bob", Role::Moderator, 0), Ok(()));
        assert_eq!(p.role("bob"), Role::Moderator);
        assert!(p.set_role("boss", "kim", Role::Guest, 500_000).is_err()); // players.role cooldown
        assert_eq!(p.set_role("boss", "kim", Role::Guest, 1_500_000), Ok(()));
        assert!(!p.has("kim", "trainer.self.heal"));
        assert_eq!(p.set_role("owner", "boss2", Role::Player, 0), Ok(()));
        assert!(p.set_role("owner", "owner", Role::Player, 0).is_err());
    }

    #[test]
    fn chat_commands() {
        let mut p = perms(&[("admins", "boss"), ("guests", "g")]);
        assert_eq!(p.command("bob", "hello /role", 0), None);
        assert_eq!(p.command("bob", "/role", 0).unwrap().to_sender, "Your role: player.");
        assert!(p.command("bob", "/perms", 0).unwrap().to_sender.starts_with("player: trainer.self.heal"));
        assert!(p.command("g", "/perms", 0).unwrap().to_sender.contains("no trainer or admin nodes"));
        assert_eq!(p.command("bob", "/role g player", 0).unwrap().to_sender, "You can't change roles.");
        let r = p.command("boss", "/ROLE bob moderator", 0).unwrap();
        assert_eq!(r.to_others.as_deref(), Some("boss made bob a moderator."));
        assert!(p.command("boss", "/role bob wizard", 0).unwrap().to_sender.contains("not a role"));
        assert!(p.command("boss", "/role a b c", 0).unwrap().to_sender.starts_with("Use"));
    }
}
