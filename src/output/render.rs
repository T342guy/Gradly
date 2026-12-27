//! Shows a build as it happens, one line of Gradle's output at a time.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use super::diagnostics::{Diagnostic, Level};
use super::junit::Results;
use super::parse::{Line, Outcome, parse};
use super::ui::{self, BAD, BUSY, DIM, GOOD, count, errln, outln, seconds, short};
use crate::android::Apk;
use crate::plan::Goal;

/// What the output needs to know about a part.
#[derive(Debug, Clone)]
pub struct Shown {
    pub path: String,
    pub label: String,
    pub build_dir: PathBuf,
    /// Its tasks that run tests.
    pub tests: BTreeSet<String>,
}

pub struct Renderer {
    parts: Vec<Shown>,
    cwd: PathBuf,
    goal: Goal,
    /// A line at the bottom that shows time passing.
    live: bool,
    drawn: bool,
    preparing: Option<&'static str>,
    waiting: bool,
    /// Finding no test at all is a failure, which Gradle was told not to report.
    must_match: bool,
    build: Build,
}

/// Everything about one build. Continuous mode has several.
struct Build {
    started: Instant,
    started_at: SystemTime,
    done: usize,
    last: String,
    /// The task that text belongs to, and if its name was shown.
    current: Option<(String, bool)>,
    open: Option<Open>,
    compiled: HashSet<(String, bool)>,
    seen: HashSet<Diagnostic>,
    /// How many errors each project has.
    errors: HashMap<String, usize>,
    warnings: usize,
    tests: Vec<TestTask>,
    /// Tests that passed, failed or were skipped.
    ran: usize,
    passed: usize,
    /// How many tests failed in each project.
    failed: HashMap<String, usize>,
    /// A test task ran, but where its results are is not known.
    unknown_results: bool,
    /// Gradle's own lines about failed tests, in case there are no result files.
    held: Vec<String>,
    held_failures: usize,
    failure: Vec<String>,
    apks: Vec<PathBuf>,
    ended: Option<bool>,
    tasks: Option<(usize, usize)>,
    text_after_diagnostic: bool,
}

/// Something that takes more than one line.
enum Open {
    Javac(Diagnostic, Vec<String>),
    Test,
    Failure,
}

struct TestTask {
    path: String,
    outcome: Outcome,
    /// It printed something, so its line came before it ended.
    early: bool,
}

impl Build {
    fn new() -> Self {
        Self {
            started: Instant::now(),
            started_at: SystemTime::now(),
            done: 0,
            last: String::new(),
            current: None,
            open: None,
            compiled: HashSet::new(),
            seen: HashSet::new(),
            errors: HashMap::new(),
            warnings: 0,
            tests: Vec::new(),
            ran: 0,
            passed: 0,
            failed: HashMap::new(),
            unknown_results: false,
            held: Vec::new(),
            held_failures: 0,
            failure: Vec::new(),
            apks: Vec::new(),
            ended: None,
            tasks: None,
            text_after_diagnostic: false,
        }
    }
}

impl Renderer {
    pub fn new(parts: Vec<Shown>, cwd: PathBuf, goal: Goal, live: bool) -> Self {
        Self {
            parts,
            cwd,
            goal,
            live,
            drawn: false,
            preparing: None,
            waiting: false,
            must_match: false,
            build: Build::new(),
        }
    }

    /// For a test filter that has to match something in any one part.
    pub fn must_match(mut self, must: bool) -> Self {
        self.must_match = must;
        self
    }

    /// Takes a line, but shows only what Gradle has to wait for.
    pub fn progress(&mut self, text: &str) {
        self.preparing = None;
        if let Line::Preparing(_) = parse(text) {
            self.line(text);
        }
    }

