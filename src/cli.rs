//! The command line.

use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};

use crate::config::{CHANGEABLE, RESERVED};
use crate::error::{Error, Result};

const AFTER_HELP: &str = "\
Any Gradle task is a command too: `gradly publishToMavenLocal`.
Without a part, a command works on all of them. `.` is the part you are in.";

#[derive(Debug, Parser)]
#[command(
    name = "gradly",
    version,
    about = "A cargo-style command line for Gradle",
    after_help = AFTER_HELP,
    subcommand_required = true,
    arg_required_else_help = true
)]
pub struct Cli {
    #[command(flatten)]
    pub global: Global,
    #[command(subcommand)]
    pub command: Cmd,
}

#[derive(Debug, Clone, Default, Args)]
pub struct Global {
    /// Show Gradle's own output
    #[arg(long, global = true)]
    pub raw: bool,
    /// Print the gradlew command instead of running it
    #[arg(short = 'n', long, global = true)]
    pub dry_run: bool,
    /// Print the gradlew command, then run it
    #[arg(short, long, global = true)]
    pub verbose: bool,
    /// Set a Gradle property, such as -Pversion=1.2
    #[arg(short = 'P', value_name = "NAME=VALUE", global = true)]
    pub properties: Vec<String>,
}

impl Global {
    pub fn merge(&mut self, other: Global) {
        self.raw |= other.raw;
        self.dry_run |= other.dry_run;
        self.verbose |= other.verbose;
        for property in other.properties {
            if !self.properties.contains(&property) {
                self.properties.push(property);
            }
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum Cmd {
    /// Compile and package, without running tests
    #[command(visible_alias = "b")]
    Build {
        #[arg(value_name = "PART")]
        parts: Vec<String>,
        /// Build the release variant of Android parts
        #[arg(short, long)]
        release: bool,
        /// Build this variant of Android parts, such as freeDebug
        #[arg(long, value_name = "NAME")]
        variant: Option<String>,
        /// Carry on after a failure, and show everything that failed
        #[arg(short, long)]
        keep_going: bool,
    },
    /// Run tests
    #[command(visible_alias = "t")]
    Test {
        #[arg(value_name = "PART")]
        parts: Vec<String>,
        /// Test this variant of Android parts, such as freeDebug
        #[arg(long, value_name = "NAME")]
        variant: Option<String>,
        /// Carry on after a failure, and show everything that failed
        #[arg(short, long)]
        keep_going: bool,
        /// Only tests with this in their name
        #[arg(last = true, value_name = "FILTER")]
        filters: Vec<String>,
    },
    /// Run every test and check
    Check {
        #[arg(value_name = "PART")]
        parts: Vec<String>,
        /// Carry on after a failure, and show everything that failed
        #[arg(short, long)]
        keep_going: bool,
    },
    /// Start a program, or install and open an Android app
    #[command(visible_alias = "r")]
    Run {
        #[arg(value_name = "PART")]
        part: Option<String>,
        /// Install the release variant of an Android app
        #[arg(short, long)]
        release: bool,
        /// Install this variant of an Android app, such as freeDebug
        #[arg(long, value_name = "NAME")]
        variant: Option<String>,
        /// The phone or emulator to use, as `adb devices` names it
        #[arg(short, long, value_name = "SERIAL")]
        device: Option<String>,
        /// Arguments for the program
        #[arg(last = true, value_name = "ARGS")]
        args: Vec<String>,
    },
    /// Delete what was built
    Clean {
        #[arg(value_name = "PART")]
        parts: Vec<String>,
    },
    /// Repeat a command whenever a source file changes
    Watch {
        /// Any gradly command that ends by itself, such as `test core`
        #[arg(
            value_name = "COMMAND",
            required = true,
            trailing_var_arg = true,
            allow_hyphen_values = true
        )]
        command: Vec<String>,
    },
    /// List the parts of this build, and its own commands
    Parts,
    /// List the Gradle tasks of a part
    Tasks {
        #[arg(value_name = "PART")]
        part: Option<String>,
    },
    /// Look at this build, ask a few questions, and write a gradly.toml
    Setup {
        /// Ask nothing, and add every command that was found
        #[arg(short, long)]
        yes: bool,
    },
    /// Write a gradly.toml with examples to start from
    Init,
    /// Look for problems with Java, Gradle, Android and gradly.toml
    Doctor,
    /// Show Gradle's full output from the last command
    Log,
    /// Print a script that makes Tab complete commands and parts
    Completions { shell: Shell },
    /// Pass everything to gradlew unchanged
    Gradle {
        #[arg(
            value_name = "ARGS",
            trailing_var_arg = true,
            allow_hyphen_values = true
        )]
        args: Vec<String>,
    },
    #[command(name = "__complete", hide = true)]
    Complete {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        words: Vec<String>,
    },
    #[command(external_subcommand)]
    Other(Vec<String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Shell {
    Bash,
    Zsh,
    Fish,
}

/// Arguments of a command from gradly.toml, or of a Gradle task.
#[derive(Debug, Parser)]
#[command(disable_version_flag = true)]
struct OtherArgs {
    #[command(flatten)]
    global: Global,
    #[arg(value_name = "PART")]
    parts: Vec<String>,
    #[arg(last = true, value_name = "ARGS")]
    args: Vec<String>,
}

/// A command that runs something, whichever way it was written.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Request {
    pub name: String,
    pub parts: Vec<String>,
    pub args: Vec<String>,
    pub release: bool,
    pub variant: Option<String>,
    pub device: Option<String>,
    pub keep_going: bool,
    /// Gradle properties for this command alone, from a step in gradly.toml.
    pub properties: Vec<String>,
}

