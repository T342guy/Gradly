//! `gradly setup`: looks at a build, asks what cannot be known, and writes a
//! `gradly.toml` that works.

use std::io::{BufRead, IsTerminal, Write as _};

use crate::complete::Startup;
use crate::config::{self, Config};
use crate::detect::{self, Body, Suggestion};
use crate::error::{Error, Result};
use crate::gradle::leave_on_ctrl_c;
use crate::init::{self, quoted};
use crate::locate::Location;
use crate::model::uncapitalize;
use crate::output::ui::{self, BOLD, BUSY, DIM, GOOD, count, errln};
use crate::parts::Parts;

#[derive(Debug, Clone, Copy)]
pub struct Mode {
    ask: bool,
    dry_run: bool,
}

impl Mode {
    pub fn new(yes: bool, dry_run: bool) -> Result<Self> {
        let terminal = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
        if !terminal && !yes && !dry_run {
            return Err(
                Error::new("`gradly setup` asks questions, and there is no terminal")
                    .help("`gradly setup --yes` asks nothing, and adds every command it finds"),
            );
        }
        Ok(Self {
            ask: terminal && !yes,
            dry_run,
        })
    }
}

/// What goes into gradly.toml.
#[derive(Debug, Default)]
struct Chosen {
    run: Option<String>,
    variant: Option<String>,
    commands: Vec<Suggestion>,
}

impl Chosen {
    fn is_empty(&self) -> bool {
        self.run.is_none() && self.variant.is_none() && self.commands.is_empty()
    }

    fn defaults(&self) -> String {
        let mut out = String::new();
        if self.run.is_none() && self.variant.is_none() {
            return out;
        }
        out += "\n[defaults]\n";
        if let Some(run) = &self.run {
            out += &format!("run = {}\n", quoted(run));
        }
        if let Some(variant) = &self.variant {
            out += &format!("variant = {}\n", quoted(variant));
        }
        out
    }

    fn commands(&self) -> String {
        let mut out = String::new();
        for command in &self.commands {
            let (key, list) = match &command.body {
                Body::Tasks(list) => ("tasks", list),
                Body::Steps(list) => ("steps", list),
            };
            let list: Vec<_> = list.iter().map(|item| quoted(item)).collect();
            out += &format!(
                "\n[commands.{}]\nabout = {}\n{key} = [{}]\n",
                command.name,
                quoted(command.about),
                list.join(", ")
            );
        }
        out
    }
}

pub fn run(location: &Location, parts: &Parts, mode: Mode) -> Result<()> {
    let all = parts.all();
    ui::status(GOOD, "Found", &count(all.len(), "part"));
    for part in &all {
        let label = parts.label(part);
        errln!(
            "{:>12} {label} {DIM}({}){DIM:#}",
            "",
            part.kind().describe()
        );
    }

    let mut asker = mode.ask.then(|| {
        leave_on_ctrl_c();
        Asker {
            input: std::io::stdin().lock(),
        }
    });
    let chosen = choose(location, parts, asker.as_mut())?;
    write(location, parts, &chosen, mode)?;
    if !mode.dry_run {
        completion(asker.as_mut())?;
    }
    Ok(())
}

fn choose(
    location: &Location,
    parts: &Parts,
    mut asker: Option<&mut Asker<impl BufRead>>,
) -> Result<Chosen> {
    let mut chosen = Chosen::default();
    // What is in a gradly.toml already was put there on purpose.
    if !location.has_config {
        let all = parts.all();
        let can_run: Vec<_> = all.iter().filter(|p| p.can_run()).collect();
        if can_run.len() > 1 {
            let names: Vec<String> = can_run.iter().map(|p| parts.label(p)).collect();
            match &mut asker {
                Some(asker) => {
                    let question = "What should plain `gradly run` start?";
                    chosen.run = asker.one(question, names, "always ask for the part")?;
                }
                None => ui::status(
                    DIM,
                    "Note",
                    &format!(
                        "several parts can be run; set the usual one with [defaults] run = {}",
                        quoted(&names[0])
                    ),
                ),
            }
        }

        // Only product flavors make this worth a question.
        let mut variants: Vec<String> = all
            .iter()
            .flat_map(|part| part.variants())
            .map(uncapitalize)
            .filter(|variant| variant.ends_with("Debug"))
            .collect();
        variants.sort();
        variants.dedup();
        if variants.len() > 1
            && let Some(asker) = &mut asker
        {
            let question = "Which variant of the Android app do you usually work on?";
            chosen.variant = asker.one(question, variants, "always ask for the variant")?;
        }
    }

    let found = detect::suggestions(parts);
    chosen.commands = match asker {
        Some(asker) if !found.is_empty() => asker.several(
            "These commands fit this build. Which should be added?",
            found,
            |command| {
                format!(
                    "{:<14} {} {DIM}({}){DIM:#}",
                    command.name,
                    command.about,
                    command.does()
                )
            },
        )?,
        _ => found,
    };
    Ok(chosen)
}

