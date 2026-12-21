//! GTA VI Story Co-op Launcher library (`larp`, `saves`, `story_coop`, `theme`).

pub mod larp;
pub mod saves;
pub mod story_coop;
pub mod theme;

/// The launcher's own version (separate from the mod's `0.<milestone>.<n>`).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The folder the launcher's exe is in: a release zip has `mods\`, `server\` and `presets\` beside it.
pub fn exe_dir() -> std::path::PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())).unwrap_or_else(|| std::path::PathBuf::from("."))
}

/// `%USERPROFILE%` (Windows) or `$HOME`.
pub fn home_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(Into::into)
}
