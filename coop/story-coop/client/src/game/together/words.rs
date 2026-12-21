//! The objective line: what the Story Host's mission says to do, on the friend's screen too.
//!
//! The line belongs to the friend's own game: it is written only while it is empty or still has our words.

use super::sites::{self, call};
use super::*;

const LOOK_EVERY: Duration = Duration::from_millis(250);
/// How long the line stays up here each time the host's comes up.
const SHOW_MS: u32 = 8000;

#[derive(Default)]
pub(super) struct Words {
    last: Option<Instant>,
    /// As the host: what was said last.
    told: Option<(String, bool)>,
    /// As the friend: what the line should say, whether it is still to be shown, and what we wrote there.
    want: Option<(String, bool)>,
    ours: Option<String>,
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
        if !hosting && self.want.is_none() {
            return;
        }
        let lock = viper_rt::link::game_addr(sites::SCRIPT_LOCK_DATA as u32);
        // SAFETY (all of it): functions checked by `sites::init`, called as the UILOG script commands call them: under
        // the lock those take, on the thread that runs this game's own logic.
        unsafe {
            call!(sites::SCRIPT_LOCK, fn(usize), lock);
            if let Some((owner, there, shown)) = read_line() {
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
