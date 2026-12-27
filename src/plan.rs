//! Decides which gradlew calls a command stands for. Runs nothing.

use std::collections::BTreeMap;

use crate::cli::{Request, is_changeable, parse_step};
use crate::config::Command;
use crate::error::{Error, Result, closest};
use crate::model::{Kind, Project};
use crate::parts::Parts;

pub type Env = BTreeMap<String, String>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Gradle(Call),
    Program(Program),
    Android(AndroidApp),
}

/// Gradle does something and ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    pub goal: Goal,
    pub args: Vec<String>,
    pub env: Env,
}

/// What a call is for, as far as the output is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Goal {
    Build,
    Test,
    Check,
    Clean,
    Task,
}

/// Gradle starts a program, which gets the terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    pub label: String,
    /// Compiles the program first, so errors look the way they always do.
    pub compile: Option<String>,
    pub task: String,
    /// For Gradle's `--args`, already quoted.
    pub args: Option<String>,
    pub env: Env,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AndroidApp {
    pub label: String,
    pub path: String,
    pub install: String,
    pub release: bool,
    pub device: Option<String>,
    pub env: Env,
}

pub fn plan(request: &Request, parts: &Parts) -> Result<Vec<Action>> {
    Planner {
        parts,
        inside: Vec::new(),
    }
    .command(request)
}

struct Planner<'a> {
    parts: &'a Parts<'a>,
    /// The commands from gradly.toml being worked out, outermost first.
    inside: Vec<String>,
}

