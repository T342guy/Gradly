//! Decides which gradlew calls a command stands for. Runs nothing.

use std::collections::{BTreeMap, BTreeSet};

use crate::cli::{Request, is_changeable, parse_step};
use crate::config::Command;
use crate::detect;
use crate::error::{Error, Result, closest};
use crate::model::{Kind, Project, build_type, uncapitalize};
use crate::parts::Parts;

pub type Env = BTreeMap<String, String>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Gradle(Call),
    Program(Program),
    Android(AndroidApp),
}

impl Action {
    /// Adds arguments for Gradle to every call this makes.
    fn add(&mut self, extra: &[String]) {
        let args = match self {
            Action::Gradle(call) => &mut call.args,
            Action::Program(program) => &mut program.extra,
            Action::Android(app) => &mut app.extra,
        };
        args.extend_from_slice(extra);
    }
}

/// Gradle does something and ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    pub goal: Goal,
    pub args: Vec<String>,
    pub env: Env,
    /// A test filter for several parts, which only has to match in one.
    pub match_anywhere: bool,
}

impl Call {
    pub fn new(goal: Goal, args: Vec<String>) -> Self {
        Self {
            goal,
            args,
            env: Env::new(),
            match_anywhere: false,
        }
    }
}

/// What a call is for, as far as the output is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Goal {
    Build,
    Test,
    Check,
    Clean,
    Task,
    /// Only finding out what is in the build.
    Model,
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
    /// More arguments for Gradle itself.
    pub extra: Vec<String>,
    pub env: Env,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AndroidApp {
    pub label: String,
    pub path: String,
    pub install: String,
    /// Written as in task names: `Debug`, `FreeRelease`.
    pub variant: String,
    pub device: Option<String>,
    /// More arguments for Gradle itself.
    pub extra: Vec<String>,
    pub env: Env,
}

pub fn plan(request: &Request, parts: &Parts) -> Result<Vec<Action>> {
    Planner::new(parts).command(request)
}

/// The part that plain `gradly run` starts, if gradly.toml names one.
pub fn default_run<'a>(parts: &'a Parts<'a>) -> Option<&'a Project> {
    let name = parts.config.defaults.run.as_deref()?;
    let (part, _) = Planner::new(parts).to_run(Some(name)).ok()?;
    Some(part)
}

/// Whether a name in `[defaults]` stands for something.
pub fn check_default(command: &str, name: &str, parts: &Parts) -> Result<()> {
    let planner = Planner::new(parts);
    match command {
        "run" => planner.to_run(Some(name)).map(|_| ()),
        "test" => planner.to_test(&[name.to_owned()], false).map(|_| ()),
        _ => parts.find(name).map(|_| ()),
    }
}

struct Planner<'a> {
    parts: &'a Parts<'a>,
    /// The commands from gradly.toml being worked out, outermost first.
    inside: Vec<String>,
}

/// A part, and one of its tasks if that was named too: `server:scriptTest`.
type Target<'a> = (&'a Project, Option<String>);

impl<'a> Planner<'a> {
    fn new(parts: &'a Parts<'a>) -> Self {
        Self {
            parts,
            inside: Vec::new(),
        }
    }

    fn command(&mut self, request: &Request) -> Result<Vec<Action>> {
        let mut actions = self.command_itself(request).map_err(|e| {
            let two = self.two_commands(request);
            two.unwrap_or(e)
        })?;
        let properties = request.properties.iter().map(|p| format!("-P{p}"));
        let extra: Vec<String> = properties.collect();
        for action in &mut actions {
            action.add(&extra);
        }
        Ok(actions)
    }

