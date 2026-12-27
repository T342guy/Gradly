//! How gradly's own lines look. They go to stderr, so that stdout holds only
//! what the build or program itself prints.

use std::fmt::Arguments;
use std::io::Write;
use std::path::Path;

use anstyle::{AnsiColor, Style};

pub const GOOD: Style = AnsiColor::BrightGreen.on_default().bold();
pub const BUSY: Style = AnsiColor::BrightCyan.on_default().bold();
pub const WARN: Style = AnsiColor::BrightYellow.on_default().bold();
pub const BAD: Style = AnsiColor::BrightRed.on_default().bold();
pub const LINE: Style = AnsiColor::BrightBlue.on_default().bold();
pub const BOLD: Style = Style::new().bold();
pub const DIM: Style = Style::new().dimmed();

/// Prints a line of output. `gradly parts | head -1` closes the pipe early, which
/// is no reason to crash, and even less so in the middle of a build.
pub fn to_stdout(text: Arguments) {
    let mut out = anstream::stdout().lock();
    let _ = out.write_fmt(text).and_then(|()| out.flush());
}

/// The same for what gradly itself says: `gradly build 2>&1 | head`.
pub fn to_stderr(text: Arguments) {
    if cfg!(test) {
        // Only this one is kept out of the way of the test results.
        eprint!("{text}");
        return;
    }
    let mut err = anstream::stderr().lock();
    let _ = err.write_fmt(text).and_then(|()| err.flush());
}

/// `println!` that does not mind a closed pipe.
macro_rules! outln {
    ($($text:tt)*) => {
        $crate::output::ui::to_stdout(format_args!("{}\n", format_args!($($text)*)))
    };
}

/// `eprintln!` that does not mind a closed pipe.
macro_rules! errln {
    () => { $crate::output::ui::to_stderr(format_args!("\n")) };
    ($($text:tt)*) => {
        $crate::output::ui::to_stderr(format_args!("{}\n", format_args!($($text)*)))
    };
}

pub(crate) use {errln, outln};

/// `    Finished in 3.2s`, with the verb right-aligned as cargo does.
pub fn status(style: Style, verb: &str, rest: &str) {
    errln!("{style}{verb:>12}{style:#} {rest}");
}

pub fn error(message: &str) {
    labelled(BAD, "error", message);
}

pub fn help(message: &str) {
    errln!("  {BUSY}help{BUSY:#}: {message}");
}

fn labelled(style: Style, label: &str, message: &str) {
    let mut lines = message.lines();
    let first = lines.next().unwrap_or_default();
    errln!("{style}{label}{style:#}{BOLD}: {first}{BOLD:#}");
    for line in lines {
        errln!("  {line}");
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