    /// Takes the next line of output.
    pub fn line(&mut self, text: &str) {
        self.preparing = None;
        if self.continues(text) {
            return;
        }
        match parse(text) {
            // What a build script prints belongs to no task.
            Line::Noise if text.starts_with("> Configure project ") => self.build.current = None,
            Line::Blank | Line::Noise => {}
            Line::Task { path, outcome } => self.task(path, outcome),
            Line::Diagnostic(diagnostic) if diagnostic.javac => {
                self.build.open = Some(Open::Javac(diagnostic, Vec::new()));
            }
            Line::Diagnostic(diagnostic) => self.diagnostic(diagnostic),
            Line::Failure => self.build.open = Some(Open::Failure),
            Line::Ended { ok } => self.build.ended = Some(ok),
            Line::Tasks { total, up_to_date } => self.build.tasks = Some((total, up_to_date)),
            Line::Preparing(what) => {
                self.preparing = Some(what);
                self.clear();
                ui::status(BUSY, "Starting", what);
            }
            Line::Waiting => {
                let ok = self.build.ended == Some(true);
                self.finish(ok);
                self.waiting = true;
                self.clear();
                ui::status(BUSY, "Watching", "for changes, Ctrl-C to stop");
            }
            Line::Changed(path) => {
                if self.waiting {
                    self.waiting = false;
                    self.build = Build::new();
                    errln!();
                }
                self.clear();
                ui::status(BUSY, "Changed", &short(&path, &self.cwd));
            }
            Line::Text => self.text(text),
        }
    }

    /// Whether the line belongs to something that started earlier.
    fn continues(&mut self, text: &str) -> bool {
        let line = parse(text);
        let indented = text.starts_with([' ', '\t']);
        match &mut self.build.open {
            None => false,
            Some(Open::Failure) => {
                if let Line::Ended { .. } | Line::Waiting = line {
                    self.build.open = None;
                    return false;
                }
                if line != Line::Noise {
                    self.build.failure.push(text.trim_end().to_owned());
                }
                true
            }
            Some(Open::Javac(_, lines)) => {
                let after_caret = lines.iter().any(|l| l.trim() == "^");
                let more = if after_caret {
                    indented && line == Line::Text
                } else {
                    line == Line::Text && !is_total(text)
                };
                if more {
                    lines.push(text.trim_end().to_owned());
                    return true;
                }
                self.close();
                false
            }
            Some(Open::Test) => {
                if indented || line == Line::Blank {
                    self.build.held.push(text.trim_end().to_owned());
                    return true;
                }
                self.build.open = None;
                false
            }
        }
    }

    fn close(&mut self) {
        if let Some(Open::Javac(mut diagnostic, lines)) = self.build.open.take() {
            diagnostic.add_javac(&lines);
            self.diagnostic(diagnostic);
        }
    }

    fn task(&mut self, path: String, outcome: Outcome) {
        self.flush_tests(false);
        let build = &mut self.build;
        build.text_after_diagnostic = false;
        build.done += 1;
        build.last.clone_from(&path);
        let shown = matches!(&build.current, Some((current, true)) if *current == path);
        build.current = Some((path.clone(), shown));

        let (project, task) = split(&path);
        if outcome == Outcome::Ran && is_compile(task) {
            let is_test = task.contains("Test");
            if build.compiled.insert((project.to_owned(), is_test)) {
                let label = self.label(project).to_owned();
                self.clear();
                let tests = if is_test { " tests" } else { "" };
                ui::status(GOOD, "Compiled", &format!("{label}{tests}"));
            }
            return;
        }
        if outcome != Outcome::Failed
            && let Some(variant) = task.strip_prefix("assemble")
            && let Some(part) = self.parts.iter().find(|p| p.path == project)
            && let Some(apk) = Apk::read(&part.build_dir, variant)
        {
            self.build.apks.extend(apk.files);
        }
        // A task that printed something has a second line when it fails.
        let known = self.build.tests.iter_mut().find(|t| t.path == path);
        if let Some(known) = known {
            known.outcome = outcome;
        } else if outcome != Outcome::Skipped {
            if self.results_dir(&path).is_some() {
                self.build.tests.push(TestTask {
                    path,
                    outcome,
                    early: false,
                });
            } else if self.is_test(&path) {
                self.build.unknown_results = true;
            }
        }
        if outcome != Outcome::Ran {
            self.flush_tests(false);
        }
    }