/// Either something to run, or one of the commands about gradly itself.
#[derive(Debug)]
pub enum Parsed {
    Run {
        request: Request,
        watch: bool,
        global: Global,
    },
    Own(Cmd, Global),
}

/// Where the command is: at the first word that is no flag, and no value of one.
pub fn command_at(words: &[String]) -> Option<usize> {
    let mut at = 0;
    while words.get(at)?.starts_with('-') {
        // `-P a=1` is two words, and `-Pa=1` is one.
        let short = !words[at].starts_with("--");
        let takes_next = short && words[at].find('P') == Some(words[at].len() - 1);
        at += if takes_next { 2 } else { 1 };
    }
    Some(at)
}

/// Reads a command line, without the program name.
pub fn parse(words: &[String]) -> std::result::Result<Parsed, clap::Error> {
    // These two take the rest of the line as it is, flags and all, which clap
    // would take for its own.
    if let Some(at) = command_at(words) {
        let rest = &words[at + 1..];
        let help = rest
            .first()
            .is_none_or(|first| first == "--help" || first == "-h");
        if words[at] == "gradle" {
            let global = Cli::try_parse_from(line(&[&words[..at], &["log".into()]]))?.global;
            let args = rest.to_vec();
            return Ok(Parsed::Own(Cmd::Gradle { args }, global));
        }
        if words[at] == "watch" && !help {
            let inner = parse(&[&words[..at], rest].concat())?;
            return match inner {
                Parsed::Run {
                    request, global, ..
                } => Ok(Parsed::Run {
                    request,
                    global,
                    watch: true,
                }),
                Parsed::Own(..) => Err(Cli::command().error(
                    clap::error::ErrorKind::InvalidSubcommand,
                    format!("`watch` cannot repeat `{}`", rest[0]),
                )),
            };
        }
    }

    let Cli {
        mut global,
        command,
    } = Cli::try_parse_from(line(&[words]))?;
    let request = |name: &str, parts| Request {
        name: name.to_owned(),
        parts,
        ..Request::default()
    };
    let request = match command {
        Cmd::Build {
            parts,
            release,
            variant,
            keep_going,
        } => Request {
            release,
            variant,
            keep_going,
            ..request("build", parts)
        },
        Cmd::Test {
            parts,
            variant,
            keep_going,
            filters,
        } => Request {
            args: filters,
            variant,
            keep_going,
            ..request("test", parts)
        },
        Cmd::Check { parts, keep_going } => Request {
            keep_going,
            ..request("check", parts)
        },
        Cmd::Clean { parts } => request("clean", parts),
        Cmd::Run {
            part,
            release,
            variant,
            device,
            args,
        } => Request {
            args,
            release,
            variant,
            device,
            ..request("run", part.into_iter().collect())
        },
        Cmd::Other(words) => {
            let name = &words[0];
            let other = OtherArgs::try_parse_from(
                std::iter::once(format!("gradly {name}")).chain(words[1..].iter().cloned()),
            )?;
            global.merge(other.global);
            Request {
                args: other.args,
                ..request(name, other.parts)
            }
        }
        own => return Ok(Parsed::Own(own, global)),
    };
    Ok(Parsed::Run {
        request,
        global,
        watch: false,
    })
}

fn line(parts: &[&[String]]) -> Vec<String> {
    let mut line = vec!["gradly".to_owned()];
    line.extend(parts.iter().flat_map(|p| p.iter().cloned()));
    line
}

/// Reads a step from gradly.toml.
pub fn parse_step(step: &str) -> Result<Request> {
    let words = split_words(step)?;
    let wrong = |why: String| Error::new(format!("the step `{step}` in gradly.toml {why}"));
    if words
        .first()
        .is_some_and(|w| RESERVED.contains(&w.as_str()))
    {
        return Err(wrong(format!(
            "cannot be used: `{}` is not a build step",
            words[0]
        )));
    }
    match parse(&words) {
        Ok(Parsed::Run { global, .. }) if global.raw || global.dry_run || global.verbose => {
            Err(wrong("cannot use --raw, -n or -v".into())
                .help("they work for the whole command: write them after it"))
        }
        Ok(Parsed::Run {
            request, global, ..
        }) => Ok(Request {
            properties: global.properties,
            ..request
        }),
        Ok(Parsed::Own(..)) => Err(wrong("is not a build step".into())),
        Err(e) => {
            let text = e.render().to_string();
            let first = text.lines().next().unwrap_or_default();
            let first = first.trim_start_matches("error: ");
            Err(wrong(format!("is not valid: {first}")))
        }
    }
}

