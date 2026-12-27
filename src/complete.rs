//! What Tab offers. It has to be instant, so it never starts Gradle.

use std::path::{Path, PathBuf};

use clap::CommandFactory;

use crate::cli::{Cli, Shell, command_at};
use crate::locate::{Location, locate};
use crate::model::{Cache, Model, uncapitalize};
use crate::output::ui::outln;
use crate::parts::Parts;

/// The file a shell reads when it starts, and the line in it that turns on Tab
/// completion.
pub struct Startup {
    pub file: PathBuf,
    pub line: &'static str,
}

impl Startup {
    /// For the user's own shell, if gradly knows it.
    pub fn find() -> Option<Self> {
        let shell = PathBuf::from(std::env::var_os("SHELL")?);
        let home = std::env::home_dir()?;
        let folder = |name: &str| {
            let dir = std::env::var_os(name).map(PathBuf::from);
            dir.filter(|dir| dir.is_absolute())
        };
        let (file, line) = match shell.file_name()?.to_str()? {
            "bash" => (home.join(".bashrc"), r#"eval "$(gradly completions bash)""#),
            "zsh" => (
                folder("ZDOTDIR").unwrap_or(home).join(".zshrc"),
                "source <(gradly completions zsh)",
            ),
            "fish" => (
                folder("XDG_CONFIG_HOME")
                    .unwrap_or_else(|| home.join(".config"))
                    .join("fish/config.fish"),
                "gradly completions fish | source",
            ),
            _ => return None,
        };
        Some(Self { file, line })
    }
}

pub fn script(shell: Shell) -> &'static str {
    match shell {
        Shell::Bash => {
            r#"_gradly() {
    # Not COMP_WORDS: bash splits `server:run` into three words there.
    local line=${COMP_LINE:0:COMP_POINT} words current
    read -ra words <<< "$line"
    [[ $line == *[[:space:]] ]] && words+=("")
    current=${words[${#words[@]}-1]}
    local IFS=$'\n'
    COMPREPLY=($(gradly __complete "${words[@]:1}" 2>/dev/null | cut -f1))
    # What is before the last `:` is on the line already, as far as bash knows.
    if [[ $current == *:* && $COMP_WORDBREAKS == *:* ]]; then
        COMPREPLY=("${COMPREPLY[@]#"${current%"${current##*:}"}"}")
    fi
}
complete -o default -F _gradly gradly
"#
        }
        Shell::Zsh => {
            r#"#compdef gradly
_gradly() {
    local -a found
    local tab=$'\t'
    found=("${(@f)$(gradly __complete "${(@)words[2,CURRENT]}" 2>/dev/null)}")
    found=("${(@)found//:/\\:}")
    found=("${(@)found/$tab/:}")
    [[ -n "$found" ]] && _describe gradly found || _files
}
compdef _gradly gradly
"#
        }
        Shell::Fish => {
            r#"function __gradly
    set -l words (commandline -opc) (commandline -ct)
    gradly __complete $words[2..-1] 2>/dev/null
end
complete -c gradly -a '(__gradly)'
"#
        }
    }
}

/// Prints what the last word could become, with a description after a tab.
pub fn print(words: &[String], cwd: &Path) {
    let (current, before) = match words.split_last() {
        Some((current, before)) => (current.as_str(), before),
        None => ("", &[] as &[String]),
    };
    for (value, about) in offers(before, current, cwd) {
        if value.starts_with(current) {
            if about.is_empty() {
                outln!("{value}");
            } else {
                outln!("{value}\t{about}");
            }
        }
    }
}

type Offer = (String, String);

fn offers(before: &[String], current: &str, cwd: &Path) -> Vec<Offer> {
    // What comes after `--` is for the program, and unknown.
    if before.iter().any(|w| w == "--") {
        return Vec::new();
    }
    let mut rest = after_command(before);
    let mut command = rest.map(|(command, _)| command);
    let watching = command == Some("watch");
    if watching {
        rest = rest.and_then(|(_, words)| after_command(words));
        command = rest.map(|(command, _)| command);
    }
    let words = rest.map_or(&[] as &[String], |(_, words)| words);

    if current.starts_with('-') {
        return flags(command);
    }
    let location = locate(cwd).ok();
    match before.last().map(String::as_str) {
        Some("--variant") => return build(location.as_ref(), cwd, variant_names),
        Some("--device" | "-d" | "-P") => return Vec::new(),
        _ => {}
    }
    match command {
        None => {
            let mut offers = commands(location.as_ref(), watching);
            // A build has hundreds of tasks, so not before a letter is typed.
            if !current.is_empty() {
                let tasks = build(location.as_ref(), cwd, |parts| tasks(parts, current));
                offers.extend(tasks);
            }
            offers
        }
        Some("completions") => ["bash", "zsh", "fish"]
            .map(|s| (s.to_owned(), String::new()))
            .to_vec(),
        Some("parts" | "setup" | "init" | "doctor" | "log" | "gradle" | "help") => Vec::new(),
        Some("run" | "r") => {
            // It takes one part.
            if words.iter().any(|word| !word.starts_with('-')) {
                return Vec::new();
            }
            let programs = build(location.as_ref(), cwd, |parts| programs(parts, current));
            match location {
                Some(location) if programs.is_empty() => part_names(&location, cwd),
                _ => programs,
            }
        }
        Some(_) => location.map(|l| part_names(&l, cwd)).unwrap_or_default(),
    }
}

/// The command in a line, and the words after it.
fn after_command(words: &[String]) -> Option<(&str, &[String])> {
    let at = command_at(words)?;
    Some((&words[at], &words[at + 1..]))
}

/// Looks something up in what Gradle said last, or offers nothing.
fn build(
    location: Option<&Location>,
    cwd: &Path,
    look: impl Fn(&Parts) -> Vec<Offer>,
) -> Vec<Offer> {
    let known = location.and_then(|location| Some((location, stale(location)?)));
    let Some((location, model)) = known else {
        return Vec::new();
    };
    look(&Parts {
        model: &model,
        config: &location.config,
        cwd,
    })
}

fn stale(location: &Location) -> Option<Model> {
    Cache::for_build(&location.root).ok()?.stale()
}

/// Gradle's tasks: `installDist`, or `server:installDist` once there is a `:`.
fn tasks(parts: &Parts, current: &str) -> Vec<Offer> {
    let mut names: Vec<String> = Vec::new();
    for project in &parts.model.projects {
        if !current.contains(':') {
            names.extend(project.tasks.iter().cloned());
            continue;
        }
        let label = parts.label(project);
        let prefix = if current.starts_with(':') || label == ":" {
            project.task("")
        } else {
            format!("{label}:")
        };
        if current.starts_with(&prefix) {
            names.extend(project.tasks.iter().map(|task| format!("{prefix}{task}")));
        }
    }
    names.sort();
    names.dedup();
    names.retain(|name| {
        let hidden = |command: &str| command == name;
        !crate::config::CHANGEABLE.into_iter().any(hidden)
            && !crate::config::RESERVED.into_iter().any(hidden)
            && !parts.config.commands.contains_key(name)
    });
    let about = |name| (name, "Gradle task".to_owned());
    names.into_iter().map(about).collect()
}

/// What `run` can start.
fn programs(parts: &Parts, current: &str) -> Vec<Offer> {
    let mut offers = Vec::new();
    for part in parts.all().into_iter().filter(|p| p.can_run()) {
        offers.push((parts.label(part), part.kind().describe().to_owned()));
    }
    if current.contains(':') {
        for part in parts.all() {
            let label = parts.label(part);
            let named = part.runs.iter().map(|task| format!("{label}:{task}"));
            offers.extend(named.map(|name| (name, "program".to_owned())));
        }
    }
    offers
}

fn variant_names(parts: &Parts) -> Vec<Offer> {
    let all = parts.all();
    let mut names: Vec<String> = all
        .iter()
        .flat_map(|part| part.variants())
        .map(uncapitalize)
        .collect();
    names.sort();
    names.dedup();
    names
        .into_iter()
        .map(|name| (name, String::new()))
        .collect()
}

fn flags(command: Option<&str>) -> Vec<Offer> {
    let cli = Cli::command();
    let own = command.and_then(|name| cli.find_subcommand(name));
    cli.get_arguments()
        .chain(own.into_iter().flat_map(|c| c.get_arguments()))
        .filter_map(|arg| {
            let about = arg.get_help().map(ToString::to_string).unwrap_or_default();
            Some((format!("--{}", arg.get_long()?), about))
        })
        .collect()
}

fn commands(location: Option<&Location>, watching: bool) -> Vec<Offer> {
    let mut offers: Vec<Offer> = Vec::new();
    if let Some(location) = location {
        for (name, command) in &location.config.commands {
            offers.push((name.clone(), command.about.clone().unwrap_or_default()));
        }
    }
    let cli = Cli::command();
    for command in cli.get_subcommands().filter(|c| !c.is_hide_set()) {
        let name = command.get_name();
        let repeats = matches!(name, "build" | "test" | "check" | "clean");
        if (repeats || !watching) && !offers.iter().any(|(known, _)| known == name) {
            let about = command.get_about().map(ToString::to_string);
            offers.push((name.to_owned(), about.unwrap_or_default()));
        }
    }
    offers
}

fn part_names(location: &Location, cwd: &Path) -> Vec<Offer> {
    let Some(model) = stale(location) else {
        let names = included(&location.root);
        return names.into_iter().map(|n| (n, String::new())).collect();
    };
    let parts = Parts {
        model: &model,
        config: &location.config,
        cwd,
    };
    parts
        .names()
        .into_iter()
        .map(|name| {
            let about = match parts.find(&name).as_deref() {
                Ok([part]) => part.kind().describe().to_owned(),
                Ok(several) => format!("{} parts", several.len()),
                Err(_) => String::new(),
            };
            (name, about)
        })
        .collect()
}

/// The parts in the settings file, until Gradle has been asked once.
fn included(root: &Path) -> Vec<String> {
    let text = ["settings.gradle.kts", "settings.gradle"]
        .iter()
        .find_map(|name| std::fs::read_to_string(root.join(name)).ok())
        .unwrap_or_default();
    read_includes(&text)
}

fn read_includes(text: &str) -> Vec<String> {
    let code: String = text
        .lines()
        .map(|line| line.split("//").next().unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n");
    let mut names = Vec::new();
    for (at, word) in code.match_indices("include") {
        let after = &code[at + word.len()..];
        let is_word = code[..at]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric() && c != '.');
        let list = match after.trim_start().chars().next() {
            Some('(') => after.split(')').next(),
            Some('\'' | '"') => after.split("\n\n").next(),
            _ => None,
        };
        let (true, Some(list)) = (is_word, list) else {
            continue;
        };
        // Every second piece is inside quotes.
        for name in list.split(['"', '\'']).skip(1).step_by(2) {
            names.push(name.trim_start_matches(':').replace(':', "/"));
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testing::*;

    #[test]
    fn reads_parts_from_settings() {
        let kotlin = "rootProject.name = \"x\"\n// include(\":no\")\n\
            repositories { content { includeGroup(\"com.x\") } }\n\
            include(\":core\", \":app\")\ninclude(\n    \":testapps:vpn\", \":testapps:tabs\",\n)";
        assert_eq!(
            read_includes(kotlin),
            ["core", "app", "testapps/vpn", "testapps/tabs"]
        );
        assert_eq!(
            read_includes("include 'a',\n  'b:c'\n\nfoo 'd'"),
            ["a", "b/c"]
        );
    }

    #[test]
    fn offers_commands_then_flags() {
        let nowhere = Path::new("/");
        let names = |before: &[&str], current: &str| -> Vec<String> {
            let before: Vec<String> = before.iter().map(|w| (*w).to_owned()).collect();
            let offers = offers(&before, current, nowhere);
            offers.into_iter().map(|(name, _)| name).collect()
        };
        assert!(names(&[], "").contains(&"build".to_owned()));
        assert!(!names(&["watch"], "").contains(&"doctor".to_owned()));
        assert!(names(&["build"], "--").contains(&"--release".to_owned()));
        assert!(!names(&["test"], "--").contains(&"--release".to_owned()));
        assert!(names(&["run", "x", "--"], "").is_empty());
        assert!(names(&["-P", "a=1"], "").contains(&"build".to_owned()));
        assert!(names(&["run"], "--").contains(&"--variant".to_owned()));
    }

    #[test]
    fn offers_tasks_programs_and_variants() {
        let model = model(vec![
            with_runs(program(":server"), &["runWorker"]),
            library(":core"),
            variants(":app", "com.android.application", &["FreeDebug"]),
        ]);
        let config = crate::config::Config::default();
        let parts = Parts {
            model: &model,
            config: &config,
            cwd: Path::new("/"),
        };
        let names = |offers: Vec<Offer>| -> Vec<String> {
            offers.into_iter().map(|(name, _)| name).collect()
        };
        let plain = names(tasks(&parts, "ass"));
        assert!(plain.contains(&"assembleFreeDebug".to_owned()));
        // `gradly build` is its own command, not Gradle's task.
        assert!(!plain.contains(&"check".to_owned()));
        let of_part = names(tasks(&parts, "server:"));
        assert!(of_part.contains(&"server:runWorker".to_owned()));
        assert!(!of_part.contains(&"core:classes".to_owned()));
        assert!(names(tasks(&parts, ":core:")).contains(&":core:classes".to_owned()));

        assert_eq!(names(programs(&parts, "")), ["server", "app"]);
        assert!(names(programs(&parts, "server:")).contains(&"server:runWorker".to_owned()));
        assert_eq!(names(variant_names(&parts)), ["freeDebug"]);
    }
}
