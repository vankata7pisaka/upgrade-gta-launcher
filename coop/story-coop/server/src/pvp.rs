//! B129 (ROADMAP P3.2): the server's PvP rule and each player's passive mode, checked in the hit path.
//!
//! - The rule (`pvp = "..."` in revived-server.toml, `--pvp RULE`):
//!   - `off`: no player hurts another, ever.
//!   - `opt-in`: players join passive and turn PvP on with `/pvp`.
//!   - `on` (default, what every server did before B129): players join PvP-active and may go passive.
//!   - `teams`: like `on`, and players on the same team (`/team N`, 1..=8; 0 = no team) can't hurt each other.
//! - A player-to-player hit is delivered only if both players are active ([`Pvp::may_damage`]).
//! - Cooldowns, as in GTA Online: after hurting a player you can't go passive for [`PASSIVE_LOCK_US`] (the
//!   server sees hits, not deaths, so any delivered hit starts the lock); leaving passive takes
//!   [`ACTIVATE_DELAY_US`], and you stay passive (can't hurt or be hurt) until it runs out. Keeping the
//!   weapon away during the countdown is the client's job.
//! - No wire change: players use chat commands (`/passive`, `/pvp`, `/team N`, `/pvp status`), which the
//!   server takes out of the chat and answers with a server chat line (id 0). State is kept by name, so a
//!   player who rejoins keeps its passive choice and an unfinished lock.

use std::collections::HashMap;

/// After hurting a player, this long before you may go passive (GTA Online: 2 min after a kill).
pub const PASSIVE_LOCK_US: u64 = 120_000_000;
/// Leaving passive mode takes this long (GTA Online: 30 s, weapons away).
pub const ACTIVATE_DELAY_US: u64 = 30_000_000;
/// Highest team number for `/team N`.
pub const MAX_TEAM: u8 = 8;
/// Most remembered names of players who left (their state is kept only while a lock runs).
const MAX_REMEMBERED: usize = 64;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Rule {
    Off,
    OptIn,
    #[default]
    On,
    Teams,
}

impl Rule {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "off" => Some(Rule::Off),
            "opt-in" | "optin" => Some(Rule::OptIn),
            "on" => Some(Rule::On),
            "teams" => Some(Rule::Teams),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Rule::Off => "off",
            Rule::OptIn => "opt-in",
            Rule::On => "on",
            Rule::Teams => "teams",
        }
    }
}

/// Why a hit was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    RuleOff,
    ShooterPassive,
    TargetPassive,
    SameTeam,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct State {
    passive: bool,
    /// Leaving passive: active from this server time.
    active_at: Option<u64>,
    /// May not go passive before this server time.
    lock_until: u64,
    team: u8,
}

/// Counters for the log and tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PvpStats {
    pub refused_rule_off: u64,
    pub refused_passive: u64,
    pub refused_same_team: u64,
}

/// What a chat command did: the answer to the sender, and a line for everyone else if the state changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub to_sender: String,
    pub to_others: Option<String>,
}

#[derive(Debug, Default)]
pub struct Pvp {
    pub rule: Rule,
    /// Keyed by lower-case name.
    players: HashMap<String, State>,
    /// Lower-case names of players who left, oldest first (kept while their lock runs).
    left: Vec<String>,
    pub stats: PvpStats,
}

fn key(name: &str) -> String {
    name.to_ascii_lowercase()
}

fn secs(us: u64) -> u64 {
    us.div_ceil(1_000_000)
}

impl Pvp {
    pub fn new(rule: Rule) -> Self {
        Self { rule, ..Default::default() }
    }

    /// A player joined: a returning name keeps its state, a new one starts as the rule says.
    pub fn join(&mut self, name: &str, now_us: u64) {
        let k = key(name);
        self.left.retain(|n| *n != k);
        self.forget_expired(now_us);
        let passive = self.rule == Rule::OptIn;
        self.players.entry(k).or_insert(State { passive, active_at: None, lock_until: 0, team: 0 });
    }

    /// A player left: its state is kept only while its lock runs (so leaving doesn't clear the lock).
    pub fn leave(&mut self, name: &str, now_us: u64) {
        let k = key(name);
        if self.players.get(&k).is_some_and(|s| s.lock_until > now_us) {
            self.left.retain(|n| *n != k);
            self.left.push(k);
            if self.left.len() > MAX_REMEMBERED {
                let old = self.left.remove(0);
                self.players.remove(&old);
            }
        } else {
            self.players.remove(&k);
        }
    }

