//! `gradly.toml`: names for parts, new commands, and changed built-in ones.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::error::{Error, Result};

pub const FILE_NAME: &str = "gradly.toml";

/// Built-in commands that `[commands.<name>]` may change.
pub const CHANGEABLE: [&str; 5] = ["build", "test", "check", "run", "clean"];

/// Built-in commands that always mean the same thing.
pub const RESERVED: [&str; 11] = [
    "watch",
    "parts",
    "tasks",
    "setup",
    "init",
    "doctor",
    "completions",
    "log",
    "gradle",
    "help",
    "__complete",
];

/// Short forms of built-in commands.
const SHORT: [(&str, &str); 3] = [("b", "build"), ("t", "test"), ("r", "run")];

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Where the Gradle build is, if not beside this file.
    pub root: Option<PathBuf>,
    #[serde(default)]
    pub defaults: Defaults,
    /// Short name to Gradle path.
    #[serde(default)]
    pub parts: BTreeMap<String, String>,
    #[serde(default)]
    pub commands: BTreeMap<String, Command>,
}

/// What a command works on when no part is named.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Defaults {
    pub run: Option<String>,
    pub build: Option<Vec<String>>,
    pub test: Option<Vec<String>>,
    pub check: Option<Vec<String>>,
    pub clean: Option<Vec<String>>,
    /// The usual variant of Android parts with product flavors.
    pub variant: Option<String>,
}

impl Defaults {
    pub fn parts(&self, command: &str) -> Option<&[String]> {
        match command {
            "build" => self.build.as_deref(),
            "test" => self.test.as_deref(),
            "check" => self.check.as_deref(),
            "clean" => self.clean.as_deref(),
            _ => None,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Command {
    pub about: Option<String>,
    /// Gradle tasks. `{part}` is filled in for each part.
    pub tasks: Option<Vec<String>>,
    /// A part to run.
    pub run: Option<String>,
    /// Other gradly commands, in order.
    pub steps: Option<Vec<String>>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

impl Config {
    pub fn read(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| Error::new(format!("could not read {}: {e}", path.display())))?;
        Self::parse(&text).map_err(|mut e| {
            e.message = format!("{} is not valid: {}", path.display(), e.message);
            e
        })
    }

    pub fn parse(text: &str) -> Result<Self> {
        let config: Self =
            toml::from_str(text).map_err(|e| Error::new(e.to_string().trim_end().to_owned()))?;
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<()> {
        for (name, command) in &self.commands {
            if RESERVED.contains(&name.as_str()) {
                return Err(Error::new(format!("[commands.{name}] cannot be changed"))
                    .help(format!("these can: {}", CHANGEABLE.join(", "))));
            }
            if let Some((_, long)) = SHORT.iter().find(|(short, _)| short == name) {
                return Err(Error::new(format!(
                    "`{name}` cannot be a command name: it is short for `{long}`"
                )));
            }
            if name.is_empty() || name.starts_with('-') || name.contains(char::is_whitespace) {
                return Err(Error::new(format!("`{name}` cannot be a command name")));
            }
            let kinds = [
                command.tasks.is_some(),
                command.run.is_some(),
                command.steps.is_some(),
            ];
            if kinds.iter().filter(|set| **set).count() != 1 {
                return Err(Error::new(format!(
                    "[commands.{name}] needs exactly one of `tasks`, `run` or `steps`"
                )));
            }
            if command.steps.is_some() && !(command.args.is_empty() && command.env.is_empty()) {
                return Err(Error::new(format!(
                    "[commands.{name}] has `steps`, which take no `args` or `env`"
                ))
                .help("write the arguments in the step: steps = [\"run server -- --port 80\"]"));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::Config;

    #[test]
    fn reads_every_kind_of_command() {
        let config = Config::parse(
            r#"
            root = "android"
            [defaults]
            run = "server"
            build = ["app"]
            variant = "freeDebug"
            [parts]
            phone = ":simphone"
            [commands.container]
            about = "Files for the image"
            tasks = [":server:container"]
            [commands.admin-link]
            run = "server"
            args = ["admin-link"]
            env = { FORCE_COLOR = "1" }
            [commands.ci]
            steps = ["check", "container"]
            "#,
        )
        .unwrap();
        assert_eq!(config.commands.len(), 3);
        assert_eq!(config.defaults.parts("build").unwrap(), ["app"]);
        assert_eq!(config.defaults.variant.as_deref(), Some("freeDebug"));
        assert_eq!(config.parts["phone"], ":simphone");
    }

    #[test]
    fn an_unknown_key_is_an_error_with_its_line() {
        let error = Config::parse("[defaults]\nrnu = \"server\"\n").unwrap_err();
        assert!(error.message.contains("line 2"), "{}", error.message);
        assert!(error.message.contains("rnu"), "{}", error.message);
    }

    #[test]
    fn a_command_does_one_thing() {
        assert!(Config::parse("[commands.x]\nabout = \"nothing\"").is_err());
        assert!(Config::parse("[commands.x]\ntasks = []\nrun = \"a\"").is_err());
        assert!(Config::parse("[commands.x]\nsteps = [\"build\"]\nargs = [\"a\"]").is_err());
        assert!(Config::parse("[commands.b]\ntasks = [\"a\"]").is_err());
        assert!(Config::parse("[commands.doctor]\ntasks = [\"a\"]").is_err());
    }
}
