//! A139 (Launcher 3.0, Settings > Themes): every colour scheme the launcher ships, one table per theme. The GUI
//! reads the chosen theme's colours every frame, so a change shows at once.
//!
//! **Original** is the launcher's palette since 2.0 (purple on black, unchanged). The other four are the colours of
//! the tester's 2026-12-09 mockups ("ReVIved Launcher 3.0 mockups", Theme-*.dc.html), mapped role by role against
//! the Original screen; menu, faint and fill_hover, which the mockups don't show, are mixed from their neighbours.

use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    /// Window background, cards, input fields, menus, raised controls.
    pub page: [u8; 3],
    pub card: [u8; 3],
    pub field: [u8; 3],
    pub menu: [u8; 3],
    pub raised: [u8; 3],
    /// Lines between things, control edges.
    pub line: [u8; 3],
    pub edge: [u8; 3],
    /// Text, strongest to faintest.
    pub ink: [u8; 3],
    pub silver: [u8; 3],
    pub muted: [u8; 3],
    pub faint: [u8; 3],
    /// The accent: selected things, links, main buttons, the logo's highlight.
    pub accent: [u8; 3],
    pub accent_text: [u8; 3],
    pub fill: [u8; 3],
    pub fill_hover: [u8; 3],
    pub selection: [u8; 3],
    pub hover: [u8; 3],
    pub neon: [u8; 3],
    pub warn: [u8; 3],
    pub bad: [u8; 3],
    pub good: [u8; 3],
    /// A light theme (egui's light widgets, dark text on light).
    pub light: bool,
}

const fn rgb(v: u32) -> [u8; 3] {
    [(v >> 16) as u8, (v >> 8) as u8, v as u8]
}

pub const ORIGINAL: Palette = Palette {
    page: rgb(0x0B0B0D),
    card: rgb(0x101013),
    field: rgb(0x0B0B0D),
    menu: rgb(0x15161A),
    raised: rgb(0x16171B),
    line: rgb(0x26272C),
    edge: rgb(0x3A3B43),
    ink: rgb(0xE4E5EA),
    silver: rgb(0xC3C5CE),
    muted: rgb(0x9C9EA8),
    faint: rgb(0x6B6D76),
    accent: rgb(0x5E3A96),
    accent_text: rgb(0xB79CF0),
    fill: rgb(0x4B2A7B),
    fill_hover: rgb(0x563290),
    selection: rgb(0x2A2238),
    hover: rgb(0x1E1F25),
    neon: rgb(0xB57BFF),
    warn: rgb(0xFF8040),
    bad: rgb(0xFF5C6C),
    good: rgb(0x8FE3A8),
    light: false,
};

