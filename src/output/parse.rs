//! What each line of `gradlew --console=plain` is.

use std::path::PathBuf;

use super::diagnostics::{Diagnostic, Level};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// `> Task :core:compileKotlin UP-TO-DATE`. Gradle prints it when the task
    /// has ended, or earlier if the task prints something.
    Task {
        path: String,
        outcome: Outcome,
    },
    /// The start of a compiler message.
    Diagnostic(Diagnostic),
    /// `BUILD SUCCESSFUL in 4s`
    Ended {
        ok: bool,
    },
    /// `7 actionable tasks: 5 executed, 2 up-to-date`
    Tasks {
        total: usize,
        up_to_date: usize,
    },
    /// `FAILURE: Build failed with an exception.`
    Failure,
    /// Gradle has to start or be downloaded first, which takes a while.
    Preparing(&'static str),
    /// Continuous mode is waiting.
    Waiting,
    /// `modified: /path/File.kt`, in continuous mode.
    Changed(PathBuf),
    Blank,
    /// Known to say nothing useful.
    Noise,
    /// Anything else. It is always shown.
    Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// It ran, or is still running.
    Ran,
    Failed,
    UpToDate,
    FromCache,
    /// There was nothing to do.
    Skipped,
}

/// Lines that are the same in every build. This is a list of what to hide, not
/// of what to show, so a line gradly does not know is never lost.
const NOISE: [&str; 21] = [
    "[Incubating] Problems report is available at: ",
    "Consider enabling configuration cache",
    "Configuration cache entry ",
    "Reusing configuration cache.",
    "Calculating task graph as ",
    "Daemon will be stopped at the end of the build",
    "To honour the JVM settings for this build a single-use Daemon",
    "Deprecated Gradle features were used in this build",
    "You can use '--warning-mode all' to show the individual deprecation",
    "For more on this, please refer to https://docs.gradle.org/",
    "Welcome to Gradle ",
    "Here are the highlights of this release:",
    "For more details see https://docs.gradle.org/",
    "Change detected, executing build...",
    "> Configure project ",
    "Initialized native services in: ",
    "BUILD CANCELLED in ",
    "Unzipping ",
    "Set executable permissions for: ",
    "Exiting without cancelling build",
    "Build cancelled.",
];

pub fn parse(line: &str) -> Line {
    let text = line.trim_end();
    if text.is_empty() {
        return Line::Blank;
    }
    if let Some(rest) = text.strip_prefix("> Task :") {
        return task(rest);
    }
    if text.starts_with("BUILD SUCCESSFUL in ") {
        return Line::Ended { ok: true };
    }
    if text.starts_with("BUILD FAILED in ") {
        return Line::Ended { ok: false };
    }
    if text.starts_with("FAILURE: Build ") {
        return Line::Failure;
    }
    if text.starts_with("Starting a Gradle Daemon") {
        return Line::Preparing("Gradle");
    }
    if text.starts_with("Downloading https://") && text.contains("/gradle-") {
        return Line::Preparing("the download of Gradle");
    }
    if text.starts_with("Waiting for changes to input files") {
        return Line::Waiting;
    }
    if NOISE.iter().any(|noise| text.starts_with(noise)) || is_progress(text) {
        return Line::Noise;
    }
    for change in ["modified: ", "new file: ", "deleted: "] {
        if let Some(path) = text.strip_prefix(change) {
            return Line::Changed(path.into());
        }
    }
    if let Some(tasks) = actionable(text) {
        return tasks;
    }
    match kotlin(text).or_else(|| javac(text)) {
        Some(diagnostic) => Line::Diagnostic(diagnostic),
        None => Line::Text,
    }
}

fn task(rest: &str) -> Line {
    let (path, outcome) = rest.split_once(' ').unwrap_or((rest, ""));
    let outcome = match outcome {
        "" => Outcome::Ran,
        "FAILED" => Outcome::Failed,
        "UP-TO-DATE" => Outcome::UpToDate,
        "FROM-CACHE" => Outcome::FromCache,
        "SKIPPED" | "NO-SOURCE" => Outcome::Skipped,
        _ => return Line::Text,
    };
    Line::Task {
        path: format!(":{path}"),
        outcome,
    }
}

/// `...........10%............20%`, while the wrapper downloads Gradle.
fn is_progress(text: &str) -> bool {
    text.starts_with("...") && text.chars().all(|c| matches!(c, '.' | '%' | '0'..='9'))
}

fn actionable(text: &str) -> Option<Line> {
    let (total, rest) = text.split_once(" actionable task")?;
    let up_to_date = rest
        .split([':', ','])
        .filter_map(|part| part.trim().split_once(' '))
        .filter(|(_, what)| matches!(*what, "up-to-date" | "from cache"))
        .filter_map(|(n, _)| n.parse::<usize>().ok())
        .sum();
    Some(Line::Tasks {
        total: total.parse().ok()?,
        up_to_date,
    })
}