fn write(location: &Location, parts: &Parts, chosen: &Chosen, mode: Mode) -> Result<()> {
    let path = location.config_dir.join(config::FILE_NAME);
    let shown = ui::short(&path, parts.cwd);
    if chosen.is_empty() {
        let text = if location.has_config {
            format!("{shown} has everything there is to add")
        } else {
            "gradly works here without a gradly.toml".to_owned()
        };
        ui::status(GOOD, "Finished", &text);
        return Ok(());
    }

    let (new, old) = if location.has_config {
        let old = std::fs::read_to_string(&path)
            .map_err(|e| Error::new(format!("could not read {}: {e}", path.display())))?;
        let end = if old.ends_with('\n') { "" } else { "\n" };
        (format!("{end}{}", chosen.commands()), old)
    } else {
        let mut new = String::from(
            "# Settings for gradly, written by `gradly setup`. Change them as you like.\n",
        );
        new += &init::root(location);
        new += &chosen.defaults();
        new += &chosen.commands();
        (new, String::new())
    };
    Config::parse(&format!("{old}{new}")).map_err(|e| {
        Error::new(format!("this could not be added to {shown}: {}", e.message))
            .help("add it by hand:")
            .help(new.trim().to_owned())
    })?;

    if mode.dry_run {
        ui::to_stdout(format_args!("{}", new.trim_start_matches('\n')));
        return Ok(());
    }
    errln!();
    for line in new.trim().lines() {
        errln!("{:>12} {DIM}{line}{DIM:#}", "");
    }
    errln!();
    if location.has_config {
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .and_then(|mut file| file.write_all(new.as_bytes()))
            .map_err(|e| Error::new(format!("could not write {}: {e}", path.display())))?;
        let names: Vec<_> = chosen.commands.iter().map(|c| c.name).collect();
        ui::status(GOOD, "Added", &format!("{} to {shown}", names.join(", ")));
    } else {
        init::create(location, &new, parts)?;
    }
    Ok(())
}

/// Tab completion belongs to the person, not to the build, so their files are only
/// changed if they say so.
fn completion(asker: Option<&mut Asker<impl BufRead>>) -> Result<()> {
    let Some(startup) = Startup::find() else {
        return Ok(());
    };
    let file = startup.file.display();
    let there = std::fs::read_to_string(&startup.file).unwrap_or_default();
    if there.contains("gradly completions") {
        return Ok(());
    }
    let wanted = match asker {
        Some(asker) => asker.yes(&format!("Add Tab completion for gradly to {file}?"))?,
        None => false,
    };
    if !wanted {
        ui::status(
            DIM,
            "Note",
            &format!("for Tab completion, add this to {file}: {}", startup.line),
        );
        return Ok(());
    }
    let end = if there.is_empty() || there.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    if let Some(dir) = startup.file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(&startup.file)
        .and_then(|mut out| writeln!(out, "{end}\n# Tab completion for gradly\n{}", startup.line))
        .map_err(|e| Error::new(format!("could not write {file}: {e}")))?;
    ui::status(GOOD, "Added", &format!("Tab completion, in {file}"));
    ui::help("open a new terminal to use it");
    Ok(())
}

/// Asks questions, one line for each answer.
struct Asker<R> {
    input: R,
}

impl<R: BufRead> Asker<R> {
    fn answer(&mut self, hint: &str) -> Result<String> {
        ui::to_stderr(format_args!("{BUSY}>{BUSY:#} {DIM}{hint}:{DIM:#} "));
        let mut line = String::new();
        match self.input.read_line(&mut line) {
            Ok(n) if n > 0 => Ok(line.trim().to_lowercase()),
            _ => {
                errln!();
                Err(Error::new("setup was stopped before the last question"))
            }
        }
    }

    fn list(question: &str, options: impl Iterator<Item = String>) {
        errln!("\n{BOLD}{question}{BOLD:#}");
        for (at, option) in options.enumerate() {
            errln!("{:>4}  {option}", at + 1);
        }
    }

    /// One of the options, or none of them for Enter.
    fn one(&mut self, question: &str, options: Vec<String>, none: &str) -> Result<Option<String>> {
        Self::list(question, options.iter().cloned());
        loop {
            let answer = self.answer(&format!("a number, or Enter to {none}"))?;
            if answer.is_empty() {
                return Ok(None);
            }
            // The name itself is as good as its number.
            let at = match number(&answer, options.len()) {
                Some(at) => Some(at),
                None => options.iter().position(|o| o.to_lowercase() == answer),
            };
            match at {
                Some(at) => return Ok(options.into_iter().nth(at)),
                None => ui::help(&format!("a number from 1 to {}", options.len())),
            }
        }
    }

