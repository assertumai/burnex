//! Палитра доски. Экран держит ту же таблицу (`ui/src/canvas/palette.ts`), сверяет их
//! `rust/vectors/canvas.json`.

use crate::model::Color;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Theme {
    #[default]
    Light,
    Dark,
}

/// Заливка и линия цвета.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tone {
    pub fill: &'static str,
    pub line: &'static str,
}

pub struct Base {
    pub background: &'static str,
    pub card: &'static str,
    pub ink: &'static str,
    pub muted: &'static str,
    pub border: &'static str,
}

pub fn base(theme: Theme) -> Base {
    match theme {
        Theme::Light => Base { background: "#f7f3ee", card: "#fffcf8", ink: "#221d19", muted: "#74685c", border: "#e4dcd2" },
        Theme::Dark => Base { background: "#141210", card: "#1a1714", ink: "#efe9e2", muted: "#a69c90", border: "#2c2622" },
    }
}

pub const COLORS: [Color; 9] = [Color::Gray, Color::Red, Color::Orange, Color::Yellow, Color::Green, Color::Teal, Color::Blue, Color::Violet, Color::Pink];

pub fn tone(color: Color, theme: Theme) -> Tone {
    let [light_fill, light_line, dark_fill, dark_line] = match color {
        Color::Gray => ["#ece6de", "#74685c", "#2f2a25", "#a69c90"],
        Color::Red => ["#f9dcd7", "#b03a2e", "#47241f", "#f28b82"],
        Color::Orange => ["#fde3cd", "#c2561a", "#4a2d17", "#ff8a3d"],
        Color::Yellow => ["#fdf0b8", "#a07a0a", "#453a14", "#e9c84a"],
        Color::Green => ["#dbf0d9", "#2a7249", "#1f3826", "#8fd3a6"],
        Color::Teal => ["#d3efea", "#2a7d73", "#17393a", "#7ccfc3"],
        Color::Blue => ["#d9e8fa", "#2f6db5", "#1c3350", "#7fb0ec"],
        Color::Violet => ["#eadff7", "#8a4fb0", "#382a4c", "#c49be0"],
        Color::Pink => ["#fadfeb", "#a83f6c", "#46243a", "#ec8fb6"],
    };
    match theme {
        Theme::Light => Tone { fill: light_fill, line: light_line },
        Theme::Dark => Tone { fill: dark_fill, line: dark_line },
    }
}