    fn forget_expired(&mut self, now_us: u64) {
        let players = &mut self.players;
        self.left.retain(|n| {
            let keep = players.get(n).is_some_and(|s| s.lock_until > now_us);
            if !keep {
                players.remove(n);
            }
            keep
        });
    }

    fn state(&mut self, name: &str, now_us: u64) -> &mut State {
        let passive = self.rule == Rule::OptIn;
        let s = self.players.entry(key(name)).or_insert(State { passive, active_at: None, lock_until: 0, team: 0 });
        if s.active_at.is_some_and(|t| t <= now_us) {
            s.passive = false;
            s.active_at = None;
        }
        s
    }

    /// The player may hurt and be hurt by other players right now.
    pub fn is_active(&mut self, name: &str, now_us: u64) -> bool {
        self.rule != Rule::Off && !self.state(name, now_us).passive
    }

    /// A137: `name`'s state for [`revived_proto::Event::PvpState`]: (flags, team).
    pub fn flags(&mut self, name: &str, now_us: u64) -> (u8, u8) {
        use revived_net::proto::pvp_flags as f;
        let rule = match self.rule {
            Rule::Off => 0,
            Rule::OptIn => 1,
            Rule::On => 2,
            Rule::Teams => 3,
        };
        let active = self.is_active(name, now_us);
        let s = *self.state(name, now_us);
        let mut flags = rule << f::RULE_SHIFT;
        if active {
            flags |= f::ACTIVE;
        }
        if s.passive {
            flags |= f::PASSIVE;
        }
        if s.lock_until > now_us {
            flags |= f::LOCKED;
        }
        if s.active_at.is_some() {
            flags |= f::COUNTDOWN;
        }
        (flags, if self.rule == Rule::Teams { s.team } else { 0 })
    }

    /// Whether `shooter` may hurt `target` now. Counts refusals.
    pub fn may_damage(&mut self, shooter: &str, target: &str, now_us: u64) -> Result<(), Refusal> {
        let r = self.check(shooter, target, now_us);
        match r {
            Err(Refusal::RuleOff) => self.stats.refused_rule_off += 1,
            Err(Refusal::ShooterPassive | Refusal::TargetPassive) => self.stats.refused_passive += 1,
            Err(Refusal::SameTeam) => self.stats.refused_same_team += 1,
            Ok(()) => {}
        }
        r
    }

    fn check(&mut self, shooter: &str, target: &str, now_us: u64) -> Result<(), Refusal> {
        if self.rule == Rule::Off {
            return Err(Refusal::RuleOff);
        }
        if !self.is_active(shooter, now_us) {
            return Err(Refusal::ShooterPassive);
        }
        if !self.is_active(target, now_us) {
            return Err(Refusal::TargetPassive);
        }
        if self.rule == Rule::Teams {
            let a = self.state(shooter, now_us).team;
            let b = self.state(target, now_us).team;
            if a != 0 && a == b {
                return Err(Refusal::SameTeam);
            }
        }
        Ok(())
    }

    /// A hit by `shooter` on another player was delivered: it may not go passive for a while.
    pub fn hurt_someone(&mut self, shooter: &str, now_us: u64) {
        self.state(shooter, now_us).lock_until = now_us + PASSIVE_LOCK_US;
    }