    /// Any of the options, and all of them for Enter.
    fn several<T>(
        &mut self,
        question: &str,
        options: Vec<T>,
        show: impl Fn(&T) -> String,
    ) -> Result<Vec<T>> {
        Self::list(question, options.iter().map(show));
        loop {
            let answer = self.answer("Enter for all, `none`, or numbers such as 1 3")?;
            if answer.is_empty() || answer == "all" {
                return Ok(options);
            }
            if answer == "none" {
                return Ok(Vec::new());
            }
            let numbers: Option<Vec<usize>> = answer
                .split([' ', ','])
                .filter(|word| !word.is_empty())
                .map(|word| number(word, options.len()))
                .collect();
            if let Some(numbers) = numbers {
                let all = options.into_iter().enumerate();
                let picked = all.filter(|(at, _)| numbers.contains(at));
                return Ok(picked.map(|(_, option)| option).collect());
            }
            ui::help(&format!("numbers from 1 to {}", options.len()));
        }
    }

    /// Only a clear yes is one.
    fn yes(&mut self, question: &str) -> Result<bool> {
        errln!("\n{BOLD}{question}{BOLD:#}");
        Ok(matches!(self.answer("y or N")?.as_str(), "y" | "yes"))
    }
}

/// `1` is the first of them.
fn number(word: &str, options: usize) -> Option<usize> {
    let at = word.parse::<usize>().ok()?.checked_sub(1)?;
    (at < options).then_some(at)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testing::*;
    use crate::model::{Model, Project};
    use std::path::Path;

    fn asker(answers: &'static str) -> Asker<&'static [u8]> {
        Asker {
            input: answers.as_bytes(),
        }
    }

    fn formatted(mut project: Project) -> Project {
        project.tasks.insert("spotlessApply".into());
        project.tasks.insert("dependencyUpdates".into());
        project
    }

    fn build() -> Model {
        model(vec![
            formatted(library(":core")),
            program(":server"),
            variants(
                ":app",
                "com.android.application",
                &["FreeDebug", "PaidDebug"],
            ),
        ])
    }

    /// The gradly.toml that these answers make.
    fn file(model: &Model, answers: Option<&'static str>, has_config: bool) -> Result<String> {
        let config = Config::default();
        let parts = Parts {
            model,
            config: &config,
            cwd: Path::new("/"),
        };
        let location = Location {
            root: "/repo".into(),
            config_dir: "/repo".into(),
            has_config,
            config: Config::default(),
        };
        let mut asker = answers.map(asker);
        let chosen = choose(&location, &parts, asker.as_mut())?;
        Ok(chosen.defaults() + &chosen.commands())
    }

    #[test]
    fn answers_become_a_file_that_works() {
        let text = file(&build(), Some("1\npaidDebug\n1 3\n"), false).unwrap();
        let config = Config::parse(&text).unwrap();
        assert_eq!(config.defaults.run.as_deref(), Some("server"));
        assert_eq!(config.defaults.variant.as_deref(), Some("paidDebug"));
        let commands: Vec<_> = config.commands.keys().collect();
        assert_eq!(commands, ["ci", "fmt"]);
        assert_eq!(
            config.commands["fmt"].tasks.as_deref().unwrap(),
            [":core:spotlessApply"]
        );
    }

    #[test]
    fn asks_again_after_a_wrong_answer() {
        let text = file(&build(), Some("7\nzebra\n2\n\n0\nnone\n"), false).unwrap();
        let config = Config::parse(&text).unwrap();
        assert_eq!(config.defaults.run.as_deref(), Some("app"));
        assert_eq!(config.defaults.variant, None);
        assert!(config.commands.is_empty());
        // The answers end too early.
        assert!(file(&build(), Some("1\n"), false).is_err());
    }

    #[test]
    fn without_questions_nothing_is_guessed() {
        let text = file(&build(), None, false).unwrap();
        let config = Config::parse(&text).unwrap();
        assert_eq!((config.defaults.run, config.defaults.variant), (None, None));
        assert_eq!(config.commands.len(), 3);
    }

    #[test]
    fn a_file_that_is_there_only_gets_commands() {
        let text = file(&build(), Some("\n"), true).unwrap();
        assert!(!text.contains("[defaults]"), "{text}");
        assert!(text.contains("[commands.outdated]"), "{text}");
    }

    #[test]
    fn only_a_clear_yes_is_a_yes() {
        for (answer, yes) in [
            ("y\n", true),
            ("YES\n", true),
            ("\n", false),
            ("n\n", false),
        ] {
            assert_eq!(asker(answer).yes("?").unwrap(), yes, "{answer:?}");
        }
    }
}
