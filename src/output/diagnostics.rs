//! Compiler errors and warnings, shown with the source line they are about.

use std::fmt::Write;
use std::path::{Path, PathBuf};

use super::ui::{BAD, BOLD, LINE, WARN, short};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Level {
    Error,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Diagnostic {
    pub level: Level,
    pub message: String,
    pub file: Option<PathBuf>,
    pub line: Option<usize>,
    pub column: Option<usize>,
    /// More about it, below the source line.
    pub notes: Vec<String>,
    /// javac prints the source line itself, on the lines that follow.
    pub javac: bool,
}

impl Diagnostic {
    pub fn new(level: Level, message: &str) -> Self {
        Self {
            level,
            message: message.to_owned(),
            file: None,
            line: None,
            column: None,
            notes: Vec::new(),
            javac: false,
        }
    }

    /// Adds what javac printed after the first line: more of the message, the
    /// source line, a caret, and notes.
    pub fn add_javac(&mut self, lines: &[String]) {
        let is_caret = |line: &String| line.trim() == "^";
        match lines.iter().position(is_caret) {
            Some(caret) if caret > 0 => {
                self.column = lines[caret].find('^').map(|at| at + 1);
                for more in &lines[..caret - 1] {
                    self.message.push('\n');
                    self.message.push_str(more.trim());
                }
                self.notes = lines[caret + 1..].iter().map(|l| l.trim().into()).collect();
            }
            _ => self.notes = lines.iter().map(|l| l.trim().into()).collect(),
        }
    }

    pub fn render(&self, cwd: &Path) -> String {
        let mut out = String::new();
        let (style, label) = match self.level {
            Level::Error => (BAD, "error"),
            Level::Warning => (WARN, "warning"),
        };
        let mut message = self.message.lines();
        let first = message.next().unwrap_or_default();
        let _ = writeln!(out, "{style}{label}{style:#}{BOLD}: {first}{BOLD:#}");
        for line in message {
            let _ = writeln!(out, "  {line}");
        }

        if let Some(file) = &self.file {
            let line = self.line.unwrap_or(1);
            let gutter = line.to_string().len();
            let place = match self.column {
                Some(column) => format!("{}:{line}:{column}", short(file, cwd)),
                None => format!("{}:{line}", short(file, cwd)),
            };
            let _ = writeln!(out, "{:gutter$}{LINE}-->{LINE:#} {place}", "");
            if let Some(source) = source_line(file, line) {
                let _ = writeln!(out, "{:gutter$} {LINE}|{LINE:#}", "");
                let shown = source.replace('\t', "    ");
                let _ = writeln!(out, "{LINE}{line} |{LINE:#} {}", shown.trim_end());
                if let Some(column) = self.column {
                    let (indent, width) = underline(&source, column);
                    let _ = writeln!(
                        out,
                        "{:gutter$} {LINE}|{LINE:#} {:indent$}{style}{}{style:#}",
                        "",
                        "",
                        "^".repeat(width)
                    );
                }
            }
            for note in &self.notes {
                let _ = writeln!(out, "{:gutter$} {LINE}={LINE:#} {note}", "");
            }
        } else {
            for note in &self.notes {
                let _ = writeln!(out, "  {note}");
            }
        }
        out
    }
}

fn source_line(file: &Path, line: usize) -> Option<String> {
    let text = std::fs::read_to_string(file).ok()?;
    Some(text.lines().nth(line.checked_sub(1)?)?.to_owned())
}

/// Where the marks go and how many: the whole word if the column starts one.
fn underline(source: &str, column: usize) -> (usize, usize) {
    let before = source.chars().take(column.saturating_sub(1));
    let indent = before.map(|c| if c == '\t' { 4 } else { 1 }).sum();
    let word = source
        .chars()
        .skip(column.saturating_sub(1))
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .count();
    (indent, word.max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(diagnostic: &Diagnostic, cwd: &Path) -> String {
        anstream::adapter::strip_str(&diagnostic.render(cwd)).to_string()
    }

    #[test]
    fn shows_the_source_line() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Main.kt");
        std::fs::write(&file, "fun main() {\n\tfoo.bar()\n}\n").unwrap();
        let diagnostic = Diagnostic {
            file: Some(file),
            line: Some(2),
            column: Some(2),
            ..Diagnostic::new(Level::Error, "Unresolved reference 'foo'.")
        };
        assert_eq!(
            plain(&diagnostic, dir.path()),
            "error: Unresolved reference 'foo'.\n \
             --> Main.kt:2:2\n  \
             |\n\
             2 |     foo.bar()\n  \
             |     ^^^\n"
        );
    }

    #[test]
    fn takes_the_place_and_notes_from_javac() {
        let mut diagnostic = Diagnostic::new(Level::Error, "incompatible types");
        let lines = [
            "    reason: too long",
            "  void y() { undefined(); }",
            "             ^",
            "  symbol:   method undefined()",
            "  location: class Bad",
        ]
        .map(String::from);
        diagnostic.add_javac(&lines);
        assert_eq!(diagnostic.message, "incompatible types\nreason: too long");
        assert_eq!(diagnostic.column, Some(14));
        assert_eq!(
            diagnostic.notes,
            ["symbol:   method undefined()", "location: class Bad"]
        );
    }

    #[test]
    fn a_missing_file_still_gives_the_message() {
        let diagnostic = Diagnostic {
            file: Some("/nowhere/Main.kt".into()),
            line: Some(2),
            column: Some(1),
            ..Diagnostic::new(Level::Warning, "old")
        };
        assert_eq!(
            plain(&diagnostic, Path::new("/")),
            "warning: old\n --> nowhere/Main.kt:2:1\n"
        );
    }
}