    /// A chat line from `name`. `None`: not a PvP command, relay it as chat. `Some`: the server's answer.
    pub fn command(&mut self, name: &str, text: &str, now_us: u64) -> Option<Reply> {
        let mut words = text.split_whitespace();
        let cmd = words.next()?.to_ascii_lowercase();
        let arg = words.next().map(|w| w.to_ascii_lowercase());
        let me = |t: &str| Reply { to_sender: t.to_string(), to_others: None };
        let both = |t: String, o: String| Some(Reply { to_sender: t, to_others: Some(o) });
        match (cmd.as_str(), arg.as_deref()) {
            ("/pvp", Some("status")) | ("/passive", Some("status")) => Some(me(&self.status(name, now_us))),
            ("/passive", None | Some("on")) => {
                if self.rule == Rule::Off {
                    return Some(me("PvP is off on this server: nobody can hurt you."));
                }
                let s = self.state(name, now_us);
                if s.passive && s.active_at.is_none() {
                    return Some(me("You are already in passive mode."));
                }
                // Still passive during the countdown: staying passive needs no unlock.
                if !s.passive && s.lock_until > now_us {
                    let left = secs(s.lock_until - now_us);
                    return Some(me(&format!("You hurt a player recently: passive mode unlocks in {left} s.")));
                }
                s.passive = true;
                s.active_at = None;
                both("Passive mode on: players can't hurt you and you can't hurt them.".into(), format!("{name} is in passive mode."))
            }
            ("/pvp", None | Some("on")) | ("/passive", Some("off")) => {
                if self.rule == Rule::Off {
                    return Some(me("PvP is off on this server."));
                }
                let s = self.state(name, now_us);
                if !s.passive {
                    return Some(me("PvP is already on for you."));
                }
                if let Some(t) = s.active_at {
                    return Some(me(&format!("PvP turns on in {} s.", secs(t - now_us))));
                }
                s.active_at = Some(now_us + ACTIVATE_DELAY_US);
                let n = secs(ACTIVATE_DELAY_US);
                both(
                    format!("Leaving passive mode: PvP turns on in {n} s. Keep your weapon away until then."),
                    format!("{name} leaves passive mode in {n} s."),
                )
            }
            ("/team", arg) => {
                if self.rule != Rule::Teams {
                    return Some(me("This server doesn't use teams."));
                }
                let Some(team) = arg.and_then(|a| a.parse::<u8>().ok()).filter(|t| *t <= MAX_TEAM) else {
                    return Some(me(&format!("Use /team N with N from 1 to {MAX_TEAM} (0 leaves your team).")));
                };
                self.state(name, now_us).team = team;
                if team == 0 {
                    both("You left your team.".into(), format!("{name} left their team."))
                } else {
                    both(format!("You are on team {team}."), format!("{name} joined team {team}."))
                }
            }
            ("/pvp" | "/passive", Some(_)) => Some(me("Use /passive, /pvp, /pvp status (and /team N on a teams server).")),
            _ => None,
        }
    }

