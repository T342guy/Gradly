//! How gradly's own lines look. They go to stderr, so that stdout holds only
//! what the build or program itself prints.

use std::path::Path;

use anstyle::{AnsiColor, Style};

pub const GOOD: Style = AnsiColor::BrightGreen.on_default().bold();
pub const BUSY: Style = AnsiColor::BrightCyan.on_default().bold();
pub const WARN: Style = AnsiColor::BrightYellow.on_default().bold();
pub const BAD: Style = AnsiColor::BrightRed.on_default().bold();
pub const LINE: Style = AnsiColor::BrightBlue.on_default().bold();
pub const BOLD: Style = Style::new().bold();
pub const DIM: Style = Style::new().dimmed();

/// `    Finished in 3.2s`, with the verb right-aligned as cargo does.
pub fn status(style: Style, verb: &str, rest: &str) {
    anstream::eprintln!("{style}{verb:>12}{style:#} {rest}");
}

pub fn error(message: &str) {
    labelled(BAD, "error", message);
}

pub fn help(message: &str) {
    anstream::eprintln!("  {BUSY}help{BUSY:#}: {message}");
}

fn labelled(style: Style, label: &str, message: &str) {
    let mut lines = message.lines();
    let first = lines.next().unwrap_or_default();
    anstream::eprintln!("{style}{label}{style:#}{BOLD}: {first}{BOLD:#}");
    for line in lines {
        anstream::eprintln!("  {line}");
    }
}

/// A path as short as it can be from here, so that it can still be opened.
pub fn short(path: &Path, cwd: &Path) -> String {
    path.strip_prefix(cwd).unwrap_or(path).display().to_string()
}

pub fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

pub fn seconds(duration: std::time::Duration) -> String {
    let seconds = duration.as_secs_f64();
    if seconds < 60.0 {
        format!("{seconds:.1}s")
    } else {
        format!("{}m {:02}s", seconds as u64 / 60, seconds as u64 % 60)
    }
}