    fn is_test(&self, path: &str) -> bool {
        let (project, task) = split(path);
        let part = self.parts.iter().find(|p| p.path == project);
        part.is_some_and(|part| part.tests.contains(task))
    }

    fn results_dir(&self, path: &str) -> Option<PathBuf> {
        let (project, task) = split(path);
        if !task.to_lowercase().contains("test") && !self.is_test(path) {
            return None;
        }
        let part = self.parts.iter().find(|p| p.path == project)?;
        Some(part.build_dir.join("test-results").join(task)).filter(|dir| dir.is_dir())
    }

    /// Shows the results of test tasks that have ended.
    fn flush_tests(&mut self, all: bool) {
        let tests = std::mem::take(&mut self.build.tests);
        for test in tests {
            if !all && test.early && test.outcome == Outcome::Ran {
                self.build.tests.push(test);
                continue;
            }
            let Some(dir) = self.results_dir(&test.path) else {
                continue;
            };
            let ran = matches!(test.outcome, Outcome::Ran | Outcome::Failed);
            // Some file systems keep time in whole seconds.
            let since = self.build.started_at - Duration::from_secs(2);
            let Some(results) = Results::read(&dir, ran.then_some(since)) else {
                continue;
            };
            self.tests(&test, &results);
        }
    }

    fn tests(&mut self, test: &TestTask, results: &Results) {
        if results.total() == 0 {
            return;
        }
        let (project, task) = split(&test.path);
        let mut text = format!("{}: {} passed", self.label(project), results.passed);
        if !results.failures.is_empty() {
            text += &format!(", {} failed", results.failures.len());
        }
        if results.skipped > 0 {
            text += &format!(", {} skipped", results.skipped);
        }
        let mut about = Vec::new();
        if !matches!(task, "test" | "testDebugUnitTest") {
            about.push(task);
        }
        if matches!(test.outcome, Outcome::UpToDate | Outcome::FromCache) {
            about.push("unchanged");
        }
        if !about.is_empty() {
            text += &format!(" {DIM}({}){DIM:#}", about.join(", "));
        }
        self.clear();
        let style = if results.failures.is_empty() {
            GOOD
        } else {
            BAD
        };
        ui::status(style, "Tested", &text);
        self.build.ran += results.total();
        self.build.passed += results.passed;
        if !results.failures.is_empty() {
            let failed = self.build.failed.entry(project.to_owned()).or_default();
            *failed += results.failures.len();
        }
        for failure in &results.failures {
            let class = failure.class.rsplit('.').next().unwrap_or(&failure.class);
            let mut message = format!("test failed: {class} > {}", failure.name);
            for line in failure
                .message
                .lines()
                .chain(failure.trace.iter().map(|l| &**l))
            {
                message += "\n";
                message += line;
            }
            ui::error(&message);
            errln!();
        }
    }

    fn diagnostic(&mut self, diagnostic: Diagnostic) {
        self.build.text_after_diagnostic = true;
        // A multiplatform part compiles the same file for each platform.
        if !self.build.seen.insert(diagnostic.clone()) {
            return;
        }
        match diagnostic.level {
            Level::Error => {
                let current = self.build.current.as_ref();
                let project = current.map_or(":", |(path, _)| split(path).0).to_owned();
                *self.build.errors.entry(project).or_default() += 1;
            }
            Level::Warning => self.build.warnings += 1,
        }
        self.clear();
        errln!("{}", diagnostic.render(&self.cwd));
    }

