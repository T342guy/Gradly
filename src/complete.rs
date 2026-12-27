//! What Tab offers. It has to be instant, so it never starts Gradle.

use std::path::Path;

use clap::CommandFactory;

use crate::cli::{Cli, Shell};
use crate::locate::{Location, locate};
use crate::model::Cache;
use crate::parts::Parts;

pub fn script(shell: Shell) -> &'static str {
    match shell {
        Shell::Bash => {
            r#"_gradly() {
    local IFS=$'\n'
    COMPREPLY=($(gradly __complete "${COMP_WORDS[@]:1:COMP_CWORD}" 2>/dev/null | cut -f1))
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
                println!("{value}");
            } else {
                println!("{value}\t{about}");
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
    let mut words = before.iter().filter(|w| !w.starts_with('-'));
    let mut command = words.next().map(String::as_str);
    let watching = command == Some("watch");
    if watching {
        command = words.next().map(String::as_str);
    }

    if current.starts_with('-') {
        return flags(command);
    }
    let location = locate(cwd).ok();
    match command {
        None => commands(location.as_ref(), watching),
        Some("completions") => ["bash", "zsh", "fish"]
            .map(|s| (s.to_owned(), String::new()))
            .to_vec(),
        Some("parts" | "init" | "doctor" | "log" | "gradle") => Vec::new(),
        Some(_) => location.map(|l| part_names(&l, cwd)).unwrap_or_default(),
    }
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
    let cached = Cache::for_build(&location.root)
        .ok()
        .and_then(|c| c.stale());
    let Some(model) = cached else {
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
    }
}