/// Splits a line into words the way a shell does, for quotes and spaces only.
fn split_words(text: &str) -> Result<Vec<String>> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    for c in text.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => word.get_or_insert_default().push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            None if c.is_whitespace() => words.extend(word.take()),
            None => word.get_or_insert_default().push(c),
        }
    }
    if quote.is_some() {
        return Err(Error::new(format!(
            "the step `{text}` in gradly.toml has a quote that does not end"
        )));
    }
    words.extend(word);
    if words.is_empty() {
        return Err(Error::new("gradly.toml has an empty step"));
    }
    Ok(words)
}

pub fn is_changeable(name: &str) -> bool {
    CHANGEABLE.contains(&name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        split_words(line).unwrap()
    }

    fn run(line: &str) -> (Request, bool, Global) {
        match parse(&words(line)).unwrap() {
            Parsed::Run {
                request,
                watch,
                global,
            } => (request, watch, global),
            Parsed::Own(own, _) => panic!("{own:?}"),
        }
    }

    #[test]
    fn the_definition_is_sound() {
        Cli::command().debug_assert();
        OtherArgs::command().debug_assert();
    }

    #[test]
    fn program_arguments_come_after_two_dashes() {
        let (request, ..) = run("run phone -- http://localhost:8080 Sam --raw");
        assert_eq!(request.parts, ["phone"]);
        assert_eq!(request.args, ["http://localhost:8080", "Sam", "--raw"]);
    }

    #[test]
    fn flags_work_in_any_place() {
        for line in [
            "-n build core -Pa=1",
            "build core -n -Pa=1",
            "-Pa=1 container core -n",
            "container -Pa=1 -n core",
        ] {
            let (request, _, global) = run(line);
            assert_eq!(request.parts, ["core"], "{line}");
            assert!(global.dry_run, "{line}");
            assert_eq!(global.properties, ["a=1"], "{line}");
        }
    }

    #[test]
    fn watch_takes_any_command_with_its_flags() {
        let (request, watch, global) = run("watch -n test core -- Pin Lock");
        assert!(watch && global.dry_run);
        assert_eq!(request.name, "test");
        assert_eq!(request.args, ["Pin", "Lock"]);
        assert!(run("watch build --release").0.release);
        assert!(parse(&words("watch doctor")).is_err());
        assert!(parse(&words("watch")).is_err());
    }

    #[test]
    fn a_property_may_be_a_word_of_its_own() {
        for line in ["-P a=1 watch test core", "-nP a=1 watch test core"] {
            let (request, watch, global) = run(line);
            assert!(watch, "{line}");
            assert_eq!(request.parts, ["core"], "{line}");
            assert_eq!(global.properties, ["a=1"], "{line}");
        }
        let line = words("-P a=1 gradle --raw");
        let Parsed::Own(Cmd::Gradle { args }, global) = parse(&line).unwrap() else {
            panic!();
        };
        assert_eq!((args, global.raw), (vec!["--raw".to_owned()], false));
        assert_eq!(command_at(&words("-P")), None);
        assert_eq!(command_at(&words("-PP build")), Some(1));
    }

    #[test]
    fn help_is_a_command() {
        for line in ["help", "help build", "--help", "build --help"] {
            let error = parse(&words(line)).unwrap_err();
            assert_eq!(error.kind(), clap::error::ErrorKind::DisplayHelp, "{line}");
        }
    }

    #[test]
    fn gradle_gets_everything_unchanged() {
        let line = words("-v gradle -q --raw -Pa=1 :app:run --args='a b' --help");
        let Parsed::Own(Cmd::Gradle { args }, global) = parse(&line).unwrap() else {
            panic!();
        };
        assert_eq!(args, line[2..]);
        assert!(global.verbose && !global.raw);
    }

    #[test]
    fn steps_are_gradly_commands() {
        let step = parse_step("run server -- --name 'Sam Smith' \"\"").unwrap();
        assert_eq!(step.args, ["--name", "Sam Smith", ""]);
        assert_eq!(parse_step("build -Pa=1").unwrap().properties, ["a=1"]);
        assert!(parse_step("build -k").unwrap().keep_going);
        assert!(parse_step("build -n").is_err());
        assert!(parse_step("doctor").is_err());
        assert!(parse_step("run 'server").is_err());
        assert!(parse_step("  ").is_err());
    }
}
