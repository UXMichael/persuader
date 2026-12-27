//! The logo as ASCII art, shown when the interactive terminal starts: a
//! sledgehammer forging hot iron on an anvil, the same motif as the desktop
//! app's icon (`desktop/app-icon.svg` in the repository persuader-workbench).
//!
//! Plain ASCII, because older Windows consoles lack the fonts for box drawing
//! and block characters.

use std::io::IsTerminal;

const ART: &[&str] = &[
    r"    .--------.",
    r"    |        |",
    r"    '.      .'_________________________________",
    r"     |      |__________________________________)",
    r"    .'      '.",
    r"  \ |########| /",
    r" -- '--------' --",
    r" ~=+*#%@@@@%#*+==~~~~------",
    r"  `-.__               |",
    r"       `-.          .-'",
    r"         _|        |_",
    r"        |____________|",
];

// Rows of `ART` with colors of their own; the rest is steel.
const HANDLE_ROWS: [usize; 2] = [2, 3];
const SPARK_ROWS: [usize; 2] = [5, 6];
const IRON_ROW: usize = 7;
/// Columns of the hammer head.
const HEAD: std::ops::Range<usize> = 4..14;

// SGR colors. The 256-color palette has the oranges of glowing iron, and these
// shades stay readable on dark and light backgrounds.
const STEEL: &str = "39";
const WOOD: &str = "38;5;173";
const SPARK: &str = "38;5;214";

/// Prints the colored logo with name and version, if stdout is a terminal.
pub fn show() {
    if std::io::stdout().is_terminal() {
        println!("{}", render());
    }
}

fn render() -> String {
    let mut lines = ART
        .iter()
        .enumerate()
        .map(|(row, line)| paint(row, line))
        .collect::<Vec<_>>();
    lines[SPARK_ROWS[0]].push_str(&format!(
        "        \x1b[1mpersuader\x1b[0m {}",
        env!("CARGO_PKG_VERSION")
    ));
    lines[SPARK_ROWS[1]].push_str("       Strike while the iron is hot.");
    lines.join("\n")
}

/// SGR color of the character at `row` and `column`.
fn color(row: usize, column: usize, c: char) -> &'static str {
    if row == IRON_ROW {
        // Hottest where the hammer hits.
        return match c {
            '@' => "38;5;220",
            '%' | '#' => "38;5;214",
            '*' | '+' => "38;5;208",
            '=' | '~' => "38;5;202",
            _ => "38;5;130",
        };
    }
    if HANDLE_ROWS.contains(&row) && column >= HEAD.end - usize::from(row == 3) {
        return WOOD;
    }
    if SPARK_ROWS.contains(&row) && !HEAD.contains(&column) {
        return SPARK;
    }
    STEEL
}

/// Colors a row; escape codes appear only where the color changes.
fn paint(row: usize, line: &str) -> String {
    let mut text = String::new();
    let mut current = "";
    for (column, c) in line.char_indices() {
        let color = color(row, column, c);
        if c != ' ' && color != current {
            text.push_str(&format!("\x1b[{color}m"));
            current = color;
        }
        text.push(c);
    }
    text.push_str("\x1b[0m");
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn without_colors(text: &str) -> String {
        let mut plain = String::new();
        let mut rest = text;
        while let Some((before, after)) = rest.split_once('\x1b') {
            plain.push_str(before);
            rest = after.split_once('m').unwrap().1;
        }
        plain + rest
    }

    #[test]
    fn banner_is_ascii_and_fits_a_narrow_terminal() {
        let plain = without_colors(&render());
        assert!(plain.is_ascii());
        for line in plain.lines() {
            assert!(line.len() < 60, "too wide: {line}");
        }
    }

    #[test]
    fn colors_leave_the_art_unchanged() {
        let plain = without_colors(&render());
        assert_eq!(plain.lines().count(), ART.len());
        for (line, art) in plain.lines().zip(ART) {
            assert!(line.starts_with(art));
        }
        assert!(plain.contains(concat!("persuader ", env!("CARGO_PKG_VERSION"))));
    }
}
