//! A cargo-style command line for Gradle.

mod android;
mod cli;
mod complete;
mod config;
mod detect;
mod doctor;
mod error;
mod gradle;
mod init;
mod locate;
mod model;
mod output;
mod parts;
mod plan;
mod setup;

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use cli::{Cmd, Global, Parsed, Request};
use error::{Error, Result};
use gradle::Gradle;
use locate::{Location, locate};
use model::{Cache, Model};
use output::render::Shown;
use output::ui::{self, BOLD, BUSY, DIM, GOOD, errln, outln};
use parts::{Parts, slashes};
use plan::{Action, AndroidApp, Env, plan};

fn main() -> ExitCode {
    let words: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|word| word.to_string_lossy().into_owned())
        .collect();
    let parsed = match cli::parse(&words) {
        Ok(parsed) => parsed,
        Err(e) => e.exit(),
    };
    match start(parsed) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            if !e.silent {
                ui::error(&e.message);
                for help in &e.help {
                    ui::help(help);
                }
            }
            ExitCode::from(e.code)
        }
    }
}

fn start(parsed: Parsed) -> Result<u8> {
    let cwd = std::env::current_dir()
        .map_err(|e| Error::new(format!("could not read the current folder: {e}")))?;
    match parsed {
        // These work outside a build too.
        Parsed::Own(Cmd::Completions { shell }, _) => {
            ui::to_stdout(format_args!("{}", complete::script(shell)));
            Ok(0)
        }
        Parsed::Own(Cmd::Complete { words }, _) => {
            complete::print(&words, &cwd);
            Ok(0)
        }
        parsed => {
            let location = locate(&cwd)?;
            let cache = Cache::for_build(&location.root)?;
            let app = App {
                cwd,
                location,
                cache,
            };
            match parsed {
                Parsed::Run {
                    request,
                    watch,
                    global,
                } => app.run(&request, watch, &global),
                Parsed::Own(command, global) => app.own(command, &global),
            }
        }
    }
}

struct App {
    cwd: PathBuf,
    location: Location,
    cache: Cache,
}

