//! The objective line: what the Story Host's mission says to do, on the friend's screen too.
//!
//! The line belongs to the friend's own game: it is written only while it is empty or still has our words.

use super::sites::{self, call};
use super::*;

const LOOK_EVERY: Duration = Duration::from_millis(250);
/// How long the line stays up here each time the host's comes up.
const SHOW_MS: u32 = 8000;
/// Upgrade GT(a): how long a notice of who came or went (`crate::game::NOTICES`) stays on the line.
const NOTICE_MS: u32 = 5000;

#[derive(Default)]
pub(super) struct Words {
    last: Option<Instant>,
    /// As the host: what was said last.
    told: Option<(String, bool)>,
    /// As the friend: what the line should say, whether it is still to be shown, and what we wrote there.
    want: Option<(String, bool)>,
    ours: Option<String>,
    /// Upgrade GT(a): the notice on the line now, and since when.
    notice: Option<(String, Instant)>,
    /// A mission of this game's own was taken down (`scripts.rs`): what it wrote is nobody's now.
    pub(super) leftover: bool,
}

/// What to do about a notice of who came or went. `there`: what the line says now; `on`: the notice we wrote and how
/// long it has been up; `waiting`: whether another waits; `busy`: whether the objective is the friend's to write.
#[derive(Debug, PartialEq)]
enum Notice {
    /// The line is the objective's: leave it.
    Pass,
    /// Our notice is up: leave the line alone for now.
    Hold,
    /// Our notice's time is over: clear it.
    Clear,
    /// The line is free: write the next notice.
    Write,
}

fn notice_step(there: &str, on: Option<(&str, Duration)>, waiting: bool, busy: bool) -> Notice {
    match on {
        Some((text, _)) if there != text => Notice::Pass, // the game (or the host's words) took the line
        Some((_, up)) if up >= Duration::from_millis(u64::from(NOTICE_MS)) => Notice::Clear,
        Some(_) => Notice::Hold,
        None if waiting && there.is_empty() && !busy => Notice::Write,
        None => Notice::Pass,
    }
}

/// What to do about the friend's line.
#[derive(Debug, PartialEq)]
enum Do {
    Nothing,
    Write(String),
    Show,
    Clear,
}

/// `there`: what the line says now. `ours`: what we wrote last. `want`: the host's words, and whether to show them.
fn step(there: &str, ours: Option<&str>, want: &(String, bool)) -> Do {
    let free = there.is_empty() || Some(there) == ours;
    match want {
        _ if !free => Do::Nothing,
        (text, _) if text.is_empty() => if there.is_empty() { Do::Nothing } else { Do::Clear },
        (text, _) if text != there => Do::Write(text.clone()),
        (_, true) => Do::Show,
        _ => Do::Nothing,
    }
}

/// At most `max` bytes of `text`, cut between two characters, without what a line can't show.
fn fit(text: &str, max: usize) -> String {
    let mut out = String::new();
    for c in text.chars().filter(|c| !c.is_control()) {
        if out.len() + c.len_utf8() > max {
            break;
        }
        out.push(c);
    }
    out
}

/// The game's objective line and whether it is up. `None` before the game has one.
fn read_line() -> Option<(usize, String, bool)> {
    // SAFETY: checked by `sites::init`; returns a pointer global.
    let owner = unsafe { call!(sites::OBJECTIVE_OWNER, fn() -> usize,) };
    let mut b = [0u8; sites::OBJECTIVE_WORDS_LEN];
    if !crate::game::mem::ptr_ok(owner) || !crate::game::mem::read_into(owner + sites::OBJECTIVE_WORDS, &mut b) {
        return None;
    }
    let len = b.iter().position(|&c| c == 0).unwrap_or(0);
    // SAFETY: inside the same object.
    let shown = unsafe { crate::game::mem::read::<u8>(owner + sites::OBJECTIVE_SHOWN) } != 0;
    Some((owner, String::from_utf8_lossy(&b[..len]).into_owned(), shown))
}

impl Words {
    pub(super) fn untold(&mut self) {
        self.told = None;
    }

    pub(super) fn theirs(&mut self, text: String, shown: bool) {
        self.want = Some((text, shown));
    }