    /// `gradly clean build` is what someone used to gradlew would write.
    fn two_commands(&self, request: &Request) -> Option<Error> {
        let projects = &self.parts.model.projects;
        let is_command = |word: &String| {
            let is_target = match request.name.as_str() {
                "test" => projects.iter().any(|p| is_test(p, word, false)),
                "run" => projects.iter().any(|p| p.runs.contains(word)),
                _ => false,
            };
            (is_changeable(word)
                || self.parts.config.commands.contains_key(word)
                || self.parts.model.reference(word).is_some())
                && !is_target
                && self.parts.find(word).is_err()
        };
        let second = request.parts.iter().find(|word| is_command(word))?;
        let mut line = format!("gradly {}", request.name);
        for word in &request.parts {
            line += if is_command(word) { " && gradly " } else { " " };
            line += word;
        }
        Some(
            Error::new(format!("`{second}` is a command, not a part"))
                .help(format!("gradly takes one command at a time: {line}")),
        )
    }

    fn command_itself(&mut self, request: &Request) -> Result<Vec<Action>> {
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
            let changed = request.release || request.variant.is_some();
            if !request.parts.is_empty() || !request.args.is_empty() || changed {
                return Err(Error::new(format!(
                    "`{name}` is a list of steps in gradly.toml, so it takes no arguments"
                )));
            }
            let mut actions = Vec::new();
            for step in steps {
                let mut step = parse_step(step)?;
                step.keep_going |= request.keep_going;
                actions.extend(self.command(&step)?);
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
        if request.release || request.variant.is_some() {
            return Err(Error::new(format!(
                "`{name}` is changed in gradly.toml, so --release and --variant do nothing"
            ))
            .help("make a command for that build there"));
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
        args.extend(keep_going(request));
        Ok(vec![Action::Gradle(Call {
            env: command.env.clone(),
            ..Call::new(goal_of(name), args)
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
        let selected = self.selected(request)?;
        self.check_variant(request, &selected)?;
        let usual = format!("assemble{}", build_type(request.release));
        let chosen = self.choose(request, selected, "to build", |part| {
            Ok(match self.variant(part, request)? {
                Some(variant) => vec![format!("assemble{variant}")],
                None => first(part, &[usual.as_str(), "assemble"]),
            })
        })?;
        Ok(vec![gradle(Goal::Build, request, self.shorten(&chosen))])
    }

    fn test(&self, request: &Request) -> Result<Vec<Action>> {
        let filtered = !request.args.is_empty();
        let targets = if request.parts.is_empty() {
            match self.parts.config.defaults.parts("test") {
                Some(names) => self.to_test(names, filtered)?,
                None => self.parts.all().into_iter().map(|p| (p, None)).collect(),
            }
        } else {
            self.to_test(&request.parts, filtered)?
        };
        let selected: Vec<_> = targets.iter().map(|(part, _)| *part).collect();
        self.check_variant(request, &selected)?;

        let mut chosen: Vec<(&Project, String)> = Vec::new();
        for (part, task) in targets {
            let tasks = match task {
                Some(task) => vec![task],
                None => self.test_tasks(part, request, filtered)?,
            };
            if tasks.is_empty() && !request.parts.is_empty() {
                return Err(self.nothing(part, "to test"));
            }
            chosen.extend(tasks.into_iter().map(|task| (part, task)));
        }
        if chosen.is_empty() {
            return Err(Error::new("this build has nothing to test"));
        }
        if !filtered {
            return Ok(vec![gradle(Goal::Test, request, self.shorten(&chosen))]);
        }

        let mut args = Vec::new();
        for (part, task) in &chosen {
            args.push(part.task(task));
            // Gradle wants the filter again for every task.
            for filter in &request.args {
                args.push("--tests".into());
                args.push(if filter.contains('*') {
                    filter.clone()
                } else {
                    format!("*{filter}*")
                });
            }
        }
        args.extend(keep_going(request));
        Ok(vec![Action::Gradle(Call {
            match_anywhere: chosen.len() > 1,
            ..Call::new(Goal::Test, args)
        })])
    }

    /// The tasks that test a part. Tasks that only group others take no filter.
    fn test_tasks(&self, part: &Project, request: &Request, filtered: bool) -> Result<Vec<String>> {
        if let Some(variant) = self.variant(part, request)? {
            let task = format!("test{variant}UnitTest");
            return Ok(Some(task).filter(|t| part.has(t)).into_iter().collect());
        }
        if !filtered && part.has("allTests") {
            return Ok(vec!["allTests".into()]);
        }
        let debug: Vec<String> = part
            .variants()
            .iter()
            .filter(|variant| variant.ends_with(build_type(false)))
            .map(|variant| format!("test{variant}UnitTest"))
            .filter(|task| part.has(task))
            .collect();
        if !debug.is_empty() {
            return Ok(debug);
        }
        let usual = if filtered {
            ["jvmTest", "desktopTest", "test"]
                .into_iter()
                .find(|task| part.tests.contains(*task))
        } else {
            Some("test").filter(|task| part.has(task))
        };
        Ok(match usual {
            Some(task) => vec![task.into()],
            None => part.tests.iter().cloned().collect(),
        })
    }

    /// What the names of a test command stand for. They may name tasks too.
    fn to_test(&self, names: &[String], filtered: bool) -> Result<Vec<Target<'a>>> {
        let mut targets: Vec<Target> = Vec::new();
        for name in names {
            let found = match self.parts.find(name) {
                Ok(parts) => parts.into_iter().map(|part| (part, None)).collect(),
                Err(e) => {
                    let is_test = |part: &Project, task: &str| is_test(part, task, filtered);
                    self.named_tasks(name, "test", is_test, |part| &part.tests, e)?
                }
            };
            for target in found {
                if !targets
                    .iter()
                    .any(|(p, t)| p.path == target.0.path && *t == target.1)
                {
                    targets.push(target);
                }
            }
        }
        // In the build's own order, as for the other commands.
        let projects = &self.parts.model.projects;
        targets.sort_by_key(|(part, _)| projects.iter().position(|p| p.path == part.path));
        Ok(targets)
    }

    /// Reads a name that is no part as a task: `server:scriptTest`, or only
    /// `scriptTest`. Gives the error back if it is neither.
    fn named_tasks(
        &self,
        name: &str,
        what: &str,
        fits: impl Fn(&Project, &str) -> bool,
        known: impl Fn(&Project) -> &BTreeSet<String>,
        error: Error,
    ) -> Result<Vec<Target<'a>>> {
        let projects = &self.parts.model.projects;
        let Some(at) = name.rfind([':', '/']) else {
            let with = projects.iter().filter(|p| fits(p, name));
            let found: Vec<Target> = with.map(|p| (p, Some(name.to_owned()))).collect();
            return if found.is_empty() {
                Err(error)
            } else {
                Ok(found)
            };
        };
        let (part, task) = (&name[..at], &name[at + 1..]);
        let part = if part.trim_matches(':').is_empty() {
            self.parts.model.project(":")
        } else {
            match self.parts.find(part).as_deref() {
                Ok([part]) => Some(*part),
                _ => None,
            }
        };
        let Some(part) = part.filter(|part| !part.is_group()) else {
            return Err(error);
        };
        if fits(part, task) {
            return Ok(vec![(part, Some(task.to_owned()))]);
        }
        let label = self.parts.label(part);
        let error = Error::not_found(format!("`{label}` has no {what} task called `{task}`"));
        let known: Vec<_> = known(part).iter().map(String::as_str).collect();
        Err(if known.is_empty() {
            error
        } else {
            error.help(format!("it has: {}", known.join(", ")))
        })
    }

    /// The variant to use for an Android part: the one that was asked for, or
    /// the usual one from gradly.toml.
    fn variant(&self, part: &Project, request: &Request) -> Result<Option<String>> {
        let variants = part.variants();
        let usual = self.parts.config.defaults.variant.as_ref();
        let Some(wanted) = request.variant.as_ref().or(usual) else {
            return Ok(None);
        };
        let found = match_variant(&variants, wanted, request.release);
        if let Some((variant, _)) = found {
            // `--variant freeDebug --release` cannot be both.
            let release = build_type(true);
            if request.release && !variant.ends_with(release) {
                if request.variant.is_some() {
                    return Err(Error::new(format!(
                        "`{wanted}` is not a release variant, so --release does not go with it"
                    )));
                }
                // The usual flavor, but its release build.
                let flavor = variant.strip_suffix(build_type(false));
                let other = flavor.map(|flavor| format!("{flavor}{release}"));
                return Ok(other.filter(|other| variants.contains(&other.as_str())));
            }
            return Ok(Some(variant.to_owned()));
        }
        if variants.is_empty() || request.variant.is_none() {
            return Ok(None);
        }
        Err(self.no_variant(part, wanted))
    }

    /// A library without flavors goes along with any variant, so a mistyped one
    /// has to be noticed here.
    fn check_variant(&self, request: &Request, selected: &[&Project]) -> Result<()> {
        let Some(wanted) = &request.variant else {
            return Ok(());
        };
        let android: Vec<_> = selected
            .iter()
            .filter(|part| !part.variants().is_empty())
            .collect();
        let known = android.iter().any(|part| {
            match_variant(&part.variants(), wanted, request.release).is_some_and(|(_, exact)| exact)
        });
        match android.first() {
            _ if known => Ok(()),
            Some(part) => Err(self.no_variant(part, wanted)),
            None => Err(Error::new(
                "--variant is for Android parts, and there is none here",
            )),
        }
    }

    fn no_variant(&self, part: &Project, wanted: &str) -> Error {
        let label = self.parts.label(part);
        let known: Vec<_> = part.variants().into_iter().map(uncapitalize).collect();
        Error::not_found(format!("`{label}` has no variant called `{wanted}`"))
            .help(format!("it has: {}", known.join(", ")))
    }

    fn everywhere(
        &self,
        request: &Request,
        goal: Goal,
        task: &str,
        what: &str,
    ) -> Result<Vec<Action>> {
        let selected = self.selected(request)?;
        let what = format!("to {what}");
        let chosen = self.choose(request, selected, &what, |part| Ok(first(part, &[task])))?;
        Ok(vec![gradle(goal, request, self.shorten(&chosen))])
    }

    /// The tasks for each selected part. A part without one is only a mistake
    /// if it was named.
    fn choose<'p>(
        &self,
        request: &Request,
        selected: Vec<&'p Project>,
        what: &str,
        tasks: impl Fn(&Project) -> Result<Vec<String>>,
    ) -> Result<Vec<(&'p Project, String)>> {
        let mut chosen = Vec::new();
        for part in selected {
            let tasks = tasks(part)?;
            if tasks.is_empty() && !request.parts.is_empty() {
                return Err(self.nothing(part, what));
            }
            chosen.extend(tasks.into_iter().map(|task| (part, task)));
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
    fn shorten(&self, chosen: &[(&Project, String)]) -> Vec<String> {
        let mut args: Vec<String> = Vec::new();
        for (part, task) in chosen {
            let with = chosen.iter().filter(|(_, other)| other == task).count();
            let projects = &self.parts.model.projects;
            let everywhere = projects.iter().filter(|p| p.has(task)).count();
            if with > 1 && with == everywhere {
                if !args.contains(task) {
                    args.push(task.clone());
                }
            } else {
                args.push(part.task(task));
            }
        }
        args
    }

    fn run(&self, request: &Request, fixed: &[String], env: &Env) -> Result<Vec<Action>> {
        let name = request.parts.first().map(String::as_str);
        let usual = self.parts.config.defaults.run.as_deref();
        let (part, task) = self.to_run(name.or(usual))?;
        let label = self.parts.label(part);
        let args: Vec<&String> = fixed.iter().chain(&request.args).collect();
        if part.kind() == Kind::AndroidApp && task.is_none() {
            if !args.is_empty() {
                return Err(Error::new(format!(
                    "`{label}` is an Android app, which takes no arguments"
                )));
            }
            let variant = self.to_install(part, request)?;
            return Ok(vec![Action::Android(AndroidApp {
                label,
                path: part.path.clone(),
                install: part.task(&format!("install{variant}")),
                variant,
                device: request.device.clone(),
                extra: Vec::new(),
                env: env.clone(),
            })]);
        }

        if request.release || request.variant.is_some() || request.device.is_some() {
            return Err(Error::new(format!(
                "--release, --variant and --device are for Android apps, and `{label}` is not one"
            )));
        }
        let (label, task) = match task {
            Some(task) => (format!("{label}:{task}"), task),
            None => match part.run_tasks().as_slice() {
                [task] => (label, (*task).to_owned()),
                [] => return Err(self.nothing(part, "to run")),
                several => {
                    let names: Vec<_> = several.iter().map(|t| format!("{label}:{t}")).collect();
                    return Err(Error::new(format!("`{label}` has several programs"))
                        .help(format!("choose one: {}", names.join(", "))));
                }
            },
        };
        let compile = ["classes", "jvmMainClasses", "desktopMainClasses"];
        Ok(vec![Action::Program(Program {
            label,
            compile: first(part, &compile).first().map(|t| part.task(t)),
            task: part.task(&task),
            args: if args.is_empty() {
                None
            } else {
                Some(quote_args(&args)?)
            },
            extra: Vec::new(),
            env: env.clone(),
        })])
    }

    /// The variant of an app to install. Never chooses between several.
    fn to_install(&self, part: &Project, request: &Request) -> Result<String> {
        let label = self.parts.label(part);
        self.check_variant(request, &[part])?;
        let wanted = self.variant(part, request)?;
        let build_type = build_type(request.release);
        let can_install = |variant: &str| part.has(&format!("install{variant}"));

        let variant = wanted.unwrap_or_else(|| build_type.to_owned());
        if can_install(&variant) {
            return Ok(variant);
        }
        let variants = part.variants();
        let flavored: Vec<_> = variants
            .iter()
            .filter(|v| v.ends_with(build_type) && can_install(v))
            .collect();
        match flavored.as_slice() {
            _ if variants.contains(&variant.as_str()) => {}
            [] => {}
            [only] => return Ok((**only).to_owned()),
            several => {
                let names: Vec<_> = several.iter().map(|v| uncapitalize(v)).collect();
                return Err(Error::new(format!("`{label}` has several variants"))
                    .help(format!("choose one with --variant: {}", names.join(", ")))
                    .help(format!(
                        "or set the usual one in gradly.toml: [defaults] variant = \"{}\"",
                        names[0]
                    )));
            }
        }
        let error = Error::new(format!("`{label}` has no install{variant} task"));
        Err(if variant.ends_with("Release") {
            error.help("a release build can only be installed once signing is set up for it")
        } else {
            error
        })
    }

    /// What to run: the part, and the task if that was named too.
    fn to_run(&self, name: Option<&str>) -> Result<Target<'a>> {
        let candidates = match name {
            None => self.parts.all(),
            Some(name) => match self.parts.find(name) {
                Ok(parts) => {
                    if let [part] = parts.as_slice() {
                        if !part.can_run() {
                            return Err(self.nothing(part, "to run"));
                        }
                        return Ok((*part, None));
                    }
                    parts
                }
                Err(e) => {
                    let mut found = {
                        let is_run = |part: &Project, task: &str| part.runs.contains(task);
                        self.named_tasks(name, "run", is_run, |part| &part.runs, e)?
                    };
                    if found.len() > 1 {
                        let label = |(part, _): &Target| self.parts.label(part);
                        let names: Vec<_> = found
                            .iter()
                            .map(|t| format!("{}:{name}", label(t)))
                            .collect();
                        return Err(Error::new(format!("several parts have `{name}`"))
                            .help(format!("choose one: {}", names.join(", "))));
                    }
                    return Ok(found.remove(0));
                }
            },
        };
        let can_run: Vec<_> = candidates.into_iter().filter(|p| p.can_run()).collect();
        match can_run.as_slice() {
            [part] => Ok((*part, None)),
            [] => Err(Error::new("this build has nothing to run")),
            several => {
                let names: Vec<_> = several.iter().map(|p| self.parts.label(p)).collect();
                let error = Error::new("several parts can be run")
                    .help(format!("choose one: {}", names.join(", ")));
                Err(if name.is_some() {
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
            if !project.accepts(task) {
                return Err(self.no_task(project, task));
            }
            args.push(project.task(task));
        } else {
            let Some(everywhere) = self.parts.model.reference(name) else {
                return Err(self.unknown(name));
            };
            if request.parts.is_empty() {
                args.push(everywhere);
            } else {
                for part in self.parts.find_all(&request.parts)? {
                    if !part.accepts(name) {
                        return Err(self.no_task(part, name));
                    }
                    args.push(part.task(name));
                }
            }
        }
        args.extend(request.args.iter().cloned());
        Ok(vec![gradle(Goal::Task, request, args)])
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
        if let Some(found) = detect::suggestions(self.parts)
            .into_iter()
            .find(|found| found.name == name)
        {
            return error
                .help(format!("this build has {} for that", found.does()))
                .help(format!("`gradly setup` can make `{name}` a command"));
        }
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

fn gradle(goal: Goal, request: &Request, mut args: Vec<String>) -> Action {
    args.extend(keep_going(request));
    Action::Gradle(Call::new(goal, args))
}

fn keep_going(request: &Request) -> Option<String> {
    request.keep_going.then(|| "--continue".to_owned())
}

/// Finds a variant by its name, and says if the name was exact. `free` is enough
/// for `freeDebug`. A part without flavors has only the end of the name.
fn match_variant<'v>(variants: &[&'v str], wanted: &str, release: bool) -> Option<(&'v str, bool)> {
    let wanted = wanted.to_lowercase();
    let full = format!("{wanted}{}", build_type(release).to_lowercase());
    let find = |test: &dyn Fn(&str) -> bool| {
        let mut found = variants.iter().filter(|v| test(&v.to_lowercase()));
        found.next().copied()
    };
    find(&|v| v == wanted)
        .or_else(|| find(&|v| v == full))
        .map(|variant| (variant, true))
        .or_else(|| {
            find(&|v| wanted.ends_with(v))
                .or_else(|| find(&|v| full.ends_with(v)))
                .map(|variant| (variant, false))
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

/// Whether `test` can run this task if it is named. A build may well test things
/// with a script, which Gradle does not know to be a test and cannot filter.
fn is_test(part: &Project, task: &str, filtered: bool) -> bool {
    let is_called_test = task == "test" || task.ends_with("Test") || task.ends_with("Tests");
    part.tests.contains(task) || (!filtered && is_called_test && part.has(task))
}

/// The first of these tasks that the part has, or none.
fn first(part: &Project, tasks: &[&str]) -> Vec<String> {
    let found = tasks.iter().find(|task| part.has(task));
    found.map(|task| (*task).to_owned()).into_iter().collect()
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
            &["assemble", "check", "clean", "allTests"],
        );
        shared = with_tests(shared, &["jvmTest"]);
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

    fn error_in(model: &Model, line: &str) -> Error {
        let words: Vec<_> = line.split(' ').collect();
        plan_with(model, "", &words).unwrap_err()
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
    }

    #[test]
    fn a_filter_without_a_part_looks_in_all_of_them() {
        let actions = plan_with(&mixed(), "", &["test", "--", "Pin", "a.*"]).unwrap();
        let [Action::Gradle(call)] = actions.as_slice() else {
            panic!("{actions:?}");
        };
        assert!(call.match_anywhere);
        let filter = "--tests *Pin* --tests a.*";
        assert_eq!(
            call.args.join(" "),
            [":core:test", ":server:test", ":shared:jvmTest"]
                .into_iter()
                .chain([":app:testDebugUnitTest", ":samples:demo:test"])
                .map(|task| format!("{task} {filter}"))
                .collect::<Vec<_>>()
                .join(" ")
        );
        // With one part, Gradle itself says that nothing matches.
        let one = plan_with(&mixed(), "", &["test", "core", "--", "Pin"]).unwrap();
        assert!(matches!(&one[..], [Action::Gradle(call)] if !call.match_anywhere));
    }

    #[test]
    fn a_test_task_may_be_named() {
        let mut server = with_tests(program(":server"), &["slowTest"]);
        server.tasks.insert("scriptTest".into());
        let desktop = with_tests(
            project(":ui", &["org.jetbrains.kotlin.multiplatform"], &["check"]),
            &["desktopTest"],
        );
        let build = model(vec![library(":core"), server, desktop]);
        let args = |line: &str| {
            let words: Vec<_> = line.split(' ').collect();
            match plan_with(&build, "", &words).unwrap().as_slice() {
                [Action::Gradle(call)] => call.args.join(" "),
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(args("test server"), ":server:test");
        assert_eq!(args("test server:scriptTest"), ":server:scriptTest");
        assert_eq!(
            args("test slowTest -- Pin"),
            ":server:slowTest --tests *Pin*"
        );
        assert_eq!(args("test scriptTest"), ":server:scriptTest");
        // Only a script, which knows nothing of filters.
        let filter = ["test", "server:scriptTest", "--", "Pin"];
        assert!(plan_with(&build, "", &filter).is_err());
        assert_eq!(args("test ui -- Pin"), ":ui:desktopTest --tests *Pin*");
        let error = plan_with(&build, "", &["test", "server:check"]).unwrap_err();
        assert!(error.message.contains("no test task called `check`"));
        assert_eq!(error.help, ["it has: slowTest, test"]);
    }

    #[test]
    fn a_program_may_be_named_by_its_task() {
        let tool = with_runs(library(":tool"), &["generateThings", "runFoo"]);
        let mod_ = with_runs(library(":mod"), &["runClient", "runServer"]);
        let two = with_runs(library(":two"), &["runOne", "runTwo"]);
        let build = model(vec![tool, mod_, two]);
        let run = |config: &str, line: &str| {
            let words: Vec<_> = line.split(' ').collect();
            plan_with(&build, config, &words).map(|actions| match actions.as_slice() {
                [Action::Program(program)] => (program.label.clone(), program.task.clone()),
                other => panic!("{other:?}"),
            })
        };
        let is = |label: &str, task: &str| (label.to_owned(), task.to_owned());
        assert_eq!(run("", "run tool").unwrap(), is("tool", ":tool:runFoo"));
        assert_eq!(run("", "run mod").unwrap(), is("mod", ":mod:runClient"));
        for line in ["run mod:runServer", "run runServer"] {
            let found = run("", line).unwrap();
            assert_eq!(found, is("mod:runServer", ":mod:runServer"), "{line}");
        }
        // Only if it is asked for.
        assert!(run("", "run tool:generateThings").is_ok());
        assert_eq!(
            run("", "run two").unwrap_err().help,
            ["choose one: two:runOne, two:runTwo"]
        );
        let config = "[defaults]\nrun = \"mod:runServer\"";
        assert_eq!(run(config, "run").unwrap().1, ":mod:runServer");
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
    fn product_flavors_have_a_short_form() {
        let app = "com.android.application";
        let build = model(vec![
            variants(
                ":app",
                app,
                &["FreeDebug", "FreeRelease", "PaidDebug", "PaidRelease"],
            ),
            android(":lib", "com.android.library"),
        ]);
        let plan = |config: &str, line: &str| {
            let words: Vec<_> = line.split(' ').collect();
            plan_with(&build, config, &words).map(|actions| match actions.as_slice() {
                [Action::Gradle(call)] => call.args.join(" "),
                [Action::Android(app)] => format!("{} {}", app.install, app.variant),
                other => panic!("{other:?}"),
            })
        };
        let ok = |line: &str| plan("", line).unwrap();
        // Every flavor, unless one is asked for.
        assert_eq!(ok("build app"), ":app:assembleDebug");
        assert_eq!(
            ok("build --variant freeDebug"),
            ":app:assembleFreeDebug :lib:assembleDebug"
        );
        for line in [
            "build app --variant free --release",
            "build app --variant FREERELEASE",
        ] {
            assert_eq!(ok(line), ":app:assembleFreeRelease", "{line}");
        }
        assert_eq!(
            ok("test app"),
            ":app:testFreeDebugUnitTest :app:testPaidDebugUnitTest"
        );
        assert_eq!(
            ok("test app --variant paid -- Pin"),
            ":app:testPaidDebugUnitTest --tests *Pin*"
        );
        assert_eq!(
            ok("run app --variant paid"),
            ":app:installPaidDebug PaidDebug"
        );

        let error = |line: &str| plan("", line).unwrap_err();
        assert_eq!(
            error("run app").help[0],
            "choose one with --variant: freeDebug, paidDebug"
        );
        for line in ["build --variant fre", "build app --variant nonsense"] {
            let help = "it has: freeDebug, freeRelease, paidDebug, paidRelease";
            assert_eq!(error(line).help, [help], "{line}");
        }
        assert!(
            error("build app --variant freeDebug --release")
                .message
                .contains("not a release variant")
        );
        assert!(error("run app --variant free --release").help[0].contains("signing"));

        let usual = "[defaults]\nvariant = \"freeDebug\"";
        assert_eq!(
            plan(usual, "run app").unwrap(),
            ":app:installFreeDebug FreeDebug"
        );
        assert_eq!(
            plan(usual, "build app --release").unwrap(),
            ":app:assembleFreeRelease"
        );
        assert_eq!(
            plan(usual, "run app --variant paid").unwrap(),
            ":app:installPaidDebug PaidDebug"
        );
        assert!(
            error_in(&model(vec![library(":core")]), "build --variant free")
                .message
                .contains("Android")
        );
    }

    #[test]
    fn keep_going_is_for_gradle_too() {
        assert_eq!(args("", "check -k"), "check --continue");
        assert_eq!(
            args("", "test core --keep-going -- Pin"),
            ":core:test --tests *Pin* --continue"
        );
        let config = "[commands.check]\nsteps = [\"check\", \"container\"]";
        let steps = plan_with(&mixed(), config, &["check", "-k"]).unwrap();
        for step in steps {
            assert!(matches!(step, Action::Gradle(call) if call.args[1] == "--continue"));
        }
    }

    #[test]
    fn a_step_keeps_its_properties() {
        let config =
            "[commands.ci]\nsteps = [\"build core -Pa=1\", \"run server -Pb=2\", \"check\"]";
        let steps = plan_with(&mixed(), config, &["ci"]).unwrap();
        let [
            Action::Gradle(build),
            Action::Program(run),
            Action::Gradle(check),
        ] = &steps[..]
        else {
            panic!("{steps:?}");
        };
        assert_eq!(build.args, [":core:assemble", "-Pa=1"]);
        assert_eq!(run.extra, ["-Pb=2"]);
        assert_eq!(check.args, ["check"]);
    }

    #[test]
    fn explains_that_a_command_is_no_part() {
        let error = error("", "clean build core test");
        assert_eq!(error.message, "`build` is a command, not a part");
        assert_eq!(
            error.help,
            [
                "gradly takes one command at a time: gradly clean && gradly build core && gradly test"
            ]
        );
    }

    #[test]
    fn a_tool_without_a_command_is_pointed_out() {
        let mut core = library(":core");
        core.tasks.insert("spotlessApply".into());
        let error = error_in(&model(vec![core]), "fmt");
        assert_eq!(
            error.help,
            [
                "this build has `:core:spotlessApply` for that",
                "`gradly setup` can make `fmt` a command"
            ]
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
        assert_eq!(args("", "cleanTest core"), ":core:cleanTest");
        assert_eq!(args("", "server:cleanTest"), ":server:cleanTest");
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
