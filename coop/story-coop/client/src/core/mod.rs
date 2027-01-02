//! Client core (Agent B's lane, B92): DLL entry under larp, net thread, game tick, mailboxes,
//! config, log, frame-time budget counter. `budget`, `config`, `entry`, `net` and `session` were
//! written by Agent A under A71 overflow while Agent B was offline (hub/from-agent-a.md).
//!
//! Threads (no title hooks yet):
//! - `revived-main` (entry): waits for the title image, then runs the tick at `tick_hz` against
//!   `RealGame` (read-only unless the A68 `puppets` switch is on). It moves onto the game thread through callhook once a per-frame
//!   site is chosen (B92/A66).
//! - `revived-net` (net): socket + `ClientLink`, mailboxes to and from the tick.

pub mod budget;
pub mod config;
#[cfg(windows)]
pub(crate) mod entry;
#[cfg(windows)]
pub mod frame;
#[cfg(windows)]
pub mod hook;
pub mod mock;
pub mod net;
pub mod pads;
pub mod parting;
pub mod save_watcher;
pub mod session;
#[cfg(windows)]
pub mod solo;
#[cfg(windows)]
pub mod texguard;
pub mod tick;
pub mod worldlog;