    pub(super) fn tick(&mut self, hosting: bool) {
        if !sites::OBJECTIVE_OK.load(Relaxed) || !due(&mut self.last, LOOK_EVERY) {
            return;
        }
        if !hosting {
            self.told = None; // a new session, or the host's turn again: all of it is news
        }
        let waiting = crate::game::NOTICES.lock().is_ok_and(|q| !q.is_empty());
        if !hosting && self.want.is_none() && self.notice.is_none() && !waiting && !self.leftover {
            return;
        }
        let lock = viper_rt::link::game_addr(sites::SCRIPT_LOCK_DATA as u32);
        // SAFETY (all of it): functions checked by `sites::init`, called as the UILOG script commands call them: under
        // the lock those take, on the thread that runs this game's own logic.
        unsafe {
            call!(sites::SCRIPT_LOCK, fn(usize), lock);
            let mut line = read_line();
            let mut held = false;
            if std::mem::take(&mut self.leftover) && !hosting {
                if let Some((owner, there, _)) = &mut line {
                    let known = self.ours.as_deref() == Some(there.as_str()) || self.notice.as_ref().is_some_and(|(t, _)| t == there);
                    if !there.is_empty() && !known {
                        call!(sites::OBJECTIVE_CLEAR, fn(usize), *owner);
                        there.clear();
                    }
                }
            }
            if let Some((owner, there, _)) = &line {
                let on = self.notice.as_ref().map(|(t, at)| (t.as_str(), at.elapsed()));
                let busy = self.ours.is_some() || self.want.as_ref().is_some_and(|w| !w.0.is_empty());
                match notice_step(there, on, waiting, busy) {
                    Notice::Pass => self.notice = None,
                    Notice::Hold => held = true,
                    Notice::Clear => {
                        call!(sites::OBJECTIVE_CLEAR, fn(usize), *owner);
                        self.notice = None;
                        held = true;
                    }
                    Notice::Write => {
                        let next = crate::game::NOTICES.lock().ok().and_then(|mut q| q.pop_front());
                        if let Some(text) = next.map(|t| fit(&t, sites::OBJECTIVE_WORDS_LEN - 1)) {
                            let mut c: Vec<u8> = text.bytes().collect();
                            c.push(0);
                            call!(sites::OBJECTIVE_SET, fn(usize, *const u8), *owner, c.as_ptr());
                            call!(sites::OBJECTIVE_SHOW, fn(usize, u32), *owner, NOTICE_MS);
                            self.notice = Some((text, Instant::now()));
                            held = true;
                        }
                    }
                }
            }
            if let Some((owner, there, shown)) = line.filter(|_| !held) {
                if let Some(old) = self.ours.take_if(|_| hosting) {
                    // The host's turn is ours now: what the last host's mission said is no objective of this game's. (Left
                    // there, it was told back to them as one.)
                    self.want = None;
                    if there == old {
                        call!(sites::OBJECTIVE_CLEAR, fn(usize), owner);
                    }
                } else if hosting {
                    let now = (fit(&there, revived_proto::MAX_OBJECTIVE), shown && !there.is_empty());
                    if self.told.as_ref() != Some(&now) && crate::game::LOCAL_ID.load(Relaxed) != 0 {
                        crate::game::story_out(Story::Objective { text: now.0.clone(), shown: now.1 });
                        self.told = Some(now);
                    }
                } else if let Some(want) = self.want.clone() {
                    match step(&there, self.ours.as_deref(), &want) {
                        Do::Nothing if want.0.is_empty() => {
                            self.want = None;
                            self.ours = None;
                        }
                        Do::Nothing => {}
                        Do::Write(text) => {
                            let mut c: Vec<u8> = text.bytes().collect();
                            c.push(0);
                            call!(sites::OBJECTIVE_SET, fn(usize, *const u8), owner, c.as_ptr());
                            self.ours = Some(text);
                        }
                        Do::Show => {
                            call!(sites::OBJECTIVE_SHOW, fn(usize, u32), owner, SHOW_MS);
                            if let Some(w) = &mut self.want {
                                w.1 = false;
                            }
                        }
                        Do::Clear => {
                            call!(sites::OBJECTIVE_CLEAR, fn(usize), owner);
                            self.ours = None;
                            self.want = None;
                        }
                    }
                }
            }
            call!(sites::SCRIPT_UNLOCK, fn(usize), lock);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn want(text: &str, show: bool) -> (String, bool) {
        (text.into(), show)
    }

    #[test]
    fn a_notice_takes_only_a_free_line_and_leaves_it_after_its_time() {
        let up = Duration::from_millis(1000);
        let over = Duration::from_millis(u64::from(NOTICE_MS));
        assert_eq!(notice_step("", None, true, false), Notice::Write);
        assert_eq!(notice_step("Go to the boat.", None, true, false), Notice::Pass, "the game's objective stays");
        assert_eq!(notice_step("", None, true, true), Notice::Pass, "the host's words come first");
        assert_eq!(notice_step("", None, false, false), Notice::Pass);
        assert_eq!(notice_step("Player: G joined", Some(("Player: G joined", up)), true, false), Notice::Hold);
        assert_eq!(notice_step("Player: G joined", Some(("Player: G joined", over)), false, false), Notice::Clear);
        assert_eq!(notice_step("Go to the boat.", Some(("Player: G joined", up)), false, false), Notice::Pass);
    }

    #[test]
    fn the_friends_own_objective_is_never_touched() {
        for w in [want("Follow Jason.", true), want("", false)] {
            assert_eq!(step("Rob the store.", None, &w), Do::Nothing);
            assert_eq!(step("Rob the store.", Some("Follow Jason."), &w), Do::Nothing);
        }
    }

    #[test]
    fn it_is_written_then_shown_once_and_cleared_at_the_end() {
        assert_eq!(step("", None, &want("Follow Jason.", true)), Do::Write("Follow Jason.".into()));
        assert_eq!(step("Follow Jason.", Some("Follow Jason."), &want("Follow Jason.", true)), Do::Show);
        assert_eq!(step("Follow Jason.", Some("Follow Jason."), &want("Follow Jason.", false)), Do::Nothing);
        assert_eq!(step("Follow Jason.", Some("Follow Jason."), &want("Get in.", true)), Do::Write("Get in.".into()));
        assert_eq!(step("Follow Jason.", Some("Follow Jason."), &want("", false)), Do::Clear);
        assert_eq!(step("", Some("Follow Jason."), &want("", false)), Do::Nothing);
    }

    #[test]
    fn long_lines_are_cut_between_characters() {
        assert_eq!(fit("abc\n\tdé", 5), "abcd");
        assert_eq!(fit("abcdé", 6), "abcdé");
    }
}