/// `e: file:///path/File.kt:3:5 Message`, or the older `e: /path/File.kt: (3, 5): Message`.
fn kotlin(text: &str) -> Option<Diagnostic> {
    let (level, rest) = if let Some(rest) = text.strip_prefix("e: ") {
        (Level::Error, rest)
    } else {
        (Level::Warning, text.strip_prefix("w: ")?)
    };
    let plain = || Diagnostic::new(level, rest);
    let place = || {
        if let Some(uri) = rest.strip_prefix("file://") {
            // The first `:line:column` after the path. The message may well
            // have numbers and colons of its own.
            let (at, _) = uri.match_indices(':').find(|(at, _)| {
                let mut numbers = uri[at + 1..].splitn(3, [':', ' ']);
                let is_number = |s: Option<&str>| s.is_some_and(|s| s.parse::<usize>().is_ok());
                is_number(numbers.next()) && is_number(numbers.next())
            })?;
            let (line, rest) = uri[at + 1..].split_once(':')?;
            let end = rest.find(|c: char| !c.is_ascii_digit())?;
            let message = rest[end..].trim_start_matches(':').trim_start();
            Some((
                decode(&uri[..at]),
                line.parse().ok()?,
                rest[..end].parse().ok()?,
                message,
            ))
        } else {
            let (path, rest) = rest.split_once(": (")?;
            let (place, message) = rest.split_once("): ")?;
            let (line, column) = place.split_once(", ")?;
            Some((
                path.to_owned(),
                line.parse().ok()?,
                column.parse().ok()?,
                message,
            ))
        }
    };
    let Some((path, line, column, message)) = place() else {
        return Some(plain());
    };
    Some(Diagnostic {
        file: Some(path.into()),
        line: Some(line),
        column: Some(column),
        ..Diagnostic::new(level, message)
    })
}

/// `/path/File.java:1: error: Message`. The source line and a caret follow.
fn javac(text: &str) -> Option<Diagnostic> {
    let (level, place, message) = [(Level::Error, ": error: "), (Level::Warning, ": warning: ")]
        .into_iter()
        .find_map(|(level, mark)| {
            let (place, message) = text.split_once(mark)?;
            Some((level, place, message))
        })?;
    let (path, line) = place.rsplit_once(':')?;
    if !path.ends_with(".java") {
        return None;
    }
    Some(Diagnostic {
        file: Some(path.into()),
        line: Some(line.parse().ok()?),
        javac: true,
        ..Diagnostic::new(level, message)
    })
}

/// Undoes `%20` and the like in a file URI.
fn decode(uri: &str) -> String {
    let bytes = uri.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = (bytes[at] == b'%')
            .then(|| uri.get(at + 1..at + 3))
            .flatten()
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match hex {
            Some(byte) => {
                out.push(byte);
                at += 3;
            }
            None => {
                out.push(bytes[at]);
                at += 1;
            }
        }
    }
    let path = String::from_utf8_lossy(&out).into_owned();
    // `file:///C:/x` has a slash before the drive.
    match path.strip_prefix('/') {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => rest.to_owned(),
        _ => path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn diagnostic(line: &str) -> Diagnostic {
        match parse(line) {
            Line::Diagnostic(diagnostic) => diagnostic,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn reads_task_lines() {
        let task = |path: &str, outcome| Line::Task {
            path: path.into(),
            outcome,
        };
        assert_eq!(parse("> Task :a:jar"), task(":a:jar", Outcome::Ran));
        assert_eq!(
            parse("> Task :jar UP-TO-DATE"),
            task(":jar", Outcome::UpToDate)
        );
        assert_eq!(
            parse("> Task :a:test FAILED"),
            task(":a:test", Outcome::Failed)
        );
        assert_eq!(parse("> Task :x NO-SOURCE"), task(":x", Outcome::Skipped));
    }

    #[test]
    fn reads_the_summary() {
        assert_eq!(
            parse("9 actionable tasks: 4 executed, 2 from cache, 3 up-to-date"),
            Line::Tasks {
                total: 9,
                up_to_date: 5
            }
        );
        assert_eq!(
            parse("1 actionable task: 1 executed"),
            Line::Tasks {
                total: 1,
                up_to_date: 0
            }
        );
        assert_eq!(parse("BUILD FAILED in 1s"), Line::Ended { ok: false });
    }

    #[test]
    fn reads_kotlin_messages() {
        let d = diagnostic("e: file:///a%20b/Main.kt:3:15 Expected 1:2, got: 'x'.");
        assert_eq!(d.file.unwrap().to_str(), Some("/a b/Main.kt"));
        assert_eq!((d.line, d.column), (Some(3), Some(15)));
        assert_eq!(d.message, "Expected 1:2, got: 'x'.");
        // Build scripts have one more colon.
        let d = diagnostic("e: file:///a/build.gradle.kts:5:1: Unresolved reference 'x'.");
        assert_eq!(
            (d.line, d.message.as_str()),
            (Some(5), "Unresolved reference 'x'.")
        );
        let d = diagnostic("w: /a/Main.kt: (3, 5): old");
        assert_eq!(
            (d.level, d.line, d.column),
            (Level::Warning, Some(3), Some(5))
        );
        let d = diagnostic("w: some compiler flag is old");
        assert_eq!(
            (d.file, d.message.as_str()),
            (None, "some compiler flag is old")
        );
    }

    #[test]
    fn reads_java_messages() {
        let d = diagnostic("/a/Bad.java:12: error: cannot find symbol");
        assert_eq!((d.level, d.line), (Level::Error, Some(12)));
        assert_eq!(d.message, "cannot find symbol");
    }

    #[test]
    fn keeps_what_it_does_not_know() {
        for line in [
            "hello from a custom task",
            "warning: [options] bootstrap class path not set",
            "Note: Some input files use unchecked operations.",
            "server: error: could not connect",
            "3 things: 1 done",
            "> Task list",
            "...and more",
        ] {
            assert_eq!(parse(line), Line::Text, "{line}");
        }
    }

    #[test]
    fn hides_what_is_always_the_same() {
        assert_eq!(parse("............10%.............20%"), Line::Noise);
        assert_eq!(parse("> Configure project :app"), Line::Noise);
        assert_eq!(
            parse("Consider enabling configuration cache to speed up this build: https://x"),
            Line::Noise
        );
    }
}
