use ratatui::style::Color;

/// Catppuccin theme flavors supported by the native TUI cockpit (matching `web/src/app.css`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeKind {
    #[default]
    Macchiato,
    Latte,
}

impl ThemeKind {
    pub fn toggle(self) -> Self {
        match self {
            Self::Macchiato => Self::Latte,
            Self::Latte => Self::Macchiato,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Macchiato => "Macchiato (Dark)",
            Self::Latte => "Latte (Light)",
        }
    }

    pub fn palette(self) -> ThemePalette {
        match self {
            Self::Macchiato => ThemePalette::macchiato(),
            Self::Latte => ThemePalette::latte(),
        }
    }
}

/// Semantic RGB tokens mapped from Catppuccin Macchiato (dark) and Catppuccin Latte (light).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemePalette {
    pub kind: ThemeKind,
    pub crust: Color,
    pub mantle: Color,
    pub base: Color,
    pub surface0: Color,
    pub surface1: Color,
    pub text: Color,
    pub subtext1: Color,
    pub subtext0: Color,
    pub overlay1: Color,
    pub lavender: Color,
    pub blue: Color,
    pub sky: Color,
    pub teal: Color,
    pub peach: Color,
    pub mauve: Color,
    pub status_green: Color,
    pub status_yellow: Color,
    pub status_red: Color,
    pub accent_fg: Color,
    pub accent_bg: Color,
}

impl ThemePalette {
    /// Monochrome ANSI-free palette used when `--no-color` or `NO_COLOR` is active.
    pub const fn monochrome() -> Self {
        Self {
            kind: ThemeKind::Macchiato,
            crust: Color::Reset,
            mantle: Color::Reset,
            base: Color::Reset,
            surface0: Color::Reset,
            surface1: Color::Reset,
            text: Color::Reset,
            subtext1: Color::Reset,
            subtext0: Color::Reset,
            overlay1: Color::Reset,
            lavender: Color::Reset,
            blue: Color::Reset,
            sky: Color::Reset,
            teal: Color::Reset,
            peach: Color::Reset,
            mauve: Color::Reset,
            status_green: Color::Reset,
            status_yellow: Color::Reset,
            status_red: Color::Reset,
            accent_fg: Color::Reset,
            accent_bg: Color::Reset,
        }
    }

    /// Catppuccin Macchiato (dark) — WCAG AA verified on crust, mantle, base, and selected surface0.
    pub const fn macchiato() -> Self {
        Self {
            kind: ThemeKind::Macchiato,
            crust: Color::Rgb(0x18, 0x19, 0x26),
            mantle: Color::Rgb(0x1e, 0x20, 0x30),
            base: Color::Rgb(0x24, 0x27, 0x3a),
            surface0: Color::Rgb(0x36, 0x3a, 0x4f),
            surface1: Color::Rgb(0x49, 0x4d, 0x64),
            text: Color::Rgb(0xca, 0xd3, 0xf5),
            subtext1: Color::Rgb(0xb8, 0xc0, 0xe0),
            subtext0: Color::Rgb(0xa5, 0xad, 0xcb),
            // Raised slightly from #8087a2 so muted counts meet >=4.5:1 even on base & surface0
            overlay1: Color::Rgb(0x9f, 0xa7, 0xc6),
            lavender: Color::Rgb(0xb7, 0xbd, 0xf8),
            blue: Color::Rgb(0x8a, 0xad, 0xf4),
            sky: Color::Rgb(0x91, 0xd7, 0xe3),
            teal: Color::Rgb(0x8b, 0xd5, 0xca),
            peach: Color::Rgb(0xf5, 0xa9, 0x7f),
            mauve: Color::Rgb(0xc6, 0xa0, 0xf6),
            status_green: Color::Rgb(0xa6, 0xda, 0x95),
            status_yellow: Color::Rgb(0xee, 0xd4, 0x9f),
            status_red: Color::Rgb(0xed, 0x87, 0x96),
            accent_fg: Color::Rgb(0x18, 0x19, 0x26),
            accent_bg: Color::Rgb(0xb7, 0xbd, 0xf8),
        }
    }

