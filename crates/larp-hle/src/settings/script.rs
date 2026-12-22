//! `LARP_SETTINGS_SCRIPT=<file>` (Upgrade GT(a), for measurements): changes
//! options while the title runs, one step after another, the way the menu
//! does, and prints how long a frame took with each. One start of the title
//! measures what would take a start per option.
//!
//! A line is a step, `name: key = value; key = value`; a step without
//! changes measures the settings the run started with. A step's changes are
//! taken back at the next step, unless its name starts with `+`: then they
//! stay. `start`, `settle` and `measure`, each with seconds, set when the
//! first step begins (from the title's start), how long a change is given
//! before it counts, and for how long frames are counted. `#` starts a
//! comment.

use std::time::{Duration, Instant};

use super::{Pick, menu, parse, state};

#[derive(Debug, PartialEq)]
struct Step {
    name: String,
    keep: bool,
    changes: Vec<(String, String)>,
}

#[derive(Debug, PartialEq)]
struct Script {
    start: f64,
    settle: f64,
    measure: f64,
    steps: Vec<Step>,
}

fn read(text: &str) -> Result<Script, String> {
    let mut script = Script { start: 60.0, settle: 4.0, measure: 6.0, steps: Vec::new() };
    for (at, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        let bad = || format!("line {}: `{line}`", at + 1);
        if let Some((name, changes)) = line.split_once(':') {
            let changes = changes
                .split(';')
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .map(|c| c.split_once('=').map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned())).ok_or_else(bad))
                .collect::<Result<_, _>>()?;
            let name = name.trim();
            script.steps.push(Step {
                name: name.trim_start_matches('+').to_owned(),
                keep: name.starts_with('+'),
                changes,
            });
            continue;
        }
        let (word, seconds) = line.split_once(' ').ok_or_else(bad)?;
        let seconds = seconds.trim().parse::<f64>().ok().filter(|s| (0.0..=3600.0).contains(s)).ok_or_else(bad)?;
        match word {
            "start" => script.start = seconds,
            "settle" => script.settle = seconds,
            "measure" => script.measure = seconds,
            _ => return Err(bad()),
        }
    }
    Ok(script)
}

/// Sets an option as the menu would; the value it had, `None` for one that
/// is not there or does not take the value.
fn set(key: &str, value: &str) -> Option<(usize, Pick)> {
    let mut guard = state();
    let s = guard.as_mut()?;
    let o = s.opts.iter().position(|o| o.def.key == key)?;
    let to = parse(s.opts[o].def, value)?;
    let was = s.opts[o].wanted;
    menu::change(s, o, to);
    Some((o, was))
}

/// The next present and when it came, to half a millisecond (a second at
/// most): counted between two of them, a window holds whole frames.
fn next_present() -> (u64, Instant) {
    let (from, asked) = (larp_gpu::queue::presented(), Instant::now());
    loop {
        std::thread::sleep(Duration::from_micros(500));
        let now = larp_gpu::queue::presented();
        if now != from || asked.elapsed() > Duration::from_secs(1) {
            return (now, Instant::now());
        }
    }
}

fn play(script: Script, began: Instant) {
    std::thread::sleep(Duration::from_secs_f64(script.start).saturating_sub(began.elapsed()));
    let mut back: Vec<(usize, Pick)> = Vec::new();
    for step in &script.steps {
        if let Some(s) = state().as_mut() {
            for (o, was) in back.drain(..).rev() {
                menu::change(s, o, was);
            }
        }
        for (key, value) in &step.changes {
            match set(key, value) {
                Some(was) if !step.keep => back.push(was),
                Some(_) => {}
                None => tracing::warn!("settings script: {}: `{key} = {value}` is not a setting", step.name),
            }
        }
        std::thread::sleep(Duration::from_secs_f64(script.settle));
        let (from, since) = next_present();
        std::thread::sleep(Duration::from_secs_f64(script.measure));
        let (to, now) = next_present();
        let (frames, took) = (to - from, (now - since).as_secs_f64() * 1e3);
        tracing::info!(
            "settings script: {}: {:.2} ms a frame, {:.1} fps, over {frames} frames",
            step.name,
            took / frames.max(1) as f64,
            frames as f64 * 1e3 / took
        );
    }
    tracing::info!("settings script: done");
}

/// Plays the script the variable names, if it does.
pub(super) fn start() {
    let Some(path) = std::env::var_os("LARP_SETTINGS_SCRIPT").filter(|p| !p.is_empty()) else { return };
    let script = match std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|text| read(&text)) {
        Ok(script) => script,
        Err(e) => {
            tracing::warn!("settings script: {}: {e}; not played", path.to_string_lossy());
            return;
        }
    };
    let began = Instant::now();
    if let Err(e) = std::thread::Builder::new().name("settings script".into()).spawn(move || play(script, began)) {
        tracing::warn!("settings script: no thread for it: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_changes_and_times_are_read() {
        let script = read("start 55\nsettle 3.5 # after a reset\n\nbase:\n+low water: water_quality = low; tessellation = low\n").unwrap();
        assert_eq!((script.start, script.settle, script.measure), (55.0, 3.5, 6.0));
        assert_eq!(script.steps.len(), 2);
        assert_eq!(script.steps[0], Step { name: "base".into(), keep: false, changes: vec![] });
        assert!(script.steps[1].keep);
        assert_eq!(script.steps[1].name, "low water");
        assert_eq!(script.steps[1].changes[1], ("tessellation".into(), "low".into()));
        assert!(read("wait\n").is_err());
        assert!(read("x: water_quality\n").is_err());
        assert!(read("start -1\n").is_err());
    }
}