impl Planner<'_> {
    fn command(&mut self, request: &Request) -> Result<Vec<Action>> {
        let name = request.name.as_str();
        let changed = self.parts.config.commands.get(name);
        // A changed `check` may use the built-in `check` as one of its steps.
        let inside_itself = self.inside.iter().any(|outer| outer == name);
        if let Some(command) = changed {
            if !inside_itself {
                self.inside.push(name.to_owned());
                let actions = self.configured(name, command, request);
                self.inside.pop();
                return actions;
            }
            if !is_changeable(name) {
                return Err(Error::new(format!(
                    "[commands.{name}] in gradly.toml ends up running itself"
                )));
            }
        }
        match name {
            "build" => self.build(request),
            "test" => self.test(request),
            "check" => self.everywhere(request, Goal::Check, "check", "check"),
            "clean" => self.everywhere(request, Goal::Clean, "clean", "clean"),
            "run" => self.run(request, &[], &Env::new()),
            _ => self.gradle_task(request),
        }
    }

    fn configured(
        &mut self,
        name: &str,
        command: &Command,
        request: &Request,
    ) -> Result<Vec<Action>> {
        if let Some(steps) = &command.steps {
            if !request.parts.is_empty() || !request.args.is_empty() || request.release {
                return Err(Error::new(format!(
                    "`{name}` is a list of steps in gradly.toml, so it takes no arguments"
                )));
            }
            let mut actions = Vec::new();
            for step in steps {
                actions.extend(self.command(&parse_step(step)?)?);
            }
            return Ok(actions);
        }
        if let Some(part) = &command.run {
            // `gradly admin-link` has its part already, so what is written
            // after it can only be meant for the program.
            if !request.parts.is_empty() {
                return Err(Error::new(format!(
                    "`{name}` always runs `{part}`, so it takes no part"
                ))
                .help(format!(
                    "arguments for the program go after `--`: gradly {name} -- {}",
                    request.parts.join(" ")
                )));
            }
            let request = Request {
                parts: vec![part.clone()],
                ..request.clone()
            };
            return self.run(&request, &command.args, &command.env);
        }
        self.configured_tasks(name, command, request)
    }

    fn configured_tasks(
        &self,
        name: &str,
        command: &Command,
        request: &Request,
    ) -> Result<Vec<Action>> {
        let entries = command.tasks.as_deref().unwrap_or_default();
        if request.release {
            return Err(Error::new(format!(
                "`{name}` is changed in gradly.toml, so --release does nothing"
            ))
            .help("make a command for the release build there"));
        }
        let per_part = entries.iter().any(|entry| entry.contains("{part}"));
        if !per_part && !request.parts.is_empty() {
            return Err(Error::new(format!(
                "`{name}` does the same for every part, so it takes no part"
            ))
            .help(format!(
                "use {{part}} in [commands.{name}] in gradly.toml to change that"
            )));
        }
        let named = !request.parts.is_empty();
        let selected = if per_part {
            self.selected(request)?
        } else {
            Vec::new()
        };

        let mut args = Vec::new();
        for entry in entries {
            let Some(task) = entry.strip_prefix("{part}:") else {
                if entry.contains("{part}") {
                    return Err(Error::new(format!(
                        "`{entry}` in [commands.{name}] must be like {{part}}:task"
                    )));
                }
                args.push(entry.clone());
                continue;
            };
            let with: Vec<_> = selected.iter().filter(|p| p.has(task)).collect();
            if named && let Some(without) = selected.iter().find(|p| !p.has(task)) {
                return Err(self.no_task(without, task));
            }
            if with.is_empty() {
                return Err(Error::not_found(format!(
                    "no part has a task called `{task}`"
                )));
            }
            args.extend(with.iter().map(|p| p.task(task)));
        }
        args.extend(command.args.iter().cloned());
        args.extend(request.args.iter().cloned());
        Ok(vec![Action::Gradle(Call {
            goal: goal_of(name),
            args,
            env: command.env.clone(),
        })])
    }

    /// The named parts, or the default ones, or all.
    fn selected(&self, request: &Request) -> Result<Vec<&Project>> {
        if !request.parts.is_empty() {
            return self.parts.find_all(&request.parts);
        }
        match self.parts.config.defaults.parts(&request.name) {
            Some(names) => self.parts.find_all(names),
            None => Ok(self.parts.all()),
        }
    }

    fn build(&self, request: &Request) -> Result<Vec<Action>> {
        let tasks: &[&str] = if request.release {
            &["assembleRelease", "assemble"]
        } else {
            &["assembleDebug", "assemble"]
        };
        let chosen = self.choose(request, "to build", |part| first(part, tasks))?;
        Ok(vec![gradle(Goal::Build, self.shorten(&chosen))])
    }

    fn test(&self, request: &Request) -> Result<Vec<Action>> {
        if request.args.is_empty() {
            let chosen = self.choose(request, "to test", |part| {
                first(part, &["allTests", "testDebugUnitTest", "test"])
            })?;
            return Ok(vec![gradle(Goal::Test, self.shorten(&chosen))]);
        }
        let selected = self.selected(request)?;
        let [part] = selected.as_slice() else {
            return Err(
                Error::new("a test filter needs exactly one part").help(format!(
                    "for example: gradly test {} -- {}",
                    selected
                        .first()
                        .map_or("PART".into(), |p| self.parts.label(p)),
                    request.args.join(" ")
                )),
            );
        };
        // `allTests` only groups other tasks, and takes no filter.
        let task = first(part, &["jvmTest", "testDebugUnitTest", "test"])
            .ok_or_else(|| self.nothing(part, "to test"))?;
        let mut args = vec![part.task(task)];
        for filter in &request.args {
            args.push("--tests".into());
            args.push(if filter.contains('*') {
                filter.clone()
            } else {
                format!("*{filter}*")
            });
        }
        Ok(vec![gradle(Goal::Test, args)])
    }

    fn everywhere(
        &self,
        request: &Request,
        goal: Goal,
        task: &'static str,
        what: &str,
    ) -> Result<Vec<Action>> {
        let chosen = self.choose(request, &format!("to {what}"), |part| first(part, &[task]))?;
        Ok(vec![gradle(goal, self.shorten(&chosen))])
    }

    /// The task for each selected part. A part without one is only a mistake
    /// if it was named.
    fn choose(
        &self,
        request: &Request,
        what: &str,
        task: impl Fn(&Project) -> Option<&'static str>,
    ) -> Result<Vec<(&Project, &'static str)>> {
        let mut chosen = Vec::new();
        for part in self.selected(request)? {
            match task(part) {
                Some(task) => chosen.push((part, task)),
                None if request.parts.is_empty() => {}
                None => return Err(self.nothing(part, what)),
            }
        }
        if chosen.is_empty() {
            return Err(Error::new(format!("this build has nothing {what}")));
        }
        Ok(chosen)
    }

    fn nothing(&self, part: &Project, what: &str) -> Error {
        Error::new(format!("`{}` has nothing {what}", self.parts.label(part)))
    }

    /// `check` instead of `:a:check :b:check`, when that means the same:
    /// Gradle runs a bare name in every project that has it.
    fn shorten(&self, chosen: &[(&Project, &'static str)]) -> Vec<String> {
        let mut args: Vec<String> = Vec::new();
        for (part, task) in chosen {
            let with = chosen.iter().filter(|(_, other)| other == task).count();
            let projects = &self.parts.model.projects;
            let everywhere = projects.iter().filter(|p| p.has(task)).count();
            if with > 1 && with == everywhere {
                if !args.iter().any(|arg| arg == task) {
                    args.push((*task).to_owned());
                }
            } else {
                args.push(part.task(task));
            }
        }
        args
    }

    fn run(&self, request: &Request, fixed: &[String], env: &Env) -> Result<Vec<Action>> {
        let part = self.to_run(request)?;
        let label = self.parts.label(part);
        let args: Vec<&String> = fixed.iter().chain(&request.args).collect();
        if part.kind() == Kind::AndroidApp {
            if !args.is_empty() {
                return Err(Error::new(format!(
                    "`{label}` is an Android app, which takes no arguments"
                )));
            }
            let install = if request.release {
                "installRelease"
            } else {
                "installDebug"
            };
            if !part.has(install) {
                let error = Error::new(format!("`{label}` has no {install} task"));
                return Err(if request.release {
                    error
                        .help("a release build can only be installed once signing is set up for it")
                } else {
                    error
                });
            }
            return Ok(vec![Action::Android(AndroidApp {
                label,
                path: part.path.clone(),
                install: part.task(install),
                release: request.release,
                device: request.device.clone(),
                env: env.clone(),
            })]);
        }

        if request.release || request.device.is_some() {
            return Err(Error::new(format!(
                "--release and --device are for Android apps, and `{label}` is not one"
            )));
        }
        let task = part
            .run_task()
            .ok_or_else(|| self.nothing(part, "to run"))?;
        Ok(vec![Action::Program(Program {
            label,
            compile: first(part, &["classes", "jvmMainClasses"]).map(|t| part.task(t)),
            task: part.task(task),
            args: if args.is_empty() {
                None
            } else {
                Some(quote_args(&args)?)
            },
            env: env.clone(),
        })])
    }

    fn to_run(&self, request: &Request) -> Result<&Project> {
        let name = request
            .parts
            .first()
            .or(self.parts.config.defaults.run.as_ref());
        let (candidates, named) = match name {
            Some(name) => (self.parts.find(name)?, true),
            None => (self.parts.all(), false),
        };
        if let ([part], true) = (candidates.as_slice(), named) {
            if !part.can_run() {
                return Err(self.nothing(part, "to run"));
            }
            return Ok(part);
        }
        let can_run: Vec<_> = candidates.into_iter().filter(|p| p.can_run()).collect();
        match can_run.as_slice() {
            [part] => Ok(part),
            [] => Err(Error::new("this build has nothing to run")),
            several => {
                let names: Vec<_> = several.iter().map(|p| self.parts.label(p)).collect();
                let error = Error::new("several parts can be run")
                    .help(format!("choose one: {}", names.join(", ")));
                Err(if named {
                    error
                } else {
                    error.help(format!(
                        "or set the usual one in gradly.toml: [defaults] run = \"{}\"",
                        names[0]
                    ))
                })
            }
        }
    }

    /// Any task by its own name: `container`, `:server:container`.
    fn gradle_task(&self, request: &Request) -> Result<Vec<Action>> {
        let name = request.name.as_str();
        if request.release {
            return Err(Error::new("--release is only for `build` and `run`"));
        }
        let mut args = Vec::new();
        if let Some((project, task)) = name.replace('/', ":").rsplit_once(':') {
            if !request.parts.is_empty() {
                return Err(Error::new(format!("`{name}` already names its part")));
            }
            let project = match project.trim_matches(':') {
                "" => self
                    .parts
                    .model
                    .project(":")
                    .ok_or_else(|| Error::new("this build has no root project"))?,
                named => match self.parts.find(named)?.as_slice() {
                    [project] => project,
                    _ => return Err(self.unknown(name)),
                },
            };
            if !project.has(task) {
                return Err(self.no_task(project, task));
            }
            args.push(project.task(task));
        } else {
            let with: Vec<_> = self
                .parts
                .model
                .projects
                .iter()
                .filter(|p| p.has(name))
                .collect();
            if with.is_empty() {
                return Err(self.unknown(name));
            }
            if request.parts.is_empty() {
                args.push(match with.as_slice() {
                    [only] => only.task(name),
                    _ => name.to_owned(),
                });
            } else {
                for part in self.parts.find_all(&request.parts)? {
                    if !part.has(name) {
                        return Err(self.no_task(part, name));
                    }
                    args.push(part.task(name));
                }
            }
        }
        args.extend(request.args.iter().cloned());
        Ok(vec![gradle(Goal::Task, args)])
    }

    fn no_task(&self, part: &Project, task: &str) -> Error {
        let label = self.parts.label(part);
        let error = Error::not_found(format!("`{label}` has no task called `{task}`"));
        match closest(task, part.tasks.iter().map(String::as_str)) {
            Some(close) => error.did_you_mean(close),
            None => error.help(format!("`gradly tasks {label}` lists them")),
        }
    }

    fn unknown(&self, name: &str) -> Error {
        let error = Error::not_found(format!(
            "there is no command or Gradle task called `{name}`"
        ));
        // Commands first: a build has hundreds of tasks, and one of them is
        // always a little like what was typed.
        let commands = self.parts.config.commands.keys().map(String::as_str);
        let own = crate::config::CHANGEABLE
            .into_iter()
            .chain(crate::config::RESERVED)
            .filter(|own| !own.starts_with('_'));
        let tasks = self.parts.model.projects.iter().flat_map(|p| &p.tasks);
        match closest(name, commands.chain(own))
            .or_else(|| closest(name, tasks.map(String::as_str)))
        {
            Some(close) => error.did_you_mean(close),
            None => error.help("`gradly --help` lists the commands, `gradly tasks` the tasks"),
        }
    }
}

fn gradle(goal: Goal, args: Vec<String>) -> Action {
    Action::Gradle(Call {
        goal,
        args,
        env: Env::new(),
    })
}

fn goal_of(command: &str) -> Goal {
    match command {
        "build" => Goal::Build,
        "test" => Goal::Test,
        "check" => Goal::Check,
        "clean" => Goal::Clean,
        _ => Goal::Task,
    }
}

fn first(part: &Project, tasks: &[&'static str]) -> Option<&'static str> {
    tasks.iter().copied().find(|task| part.has(task))
}

/// Quotes arguments the way Gradle's `--args` reads them: both kinds of quotes
/// work, may touch, and have no escapes.
fn quote_args(args: &[&String]) -> Result<String> {
    let mut quoted = Vec::new();
    for arg in args {
        if arg.is_empty() {
            return Err(Error::new(
                "Gradle cannot pass an empty argument to a program",
            ));
        }
        let plain = !arg.contains(['"', '\'']) && !arg.contains(char::is_whitespace);
        quoted.push(if plain {
            (*arg).clone()
        } else if !arg.contains('"') {
            format!("\"{arg}\"")
        } else {
            let pieces: Vec<_> = arg
                .split('"')
                .map(|piece| {
                    if piece.is_empty() {
                        String::new()
                    } else {
                        format!("\"{piece}\"")
                    }
                })
                .collect();
            pieces.join("'\"'")
        });
    }
    Ok(quoted.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{Parsed, parse};
    use crate::config::Config;
    use crate::model::testing::*;
    use crate::model::{Model, Project};
    use std::path::Path;

    /// Shaped like the author's own projects.
    fn mixed() -> Model {
        let mut server = program(":server");
        server.tasks.insert("container".into());
        let mut shared = project(
            ":shared",
            &["org.jetbrains.kotlin.multiplatform"],
            &["assemble", "check", "clean", "allTests", "jvmTest"],
        );
        shared.tasks.insert("publish".into());
        let mut core = library(":core");
        core.tasks.insert("publish".into());
        model(vec![
            project(":", &[], &["help", "wrapper"]),
            core,
            server,
            shared,
            android(":app", "com.android.application"),
            project(":samples", &[], &["help"]),
            program(":samples:demo"),
        ])
    }

    fn plan_with(model: &Model, config: &str, line: &[&str]) -> Result<Vec<Action>> {
        let config = Config::parse(config).unwrap();
        let words: Vec<String> = line.iter().map(|w| (*w).to_owned()).collect();
        let Parsed::Run { request, .. } = parse(&words).unwrap() else {
            panic!("not something to run");
        };
        plan(
            &request,
            &Parts {
                model,
                config: &config,
                cwd: Path::new("/work"),
            },
        )
    }

    /// The gradlew arguments of a command that is one call.
    fn args(config: &str, line: &str) -> String {
        let words: Vec<_> = line.split(' ').collect();
        match plan_with(&mixed(), config, &words).unwrap().as_slice() {
            [Action::Gradle(call)] => call.args.join(" "),
            other => panic!("{other:?}"),
        }
    }

    fn error(config: &str, line: &str) -> Error {
        let words: Vec<_> = line.split(' ').collect();
        plan_with(&mixed(), config, &words).unwrap_err()
    }

    fn program_of(config: &str, line: &[&str]) -> Program {
        match plan_with(&mixed(), config, line).unwrap().as_slice() {
            [Action::Program(program)] => program.clone(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn build_only_builds() {
        assert_eq!(
            args("", "build core server"),
            ":core:assemble :server:assemble"
        );
        assert_eq!(args("", "build app"), ":app:assembleDebug");
        assert_eq!(args("", "build app --release"), ":app:assembleRelease");
        assert_eq!(args("", "build core --release"), ":core:assemble");
        // Not a bare `assemble`: that would build the app's release too.
        assert_eq!(
            args("", "build"),
            ":core:assemble :server:assemble :shared:assemble :app:assembleDebug \
             :samples:demo:assemble"
        );
    }

    #[test]
    fn a_task_every_part_has_is_named_once() {
        assert_eq!(args("", "check"), "check");
        assert_eq!(args("", "clean"), "clean");
        assert_eq!(args("", "check core"), ":core:check");
    }

    #[test]
    fn test_uses_the_task_for_the_kind_of_part() {
        assert_eq!(
            args("", "test core shared app"),
            ":core:test :shared:allTests :app:testDebugUnitTest"
        );
        assert_eq!(args("", "test core -- Pin"), ":core:test --tests *Pin*");
        assert_eq!(
            args("", "test shared -- a.B.* Pin"),
            ":shared:jvmTest --tests a.B.* --tests *Pin*"
        );
        assert!(
            error("", "test -- Pin")
                .message
                .contains("exactly one part")
        );
    }

    #[test]
    fn a_program_gets_its_arguments() {
        let run = program_of(
            "",
            &["run", "server", "--", "http://localhost:8080", "Sam S"],
        );
        assert_eq!(run.compile.as_deref(), Some(":server:classes"));
        assert_eq!(run.task, ":server:run");
        assert_eq!(run.args.as_deref(), Some("http://localhost:8080 \"Sam S\""));
        assert_eq!(program_of("", &["run", "demo"]).args, None);
    }

    #[test]
    fn run_does_not_choose_for_you() {
        assert_eq!(error("", "run").help[0], "choose one: server, app, demo");
        assert_eq!(
            program_of("[defaults]\nrun = \"demo\"", &["run"]).task,
            ":samples:demo:run"
        );
        assert!(error("", "run core").message.contains("nothing to run"));
        let one = model(vec![library(":core"), program(":server")]);
        assert!(plan_with(&one, "", &["run"]).is_ok());
    }

    #[test]
    fn an_android_app_is_installed() {
        let actions =
            plan_with(&mixed(), "", &["run", "app", "--device", "emulator-5554"]).unwrap();
        let [Action::Android(app)] = actions.as_slice() else {
            panic!("{actions:?}");
        };
        assert_eq!(app.install, ":app:installDebug");
        assert_eq!(app.device.as_deref(), Some("emulator-5554"));
        assert!(error("", "run app --release").help[0].contains("signing"));
        assert!(error("", "run app -- x").message.contains("no arguments"));
        assert!(
            error("", "run server --release")
                .message
                .contains("Android")
        );
    }

    #[test]
    fn a_minecraft_mod_runs_its_client() {
        let one = model(vec![project(
            ":",
            &["java"],
            &["assemble", "classes", "test", "runClient", "runServer"],
        )]);
        let actions = plan_with(&one, "", &["run"]).unwrap();
        let [Action::Program(run)] = actions.as_slice() else {
            panic!("{actions:?}");
        };
        assert_eq!(run.task, ":runClient");
    }

    #[test]
    fn any_gradle_task_is_a_command() {
        assert_eq!(args("", "container"), ":server:container");
        assert_eq!(args("", "server:container"), ":server:container");
        assert_eq!(args("", "publish"), "publish");
        assert_eq!(args("", "publish core"), ":core:publish");
        assert_eq!(
            args("", "container server -- --info"),
            ":server:container --info"
        );
        assert_eq!(args("", ":wrapper"), ":wrapper");
        assert_eq!(error("", "contianer").help, ["did you mean `container`?"]);
        assert_eq!(error("", "biuld").help, ["did you mean `build`?"]);
        assert!(
            error("", "container core")
                .message
                .contains("no task called")
        );
    }

    #[test]
    fn a_command_can_be_changed_or_added() {
        let config = r#"
            [commands.build]
            tasks = ["{part}:check"]
            [commands.image]
            tasks = [":server:container", "-x", "test"]
            [commands.ci]
            steps = ["check", "image", "build core"]
        "#;
        assert_eq!(
            args(config, "build core server"),
            ":core:check :server:check"
        );
        assert_eq!(args(config, "image"), ":server:container -x test");
        assert!(
            error(config, "image core")
                .message
                .contains("takes no part")
        );
        let steps = plan_with(&mixed(), config, &["ci"]).unwrap();
        assert_eq!(steps.len(), 3);
    }

    #[test]
    fn a_program_command_has_fixed_arguments() {
        let config = "[commands.admin-link]\nrun = \"server\"\nargs = [\"admin-link\"]\n\
                      env = { A = \"1\" }";
        let run = program_of(config, &["admin-link", "--", "--json"]);
        assert_eq!(run.args.as_deref(), Some("admin-link --json"));
        assert_eq!(run.env["A"], "1");
        assert!(error(config, "admin-link extra").help[0].contains("-- extra"));
    }

    #[test]
    fn a_changed_command_may_use_the_built_in_one() {
        let config = "[commands.check]\nsteps = [\"check\", \"container\"]";
        assert_eq!(plan_with(&mixed(), config, &["check"]).unwrap().len(), 2);
        let config = "[commands.x]\nsteps = [\"y\"]\n[commands.y]\nsteps = [\"x\"]";
        assert!(error(config, "x").message.contains("running itself"));
    }

    #[test]
    fn default_parts_are_used_when_none_is_named() {
        let config = "[defaults]\nbuild = [\"app\"]";
        assert_eq!(args(config, "build"), ":app:assembleDebug");
        assert_eq!(args(config, "build core"), ":core:assemble");
    }

    /// Gradle's own reading of `--args` (ArgumentsSplitter).
    fn gradle_split(text: &str) -> Vec<String> {
        let mut args = Vec::new();
        let mut word = String::new();
        let mut quote = None;
        for c in text.chars() {
            match quote {
                Some(q) if c == q => quote = None,
                Some(_) => word.push(c),
                None if c.is_whitespace() => {
                    if !word.is_empty() {
                        args.push(std::mem::take(&mut word));
                    }
                }
                None if c == '"' || c == '\'' => quote = Some(c),
                None => word.push(c),
            }
        }
        if !word.is_empty() {
            args.push(word);
        }
        args
    }

    #[test]
    fn quoted_arguments_arrive_unchanged() {
        let args: Vec<String> = [
            "plain",
            "two words",
            "it's",
            "say \"hi\"",
            "\"",
            "'",
            "\"'\"",
            "a\"b'c d",
            "back\\slash",
            "$HOME",
            "\"\"",
            " ",
            "tab\there",
        ]
        .map(String::from)
        .to_vec();
        let refs: Vec<_> = args.iter().collect();
        assert_eq!(gradle_split(&quote_args(&refs).unwrap()), args);
        assert!(quote_args(&[&String::new()]).is_err());
    }

    #[test]
    fn a_named_part_without_the_task_is_an_error() {
        let one = model(vec![library(":core"), project(":docs", &[], &["clean"])]);
        assert!(plan_with(&one, "", &["build"]).is_ok());
        assert!(plan_with(&one, "", &["build", "docs"]).is_err());
        let _: &Project = &one.projects[0];
    }
}