impl App {
    fn gradle(&self, global: &Global) -> Gradle<'_> {
        Gradle {
            root: &self.location.root,
            cwd: &self.cwd,
            cache: &self.cache,
            properties: global.properties.iter().map(|p| format!("-P{p}")).collect(),
            env: Env::new(),
            raw: global.raw,
        }
    }

    /// Tells Gradle where the Android SDK is, if nothing else does.
    fn android_env(&self) -> Env {
        match android::sdk(&self.location.root) {
            Some(sdk) if sdk.needs_env => {
                Env::from([("ANDROID_HOME".into(), sdk.dir.display().to_string())])
            }
            _ => Env::new(),
        }
    }

    fn parts<'a>(&'a self, model: &'a Model) -> Parts<'a> {
        Parts {
            model,
            config: &self.location.config,
            cwd: &self.cwd,
        }
    }

    fn ask_gradle(&self, global: &Global) -> Result<Model> {
        let mut gradle = self.gradle(global);
        gradle.env = self.android_env();
        let model = gradle.model()?;
        self.cache.store(&self.location.root, &model)?;
        Ok(model)
    }

    /// The model, and whether it came from the cache.
    fn model(&self, global: &Global) -> Result<(Model, bool)> {
        match self.cache.fresh(&self.location.root) {
            Some(model) => Ok((model, true)),
            None => Ok((self.ask_gradle(global)?, false)),
        }
    }

    /// Does something with the model, and once more with a new one if a name
    /// was not found: the cache cannot see every kind of change.
    fn with_model<T>(
        &self,
        global: &Global,
        work: impl Fn(&Parts) -> Result<T>,
    ) -> Result<(T, Model)> {
        let (model, cached) = self.model(global)?;
        match work(&self.parts(&model)) {
            Err(e) if e.not_found && cached => {
                let model = self.ask_gradle(global)?;
                let done = work(&self.parts(&model))?;
                Ok((done, model))
            }
            done => Ok((done?, model)),
        }
    }

    fn run(&self, request: &Request, watch: bool, global: &Global) -> Result<u8> {
        gradle::wait_on_ctrl_c();
        let (actions, model) = self.with_model(global, |parts| plan(request, parts))?;
        if watch {
            check_watch(&actions)?;
        }
        let mut gradle = self.gradle(global);
        if model.uses_android() {
            gradle.env = self.android_env();
        }
        let mut first_failure = 0;
        for action in &actions {
            let code = self.act(action, watch, &gradle, &model, global)?;
            if code != 0 && (!request.keep_going || gradle::is_cancelled()) {
                return Ok(code);
            }
            if first_failure == 0 {
                first_failure = code;
            }
        }
        Ok(first_failure)
    }

    fn act(
        &self,
        action: &Action,
        watch: bool,
        gradle: &Gradle,
        model: &Model,
        global: &Global,
    ) -> Result<u8> {
        let say = |args: &[String], env: &Env| {
            if global.dry_run {
                outln!("{}", gradle.describe(args, env));
            } else if global.verbose {
                errln!("{DIM}{}{DIM:#}", gradle.describe(args, env));
            }
        };
        match action {
            Action::Gradle(call) => {
                let args = gradle.call_args(call, watch)?;
                say(&args, &call.env);
                if global.dry_run {
                    return Ok(0);
                }
                gradle.call(&args, call, self.shown(model), true)
            }
            Action::Program(program) => {
                if let Some(compile) = &program.compile {
                    let tasks = [std::slice::from_ref(compile), &program.extra].concat();
                    let call = plan::Call {
                        env: program.env.clone(),
                        ..plan::Call::new(plan::Goal::Build, tasks)
                    };
                    let args = gradle.call_args(&call, false)?;
                    say(&args, &call.env);
                    if !global.dry_run {
                        // What is typed or piped in is for the program.
                        let shown = self.shown(model);
                        let code = gradle.call(&args, &call, shown, false)?;
                        if code != 0 {
                            return Ok(code);
                        }
                    }
                }
                let args = gradle.program_args(program)?;
                say(&args, &program.env);
                if global.dry_run {
                    return Ok(0);
                }
                gradle.program(program)
            }
            Action::Android(app) => {
                let mut env = app.env.clone();
                if global.dry_run {
                    let device = app.device.as_deref().unwrap_or("DEVICE");
                    env.insert("ANDROID_SERIAL".into(), device.into());
                    let args = gradle.call_args(&install_call(app, Env::new()), false)?;
                    say(&args, &env);
                    outln!("# then opens {} on the device with adb", app.label);
                    return Ok(0);
                }
                self.run_android(app, gradle, model, env, say)
            }
        }
    }

    fn run_android(
        &self,
        app: &AndroidApp,
        gradle: &Gradle,
        model: &Model,
        mut env: Env,
        say: impl Fn(&[String], &Env),
    ) -> Result<u8> {
        let adb = android::adb(&self.location.root).ok_or_else(|| {
            Error::new("adb was not found")
                .help("install platform-tools in the Android SDK; `gradly doctor` looks for it")
        })?;
        // Before building, so a missing phone is known at once.
        let device = android::choose(android::devices(&adb)?, app.device.as_deref())?;
        env.insert("ANDROID_SERIAL".into(), device.serial.clone());

        let call = install_call(app, env);
        let args = gradle.call_args(&call, false)?;
        say(&args, &call.env);
        let code = gradle.call(&args, &call, self.shown(model), true)?;
        if code != 0 {
            return Ok(code);
        }
        let name = device.describe();
        ui::status(GOOD, "Installed", &format!("{} on {name}", app.label));

        let apk = model
            .project(&app.path)
            .and_then(|part| android::Apk::read(&part.build_dir, &app.variant))
            .ok_or_else(|| {
                Error::new(format!(
                    "could not find out the application ID of `{}`",
                    app.label
                ))
                .help("it is installed: open it on the device")
            })?;
        if android::open(&adb, &device, &apk.app_id)? {
            ui::status(GOOD, "Opened", &apk.app_id);
        } else {
            ui::status(
                DIM,
                "Note",
                &format!("{} has no screen to open", apk.app_id),
            );
        }
        Ok(0)
    }

    fn shown(&self, model: &Model) -> Vec<Shown> {
        let parts = self.parts(model);
        model
            .projects
            .iter()
            .map(|project| Shown {
                path: project.path.clone(),
                label: parts.label(project),
                build_dir: project.build_dir.clone(),
                tests: project.tests.clone(),
            })
            .collect()
    }

    fn own(&self, command: Cmd, global: &Global) -> Result<u8> {
        gradle::wait_on_ctrl_c();
        match command {
            Cmd::Parts => {
                let (model, _) = self.model(global)?;
                list_parts(&self.parts(&model));
                Ok(0)
            }
            Cmd::Tasks { part } => self.tasks(part.as_deref(), global),
            Cmd::Setup { yes } => {
                let mode = setup::Mode::new(yes, global.dry_run)?;
                let (model, _) = self.model(global)?;
                setup::run(&self.location, &self.parts(&model), mode)?;
                Ok(0)
            }
            Cmd::Init => {
                if self.location.has_config {
                    let path = self.location.config_dir.join(config::FILE_NAME);
                    return Err(Error::new(format!("{} already exists", path.display())));
                }
                let (model, _) = self.model(global)?;
                init::write(&self.location, &self.parts(&model))?;
                Ok(0)
            }
            Cmd::Doctor => self.doctor(global),
            Cmd::Log => self.log(),
            Cmd::Gradle { args } => {
                let mut gradle = self.gradle(global);
                gradle.env = self.android_env();
                if global.dry_run || global.verbose {
                    errln!("{}", gradle.describe(&args, &Env::new()));
                }
                if global.dry_run {
                    return Ok(0);
                }
                gradle.unchanged(&args, &Env::new())
            }
            // `cli::parse` turns the rest into something to run.
            _ => Err(Error::new("this command cannot be used here")
                .help("`gradly --help` shows how each one is written")),
        }
    }

    fn tasks(&self, part: Option<&str>, global: &Global) -> Result<u8> {
        let find = |parts: &Parts| match part {
            None => Ok(":tasks".to_owned()),
            Some(name) => match parts.find(name)?.as_slice() {
                [part] => Ok(part.task("tasks")),
                _ => Err(Error::new(format!("`{name}` is several parts"))
                    .help("`gradly parts` lists them")),
            },
        };
        let (task, model) = self.with_model(global, find)?;
        let mut gradle = self.gradle(global);
        if model.uses_android() {
            gradle.env = self.android_env();
        }
        let args = ["-q", "--console=plain", &task].map(String::from);
        if global.dry_run {
            outln!("{}", gradle.describe(&args, &Env::new()));
            return Ok(0);
        }
        gradle.unchanged(&args, &Env::new())
    }

    fn doctor(&self, global: &Global) -> Result<u8> {
        let mut doctor = doctor::Doctor::default();
        doctor.before(&self.location);
        match self.ask_gradle(global) {
            Ok(model) => doctor.after(&self.location, &model, &self.parts(&model)),
            Err(e) => {
                if !e.silent {
                    ui::error(&e.message);
                }
                doctor.build_is_broken();
            }
        }
        Ok(u8::from(!doctor.end()))
    }

    fn log(&self) -> Result<u8> {
        let log = std::fs::read(self.cache.log()).map_err(|_| {
            Error::new("there is no output yet")
                .help("commands with --raw, and programs while they run, are not kept")
        })?;
        // `gradly log | head` closes the pipe early, which is no problem.
        let _ = std::io::stdout().write_all(&log);
        Ok(0)
    }
}

