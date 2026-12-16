//! The colours of an agent's work, light and dark: the tiles that mark who works (the agent's
//! own colour behind its mark) and what was done (a command, a read, an edit), the working
//! mark's wave, the rail a trace's steps hang from, and an ink ramp for text read at a few
//! strengths. The agent chat panel draws with these, through the design system
//! (`studio_ui::ds`), which builds its tiles, rails and working mark from them.

use gpui::{App, Hsla, rgb};
use theme::ActiveTheme as _;

/// The theme's text at a few strengths, by what is read at each: one ink for every grey, so
/// each reads alike on a light and a dark page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ink {
    /// Titles, the shimmer's crest, inline code.
    Strong,
    /// A reply's prose.
    Prose,
    /// A note the agent writes between its steps.
    Note,
    /// Labels that step back: a trace's line, a phase's title.
    Muted,
    /// The faintest that still reads: the shimmer's trough, a placeholder.
    Faint,
    /// A fill that marks a thing out: the person's message.
    Edge,
    /// A chip's fill: inline code, a file.
    Fill,
    /// A wash behind a group: a ledge.
    Wash,
}

impl Ink {
    /// Its share of the text's strength.
    pub fn share(self) -> f32 {
        match self {
            Ink::Strong => 1.,
            Ink::Prose => 0.78,
            Ink::Note => 0.65,
            Ink::Muted => 0.5,
            Ink::Faint => 0.4,
            Ink::Edge => 0.1,
            Ink::Fill => 0.06,
            Ink::Wash => 0.03,
        }
    }
}

/// The theme's text at `ink`'s strength.
pub fn ink(ink: Ink, cx: &App) -> Hsla {
    let mut color = cx.theme().colors().text;
    color.a = ink.share();
    color
}

/// The buffer font's family, for commands, paths and output.
pub fn code_font(cx: &App) -> gpui::SharedString {
    use settings::Settings as _;
    theme_settings::ThemeSettings::get_global(cx)
        .buffer_font
        .family
        .clone()
}

/// A tile's face, by what it stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tile {
    /// Claude Code: its terracotta.
    Claude,
    /// Codex: the blue of its mark.
    Codex,
    /// Commands run in a shell: charcoal.
    Command,
    /// Files read and patterns searched: blue.
    Search,
    /// Files changed: amber.
    Edit,
    /// Work handed to another agent: violet.
    Delegate,
    /// Work under way (behind a spinner), or a kind with no colour of its own: the page's own
    /// grey, under the ink.
    Neutral,
}

/// A tile's colours: the top and bottom of its face, the sheen laid over its top, its rim, the
/// lift under it, and the ink of the mark on it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TileFace {
    pub top: Hsla,
    pub bottom: Hsla,
    pub sheen: Hsla,
    pub rim: Hsla,
    pub lift: Hsla,
    pub ink: Hsla,
}

fn hex(value: u32) -> Hsla {
    rgb(value).into()
}

fn white(alpha: f32) -> Hsla {
    gpui::white().opacity(alpha)
}

/// The face of `tile` in the window's appearance.
pub fn tile(tile: Tile, cx: &App) -> TileFace {
    face(
        tile,
        cx.theme().appearance.is_light(),
        cx.theme().colors().text,
    )
}

/// The face of `tile` on a light or dark page whose text is `text`.
///
/// The fills are ported from hardbeat920/monocode `crates/monocode-gpui/src/theme.rs`
/// `provider_tile` and `crates/monocode-gpui/src/tab_tile.rs` @ 09d0443 (MIT).
pub fn face(tile: Tile, light: bool, text: Hsla) -> TileFace {
    let fill = match tile {
        Tile::Claude => Some((0xE3876A, 0xD06A49)),
        Tile::Codex => Some((0x7A8CFF, 0x4048FF)),
        Tile::Command => Some((0x3A3A3C, 0x1C1C1E)),
        Tile::Search => Some((0x6AAEFF, 0x2F6FE4)),
        Tile::Edit => Some((0xF6B44B, 0xE08A12)),
        Tile::Delegate => Some((0xA98BF5, 0x7246E0)),
        Tile::Neutral => None,
    };
    let lift = gpui::black().opacity(if light { 0.1 } else { 0.3 });
    match fill {
        Some((top, bottom)) => TileFace {
            top: hex(top),
            bottom: hex(bottom),
            sheen: white(0.16),
            rim: white(0.14),
            lift,
            ink: gpui::white(),
        },
        None => {
            // The ink's own hue, nearly grey, at a lightness of the page's.
            let shade = |l: f32| {
                let mut shade = text;
                shade.s = shade.s.min(0.08);
                shade.l = l;
                shade.a = 1.;
                shade
            };
            let (top, bottom) = if light {
                (shade(1.), shade(0.93))
            } else {
                (shade(0.27), shade(0.2))
            };
            let mut rim = text;
            rim.a = 0.1;
            TileFace {
                top,
                bottom,
                sheen: white(if light { 0.35 } else { 0.05 }),
                rim,
                lift,
                ink: if light {
                    gpui::black().opacity(0.85)
                } else {
                    gpui::white()
                },
            }
        }
    }
}

/// The working mark's wave, its rows top to bottom: slate, peach and pink.
///
/// Ported from hardbeat920/monocode `crates/monocode-gpui/src/session_mark.rs` `SPINNER_ROWS` @
/// 09d0443 (MIT).
pub fn working_wave() -> [Hsla; 3] {
    [hex(0x6F84A3), hex(0xE8B583), hex(0xE47FA6)]
}

/// The trace's rail: the ink laid 14 % over the page, opaque, so where two rails cross or a
/// curve meets a line nothing darkens.
pub fn rail(cx: &App) -> Hsla {
    let base = cx.theme().colors().editor_background.to_rgb();
    let ink = cx.theme().colors().text.to_rgb();
    let mix = |b: f32, i: f32| b + (i - b) * 0.14;
    gpui::Rgba {
        r: mix(base.r, ink.r),
        g: mix(base.g, ink.g),
        b: mix(base.b, ink.b),
        a: 1.,
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tile_has_a_darker_bottom_in_both_appearances() {
        let text = gpui::hsla(0., 0., 0.1, 1.);
        for tile in [
            Tile::Claude,
            Tile::Codex,
            Tile::Command,
            Tile::Search,
            Tile::Edit,
            Tile::Delegate,
            Tile::Neutral,
        ] {
            for light in [true, false] {
                let face = face(tile, light, text);
                assert!(face.bottom.l <= face.top.l, "{tile:?} light={light}");
            }
        }
        assert_eq!(face(Tile::Claude, true, text).ink, gpui::white());
    }
}