    /// Catppuccin Latte (light) — WCAG AA verified across crust, mantle, base, and selected surface0.
    pub const fn latte() -> Self {
        Self {
            kind: ThemeKind::Latte,
            crust: Color::Rgb(0xdc, 0xe0, 0xe8),
            mantle: Color::Rgb(0xe6, 0xe9, 0xef),
            base: Color::Rgb(0xef, 0xf1, 0xf5),
            surface0: Color::Rgb(0xcc, 0xd0, 0xda),
            surface1: Color::Rgb(0xbc, 0xc0, 0xcc),
            text: Color::Rgb(0x3a, 0x3d, 0x56),
            subtext1: Color::Rgb(0x46, 0x49, 0x62),
            subtext0: Color::Rgb(0x46, 0x49, 0x62),
            overlay1: Color::Rgb(0x4c, 0x4f, 0x69),
            lavender: Color::Rgb(0x3c, 0x49, 0xb8),
            blue: Color::Rgb(0x18, 0x54, 0xd1),
            sky: Color::Rgb(0x03, 0x5a, 0x75),
            teal: Color::Rgb(0x0b, 0x5c, 0x62),
            peach: Color::Rgb(0x88, 0x39, 0x00),
            mauve: Color::Rgb(0x65, 0x23, 0xb5),
            status_green: Color::Rgb(0x20, 0x5b, 0x16),
            status_yellow: Color::Rgb(0x70, 0x42, 0x00),
            status_red: Color::Rgb(0xa4, 0x0c, 0x2b),
            accent_fg: Color::Rgb(0xef, 0xf1, 0xf5),
            accent_bg: Color::Rgb(0x3c, 0x49, 0xb8),
        }
    }
}

/// Compute WCAG 2.1 contrast ratio between two `Color::Rgb` values.
pub fn contrast_ratio(fg: Color, bg: Color) -> f64 {
    fn channel(c: u8) -> f64 {
        let s = f64::from(c) / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }
    fn luminance(color: Color) -> f64 {
        match color {
            Color::Rgb(r, g, b) => 0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b),
            _ => 0.0,
        }
    }
    let l1 = luminance(fg);
    let l2 = luminance(bg);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_rendered_catppuccin_fg_bg_pairs_meet_wcag_aa_contrast() {
        for kind in [ThemeKind::Macchiato, ThemeKind::Latte] {
            let p = kind.palette();
            // Cover every actual rendered surface: footer (crust), panels (mantle/base), selected rows & badges (surface0)
            for (bg_name, bg) in [
                ("crust", p.crust),
                ("mantle", p.mantle),
                ("base", p.base),
                ("surface0", p.surface0),
            ] {
                for (name, fg) in [
                    ("text", p.text),
                    ("subtext1", p.subtext1),
                    ("subtext0", p.subtext0),
                    ("overlay1", p.overlay1),
                    ("lavender", p.lavender),
                    ("sky", p.sky),
                    ("teal", p.teal),
                    ("peach", p.peach),
                    ("mauve", p.mauve),
                    ("status_green", p.status_green),
                    ("status_yellow", p.status_yellow),
                    ("status_red", p.status_red),
                ] {
                    let ratio = contrast_ratio(fg, bg);
                    assert!(
                        ratio >= 4.5,
                        "{kind:?} {name} contrast on {bg_name} ({bg:?}) was {ratio:.2} (< 4.5 WCAG AA)"
                    );
                }
            }
            for (pill_name, fg, bg) in [
                ("accent", p.accent_fg, p.accent_bg),
                ("live_pill", p.accent_fg, p.status_green),
                ("demo_pill", p.accent_fg, p.lavender),
                ("feedback_pill", p.accent_fg, p.peach),
                ("reject_pill", p.accent_fg, p.status_red),
            ] {
                let ratio = contrast_ratio(fg, bg);
                assert!(
                    ratio >= 4.5,
                    "{kind:?} {pill_name} contrast was {ratio:.2} (< 4.5 WCAG AA)"
                );
            }
        }
    }
}