    fn status(&mut self, name: &str, now_us: u64) -> String {
        let rule = self.rule;
        let s = *self.state(name, now_us);
        let mut t = format!("Server PvP rule: {}. ", rule.name());
        if rule == Rule::Off {
            t.push_str("Nobody can hurt another player.");
            return t;
        }
        match s.active_at {
            Some(at) => t.push_str(&format!("You are passive; PvP turns on in {} s.", secs(at - now_us))),
            None if s.passive => t.push_str("You are in passive mode."),
            None => t.push_str("PvP is on for you."),
        }
        if s.lock_until > now_us {
            t.push_str(&format!(" Passive mode unlocks in {} s.", secs(s.lock_until - now_us)));
        }
        if rule == Rule::Teams {
            if s.team == 0 {
                t.push_str(" No team.");
            } else {
                t.push_str(&format!(" Team {}.", s.team));
            }
        }
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: u64 = 1_000_000;

    fn pvp(rule: Rule) -> Pvp {
        let mut p = Pvp::new(rule);
        p.join("Ann", 0);
        p.join("Bob", 0);
        p
    }

    #[test]
    fn rule_parse() {
        for r in [Rule::Off, Rule::OptIn, Rule::On, Rule::Teams] {
            assert_eq!(Rule::parse(r.name()), Some(r));
        }
        assert_eq!(Rule::parse("maybe"), None);
        assert_eq!(Rule::default(), Rule::On);
    }

    #[test]
    fn off_refuses_every_hit_and_commands_say_so() {
        let mut p = pvp(Rule::Off);
        assert_eq!(p.may_damage("Ann", "Bob", S), Err(Refusal::RuleOff));
        assert!(p.command("Ann", "/pvp", S).unwrap().to_sender.contains("off"));
        assert_eq!(p.may_damage("Ann", "Bob", 60 * S), Err(Refusal::RuleOff));
        assert_eq!(p.stats.refused_rule_off, 2);
    }

    #[test]
    fn on_allows_until_someone_goes_passive() {
        let mut p = pvp(Rule::On);
        assert_eq!(p.may_damage("Ann", "Bob", S), Ok(()));
        let r = p.command("Bob", "/passive", S).unwrap();
        assert!(r.to_others.unwrap().contains("Bob"));
        assert_eq!(p.may_damage("Ann", "Bob", 2 * S), Err(Refusal::TargetPassive));
        assert_eq!(p.may_damage("Bob", "Ann", 2 * S), Err(Refusal::ShooterPassive));
        assert_eq!(p.stats.refused_passive, 2);
    }

    #[test]
    fn opt_in_starts_passive_and_waits_out_the_countdown() {
        let mut p = pvp(Rule::OptIn);
        assert_eq!(p.may_damage("Ann", "Bob", S), Err(Refusal::ShooterPassive));
        p.command("Ann", "/pvp", S).unwrap();
        p.command("Bob", "/pvp", S).unwrap();
        // Still passive during the 30 s countdown.
        assert_eq!(p.may_damage("Ann", "Bob", S + ACTIVATE_DELAY_US - 1), Err(Refusal::ShooterPassive));
        assert!(p.command("Ann", "/pvp", 10 * S).unwrap().to_sender.contains("21 s"));
        assert_eq!(p.may_damage("Ann", "Bob", S + ACTIVATE_DELAY_US), Ok(()));
    }

    #[test]
    fn going_passive_again_cancels_the_countdown() {
        let mut p = pvp(Rule::OptIn);
        p.command("Ann", "/pvp", 0).unwrap();
        p.command("Ann", "/passive", 5 * S).unwrap();
        assert!(!p.is_active("Ann", 40 * S));
    }

    #[test]
    fn hurting_someone_locks_passive_for_two_minutes() {
        let mut p = pvp(Rule::On);
        p.hurt_someone("Ann", 10 * S);
        let r = p.command("Ann", "/passive", 20 * S).unwrap();
        assert!(r.to_sender.contains("110 s"), "{}", r.to_sender);
        assert!(r.to_others.is_none());
        assert!(p.is_active("Ann", 20 * S));
        assert!(p.command("Ann", "/passive", 10 * S + PASSIVE_LOCK_US).unwrap().to_others.is_some());
        assert!(!p.is_active("Ann", 10 * S + PASSIVE_LOCK_US));
    }

    #[test]
    fn rejoining_keeps_the_lock_but_a_clean_leave_forgets() {
        let mut p = pvp(Rule::On);
        p.hurt_someone("Ann", 0);
        p.leave("Ann", S);
        p.join("ann", 2 * S); // names match case-insensitively, like the server's name check
        assert!(p.command("Ann", "/passive", 3 * S).unwrap().to_sender.contains("unlocks"));
        p.command("Bob", "/passive", S).unwrap();
        p.leave("Bob", 2 * S);
        p.join("Bob", 3 * S);
        assert!(p.is_active("Bob", 3 * S), "no lock: a rejoin starts fresh");
    }

    #[test]
    fn teams_protect_teammates_only() {
        let mut p = pvp(Rule::Teams);
        p.join("Cat", 0);
        assert_eq!(p.may_damage("Ann", "Bob", S), Ok(()), "team 0 is no team");
        p.command("Ann", "/team 2", S).unwrap();
        p.command("Bob", "/team 2", S).unwrap();
        p.command("Cat", "/team 3", S).unwrap();
        assert_eq!(p.may_damage("Ann", "Bob", S), Err(Refusal::SameTeam));
        assert_eq!(p.may_damage("Ann", "Cat", S), Ok(()));
        assert!(p.command("Ann", "/team 9", S).unwrap().to_sender.contains("1 to 8"));
        p.command("Bob", "/team 0", S).unwrap();
        assert_eq!(p.may_damage("Ann", "Bob", S), Ok(()));
        assert_eq!(p.stats.refused_same_team, 1);
        let mut on = pvp(Rule::On);
        assert!(on.command("Ann", "/team 2", S).unwrap().to_sender.contains("doesn't use teams"));
    }

    #[test]
    fn other_chat_is_not_a_command() {
        let mut p = pvp(Rule::On);
        assert_eq!(p.command("Ann", "hello /pvp", S), None);
        assert_eq!(p.command("Ann", "/tp 1 2 3", S), None);
        assert_eq!(p.command("Ann", "", S), None);
        assert!(p.command("Ann", "/PVP STATUS", S).unwrap().to_sender.contains("rule: on"));
    }
}