    /// A line gradly has no special meaning for: it is shown as it is.
    fn text(&mut self, text: &str) {
        let current = self.build.current.clone();
        let task = current.as_ref().map(|(path, _)| split(path).1);
        if is_total(text) && self.build.text_after_diagnostic {
            return;
        }
        if task.is_some_and(|task| task.to_lowercase().contains("test")) {
            if text.contains(" > ") && text.ends_with(" FAILED") {
                self.build.held.push(text.to_owned());
                self.build.held_failures += 1;
                self.build.open = Some(Open::Test);
                return;
            }
            if text.contains(" tests completed, ") || text.contains(" test completed, ") {
                self.build.held.push(text.to_owned());
                return;
            }
            if let Some((path, _)) = &current
                && let Some(test) = self.build.tests.iter_mut().find(|t| t.path == *path)
            {
                test.early = true;
            }
        }
        self.clear();
        if self.build.text_after_diagnostic {
            errln!("  {text}");
            return;
        }
        if let Some((path, false)) = current
            && self.build.ended.is_none()
        {
            let (project, task) = split(&path);
            if !is_compile(task) {
                let name = if project == ":" {
                    task.to_owned()
                } else {
                    format!("{}:{task}", self.label(project))
                };
                ui::status(BUSY, "Running", &name);
            }
            self.build.current = Some((path, true));
        }
        // The build's own output, so it goes where output goes.
        outln!("{text}");
    }

    /// Gradle has nothing more to say. Shows what went wrong, and the last line.
    /// False if there is something wrong that Gradle does not know of.
    pub fn finish(&mut self, ok: bool) -> bool {
        if self.waiting {
            // Continuous mode ends here, and showed the last build already.
            return true;
        }
        self.close();
        self.build.open = None;
        self.flush_tests(true);
        self.clear();
        let build = &mut self.build;
        let failed: usize = build.failed.values().sum();
        if build.held_failures > failed || (failed == 0 && !build.held.is_empty()) {
            for line in std::mem::take(&mut build.held) {
                errln!("{line}");
            }
        }
        let time = seconds(build.started.elapsed());
        if !ok {
            for failure in split_failures(&build.failure, &self.cwd) {
                self.failure(&failure);
            }
            ui::status(BAD, "Failed", &format!("in {time}"));
            return true;
        }
        if self.must_match && build.ran == 0 && !build.unknown_results {
            ui::error("no test matches the filter in any part");
            ui::help("it is compared with the full name: package.Class.method");
            ui::status(BAD, "Failed", &format!("in {time}"));
            return false;
        }
        // On success there is no failure text; never lose it if there is.
        for line in &build.failure {
            errln!("{line}");
        }
        for apk in &build.apks {
            ui::status(GOOD, "Packaged", &short(apk, &self.cwd));
        }
        let mut text = format!("in {time}");
        if let Some((total, up_to_date)) = build.tasks {
            text += &format!(" {DIM}· {}", count(total, "task"));
            if up_to_date > 0 {
                text += &format!(", {up_to_date} up to date");
            }
            text += &format!("{DIM:#}");
        }
        if build.passed > 0 {
            text += &format!(" · {} passed", count(build.passed, "test"));
        }
        if build.warnings > 0 {
            text += &format!(" · {}", count(build.warnings, "warning"));
        }
        ui::status(GOOD, "Finished", &text);
        true
    }

    fn failure(&self, failure: &Failure) {
        let build = &self.build;
        let what = failure.what.join("\n");
        let first = failure.what.first().map_or("the build failed", |l| l);
        let task = first
            .strip_prefix("Execution failed for task '")
            .and_then(|rest| rest.split('\'').next());

        // These repeat what was shown above, so one line is enough.
        if let Some(path) = task {
            let (project, name) = split(path);
            let label = self.label(project);
            let errors = build.errors.get(project).copied().unwrap_or(0);
            let failed = build.failed.get(project).copied().unwrap_or(0);
            let repeats = [
                "Compilation failed; see the compiler",
                "Compilation error. See log for more details",
                "BuildToolsApiCompilationWork",
                "GradleKotlinCompilerWork",
                "GradleCompilerRunnerWithWorkers",
            ];
            if errors > 0 && is_compile(name) && repeats.iter().any(|r| what.contains(r)) {
                let errors = count(errors, "error");
                ui::error(&format!("could not compile {label}: {errors}"));
                return;
            }
            if failed > 0
                && let Some((_, report)) = what.split_once("There were failing tests. See the ")
            {
                let tests = count(failed, "test");
                ui::error(&format!("{tests} failed in {label}"));
                ui::help(&format!("the {report}"));
                return;
            }
        }
        if !build.errors.is_empty() && first.starts_with("Script compilation error") {
            let script = failure.place.as_deref().unwrap_or("a build script");
            ui::error(&format!("could not compile {script}"));
            return;
        }

        ui::error(if what.is_empty() { first } else { &what });
        if let Some(place) = &failure.place {
            errln!("  {}-->{:#} {place}", ui::LINE, ui::LINE);
        }
        for line in &failure.other {
            errln!("  {line}");
        }
        for help in &failure.help {
            ui::help(help);
        }
    }

