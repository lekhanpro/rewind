//! What a program shows in its terminal.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Screen {
    /// Without the empty ends of the lines, and without control characters.
    pub rows: Vec<Vec<Piece>>,
    /// Line and column, from 0. None when the program hides it.
    pub cursor: Option<(u16, u16)>,
}

/// A part of a line that looks the same all over.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Piece {
    pub text: String,
    #[serde(default)]
    pub fg: Option<Ink>,
    #[serde(default)]
    pub bg: Option<Ink>,
    #[serde(default)]
    pub bold: bool,
    #[serde(default)]
    pub dim: bool,
    #[serde(default)]
    pub italic: bool,
    #[serde(default)]
    pub underline: bool,
    #[serde(default)]
    pub inverse: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ink {
    /// One of the 256 that every terminal has.
    Known(u8),
    Rgb(u8, u8, u8),
}

impl Screen {
    /// Its words, without empty lines at the end.
    pub fn text(&self) -> String {
        let lines = self.rows.iter().map(|row| {
            let line: String = row.iter().map(|p| p.text.as_str()).collect();
            line.trim_end().to_string()
        });
        let lines: Vec<_> = lines.collect();
        lines.join("\n").trim_end().into()
    }

    /// What stands out only by its colours, as the chosen line of many menus does.
    pub fn marked(&self) -> Vec<String> {
        let pieces = self.rows.iter().flatten().filter(|p| p.inverse);
        let words = pieces.map(|p| p.text.trim().to_string());
        words.filter(|w| !w.is_empty()).collect()
    }
}