fn install_call(app: &AndroidApp, env: Env) -> plan::Call {
    let tasks = [std::slice::from_ref(&app.install), &app.extra].concat();
    plan::Call {
        env,
        ..plan::Call::new(plan::Goal::Build, tasks)
    }
}

fn check_watch(actions: &[Action]) -> Result<()> {
    match actions {
        [Action::Gradle(_)] => Ok(()),
        [Action::Program(_) | Action::Android(_)] => Err(Error::new("`watch` cannot repeat `run`")
            .help("Gradle waits for a program to end before it looks for changes")),
        _ => Err(Error::new("`watch` cannot repeat a list of steps")
            .help("watch one of the steps instead")),
    }
}

fn list_parts(parts: &Parts) {
    let all = parts.all();
    let labels: Vec<String> = all.iter().map(|p| parts.label(p)).collect();
    let commands = &parts.config.commands;
    let width = labels
        .iter()
        .chain(commands.keys())
        .map(String::len)
        .max()
        .unwrap_or(0);
    let usual = plan::default_run(parts).map(|part| &part.path);
    for (part, label) in all.iter().zip(&labels) {
        let mut about = part.kind().describe().to_owned();
        let path = slashes(&part.path);
        if !path.is_empty() && path != *label {
            about += &format!(" {DIM}({path}){DIM:#}");
        }
        if usual == Some(&part.path) {
            about += &format!(" {DIM}(`gradly run` starts it){DIM:#}");
        }
        outln!("{GOOD}{label:width$}{GOOD:#}  {about}");
    }
    if !commands.is_empty() {
        outln!("\n{BOLD}Commands in gradly.toml{BOLD:#}");
        for (name, command) in commands {
            let about = match command {
                config::Command {
                    about: Some(about), ..
                } => about.clone(),
                config::Command { run: Some(run), .. } => {
                    format!("run {run} {}", command.args.join(" "))
                }
                config::Command { steps, tasks, .. } => {
                    let list = steps.as_ref().or(tasks.as_ref());
                    list.map(|l| l.join(", ")).unwrap_or_default()
                }
            };
            outln!("{BUSY}{name:width$}{BUSY:#}  {}", about.trim_end());
        }
    }
}