    fn label<'a>(&'a self, project: &'a str) -> &'a str {
        self.parts
            .iter()
            .find(|p| p.path == project)
            .map_or(project, |p| &p.label)
    }

    /// Redraws the live line. Called several times a second.
    pub fn tick(&mut self) {
        if !self.live || self.waiting {
            return;
        }
        let verb = match self.goal {
            Goal::Build => "Building",
            Goal::Test => "Testing",
            Goal::Check => "Checking",
            Goal::Clean => "Cleaning",
            Goal::Task => "Running",
            Goal::Model => "Working",
        };
        let time = seconds(self.build.started.elapsed());
        let mut text = match (self.preparing, self.build.done) {
            (Some(what), _) => format!("{time}, waiting for {what}"),
            (None, 0) => time,
            (None, done) => {
                format!(
                    "{time} · {} done, last {}",
                    count(done, "task"),
                    self.build.last
                )
            }
        };
        // One line only: a wrapped line could not be cleared.
        let width = terminal_size::terminal_size_of(std::io::stderr()).map_or(80, |(w, _)| w.0);
        let room = usize::from(width).saturating_sub(14);
        if text.chars().count() > room {
            text = text.chars().take(room.saturating_sub(1)).collect();
            text.push('…');
        }
        ui::to_stderr(format_args!("\r\x1b[2K{BUSY}{verb:>12}{BUSY:#} {text}"));
        self.drawn = true;
    }

    pub fn clear(&mut self) {
        if std::mem::take(&mut self.drawn) {
            ui::to_stderr(format_args!("\r\x1b[2K"));
        }
    }
}

/// `:samples:demo:run` is `run` in `:samples:demo`.
fn split(path: &str) -> (&str, &str) {
    match path.rsplit_once(':') {
        Some(("", task)) => (":", task),
        Some((project, task)) => (project, task),
        None => (":", path),
    }
}

fn is_compile(task: &str) -> bool {
    task.strip_prefix("compile").is_some_and(|rest| {
        ["Kotlin", "Java", "Groovy", "Scala"]
            .iter()
            .any(|language| rest.contains(language))
            || rest.ends_with("Main")
            || rest.ends_with("Test")
    })
}

/// javac's `2 errors`, which only counts what was shown.
fn is_total(text: &str) -> bool {
    text.split_once(' ').is_some_and(|(n, what)| {
        n.parse::<usize>().is_ok()
            && matches!(what.trim_end(), "error" | "errors" | "warning" | "warnings")
    })
}

#[derive(Debug, Default, PartialEq)]
struct Failure {
    what: Vec<String>,
    place: Option<String>,
    help: Vec<String>,
    other: Vec<String>,
}

/// Advice that Gradle gives for every failure.
const USUAL_ADVICE: [&str; 5] = [
    "Run with --",
    "Get more help at https://help.gradle.org",
    "Check your code and dependencies to fix the compilation error",
    "Run gradlew tasks to get a list of available tasks",
    "For more on name expansion, please refer to",
];