/// Lighter grey-blue (the 2026-12-09 mockup, Theme-Slate).
pub const SLATE: Palette = Palette {
    page: rgb(0x1C2030),
    card: rgb(0x242939),
    field: rgb(0x1C2030),
    menu: rgb(0x2C3244),
    raised: rgb(0x2C3244),
    line: rgb(0x363D50),
    edge: rgb(0x4A5267),
    ink: rgb(0xF2F4F8),
    silver: rgb(0xCDD2DE),
    muted: rgb(0x9AA3B8),
    faint: rgb(0x767F94),
    accent: rgb(0x7A5CC8),
    accent_text: rgb(0xC4B5FD),
    fill: rgb(0x6B4FD0),
    fill_hover: rgb(0x7B61D8),
    selection: rgb(0x3A3366),
    hover: rgb(0x2E3445),
    neon: rgb(0xA78BFA),
    warn: rgb(0xFCD34D),
    bad: rgb(0xFB7185),
    good: rgb(0x86EFAC),
    light: false,
};
/// Light (the mockup, Theme-Daylight).
pub const DAYLIGHT: Palette = Palette {
    page: rgb(0xF3F1F7),
    card: rgb(0xFFFFFF),
    field: rgb(0xF3F1F7),
    menu: rgb(0xF7F6FA),
    raised: rgb(0xF7F6FA),
    line: rgb(0xE2DEEA),
    edge: rgb(0xCEC8D9),
    ink: rgb(0x1C1A22),
    silver: rgb(0x4A4657),
    muted: rgb(0x6E6982),
    faint: rgb(0x9994A9),
    accent: rgb(0x8F72E6),
    accent_text: rgb(0x6D4AD8),
    fill: rgb(0x6D4AD8),
    fill_hover: rgb(0x6D4AD8),
    selection: rgb(0xEDE5FF),
    hover: rgb(0xEEEBF3),
    neon: rgb(0x7C5CE0),
    warn: rgb(0xA16207),
    bad: rgb(0xC9303F),
    good: rgb(0x15803D),
    light: true,
};
/// Warm purple, pink buttons (the mockup, Theme-Dusk).
pub const LEONIDA_DUSK: Palette = Palette {
    page: rgb(0x2A2136),
    card: rgb(0x342942),
    field: rgb(0x2A2136),
    menu: rgb(0x3D314D),
    raised: rgb(0x3D314D),
    line: rgb(0x4A3D5C),
    edge: rgb(0x5E4F72),
    ink: rgb(0xFFF5F7),
    silver: rgb(0xE5D5E3),
    muted: rgb(0xB8A4BC),
    faint: rgb(0x907E9B),
    accent: rgb(0xE0608F),
    accent_text: rgb(0xFFA3C4),
    fill: rgb(0xE94E85),
    fill_hover: rgb(0xED5D90),
    selection: rgb(0x5A3355),
    hover: rgb(0x40344F),
    neon: rgb(0xFF7AA8),
    warn: rgb(0xFFC46B),
    bad: rgb(0xFF6B6B),
    good: rgb(0x7FE3B5),
    light: false,
};
/// Dark grey; red only for the main actions, the selected tab, row and filters, the logo and bad ping (the mockup,
/// Theme-Warming).
pub const WARMING: Palette = Palette {
    page: rgb(0x1B1B1D),
    card: rgb(0x222224),
    field: rgb(0x1B1B1D),
    menu: rgb(0x29292C),
    raised: rgb(0x29292C),
    line: rgb(0x333336),
    edge: rgb(0x444448),
    ink: rgb(0xEFEAE6),
    silver: rgb(0xCCC4BE),
    muted: rgb(0x9A938E),
    faint: rgb(0x736F6E),
    accent: rgb(0x8E3A34),
    accent_text: rgb(0xD9B99B),
    fill: rgb(0xB23A33),
    fill_hover: rgb(0xB95146),
    selection: rgb(0x35201F),
    hover: rgb(0x2B2B2E),
    neon: rgb(0xD9574F),
    warn: rgb(0xF2CC8F),
    bad: rgb(0xE4443F),
    good: rgb(0xA8D5A2),
    light: false,
};

/// Every theme, in the order the Settings page shows them: (name stored in launcher.toml, label, palette).
pub const THEMES: [(&str, &str, Palette); 5] = [
    ("original", "Original", ORIGINAL),
    ("slate", "Slate", SLATE),
    ("daylight", "Daylight", DAYLIGHT),
    ("leonida-dusk", "Leonida dusk", LEONIDA_DUSK),
    ("warming", "Warming", WARMING),
];

static CURRENT: AtomicU8 = AtomicU8::new(0);

/// The chosen theme's colours.
pub fn current() -> &'static Palette {
    &THEMES[(CURRENT.load(Ordering::Relaxed) as usize).min(THEMES.len() - 1)].2
}

/// Chooses a theme by its stored name (unknown names: Original). Returns its index.
pub fn set(name: &str) -> usize {
    let i = THEMES.iter().position(|(n, _, _)| *n == name).unwrap_or(0);
    CURRENT.store(i as u8, Ordering::Relaxed);
    i
}

pub fn current_name() -> &'static str {
    THEMES[(CURRENT.load(Ordering::Relaxed) as usize).min(THEMES.len() - 1)].0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_resolve_and_original_is_the_default() {
        assert_eq!(set("nonsense"), 0);
        assert_eq!(current().page, ORIGINAL.page);
        assert_eq!(set("warming"), 4);
        assert_eq!(current_name(), "warming");
        assert!(THEMES.iter().filter(|t| t.2.light).count() == 1);
        set("original");
    }

    /// Text must stand out from its background in every theme (contrast ratio, WCAG formula).
    #[test]
    fn text_is_readable_in_every_theme() {
        fn lum(c: [u8; 3]) -> f64 {
            let f = |v: u8| {
                let v = v as f64 / 255.0;
                if v <= 0.03928 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * f(c[0]) + 0.7152 * f(c[1]) + 0.0722 * f(c[2])
        }
        fn ratio(a: [u8; 3], b: [u8; 3]) -> f64 {
            let (x, y) = (lum(a), lum(b));
            (x.max(y) + 0.05) / (x.min(y) + 0.05)
        }
        for (name, _, p) in THEMES {
            assert!(ratio(p.ink, p.page) >= 7.0, "{name}: ink");
            assert!(ratio(p.ink, p.card) >= 7.0, "{name}: ink on cards");
            assert!(ratio(p.muted, p.card) >= 4.5, "{name}: muted on cards");
            assert!(ratio(p.accent_text, p.card) >= 3.0, "{name}: accent text");
        }
    }
}