/// Reads what follows `FAILURE:`. There is more than one failure with
/// `--continue`, and when parts build in parallel.
fn split_failures(lines: &[String], cwd: &Path) -> Vec<Failure> {
    let mut failures = vec![Failure::default()];
    let mut section = "";
    for line in lines {
        if line
            .split_once(": Task failed with an exception.")
            .is_some_and(|(n, _)| n.parse::<usize>().is_ok())
        {
            failures.push(Failure::default());
            section = "";
            continue;
        }
        let rule = !line.is_empty() && line.chars().all(|c| c == '-' || c == '=');
        if rule && section != "* What went wrong:" {
            continue;
        }
        if line.starts_with("* ") && line.ends_with(':') {
            section = line;
            continue;
        }
        let failure = failures.last_mut().expect("starts with one");
        match section {
            "* What went wrong:" => failure.what.push(line.clone()),
            "* Where:" if failure.place.is_none() && !line.is_empty() => {
                failure.place = Some(place(line, cwd));
            }
            "* Try:" => {
                let advice = line.trim_start_matches("> ");
                let usual = USUAL_ADVICE.iter().any(|usual| advice.starts_with(usual));
                if !advice.is_empty() && !usual {
                    failure.help.push(advice.to_owned());
                }
            }
            _ if line.is_empty() => {}
            _ => failure.other.push(line.clone()),
        }
    }
    for failure in &mut failures {
        // The line between two failures.
        while failure
            .what
            .last()
            .is_some_and(|l| l.is_empty() || l.chars().all(|c| c == '-' || c == '='))
        {
            failure.what.pop();
        }
    }
    failures.retain(|failure| *failure != Failure::default());
    failures
}

/// `Build file '/a/build.gradle' line: 5` is `build.gradle:5`, seen from `/a`.
fn place(text: &str, cwd: &Path) -> String {
    let mut quoted = text.split('\'');
    match (quoted.next(), quoted.next(), quoted.next()) {
        (Some(_), Some(path), Some(rest)) => {
            let path = short(Path::new(path), cwd);
            match rest.trim().strip_prefix("line: ") {
                Some(line) => format!("{path}:{line}"),
                None => path,
            }
        }
        _ => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        text.lines().map(str::to_owned).collect()
    }

    #[test]
    fn knows_a_task_from_its_path() {
        assert_eq!(split(":samples:demo:run"), (":samples:demo", "run"));
        assert_eq!(split(":run"), (":", "run"));
        assert!(is_compile("compileKotlin") && is_compile("compileDebugJavaWithJavac"));
        assert!(is_compile("compileAndroidMain") && !is_compile("compileDebugShaders"));
    }

    #[test]
    fn reads_one_failure() {
        let text = "\n* Where:\nBuild file '/a/app/build.gradle.kts' line: 5\n\n\
                    * What went wrong:\nA problem occurred.\n> Something\n\n\
                    * Try:\n> Run with --stacktrace option.\n> Install the SDK.\n\
                    > Get more help at https://help.gradle.org.\n";
        assert_eq!(
            split_failures(&lines(text), Path::new("/a")),
            [Failure {
                what: lines("A problem occurred.\n> Something"),
                place: Some("app/build.gradle.kts:5".into()),
                help: vec!["Install the SDK.".into()],
                other: vec![],
            }]
        );
    }

    #[test]
    fn reads_several_failures() {
        let rule = "-----------";
        let text = format!(
            "\n1: Task failed with an exception.\n{rule}\n* What went wrong:\nOne\n\n* Try:\n\
             > Run with --scan.\n==========\n\n2: Task failed with an exception.\n{rule}\n\
             * What went wrong:\nTwo\n\n==========\n"
        );
        let failures = split_failures(&lines(&text), Path::new("/"));
        let what: Vec<_> = failures.iter().map(|f| f.what.join("|")).collect();
        assert_eq!(what, ["One", "Two"]);
    }

    #[test]
    fn keeps_sections_it_does_not_know() {
        let failures = split_failures(
            &lines("* Exception is:\njava.lang.Error\n\tat x"),
            Path::new("/"),
        );
        assert_eq!(failures[0].other, ["java.lang.Error", "\tat x"]);
    }
}
