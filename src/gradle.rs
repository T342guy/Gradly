//! Starts gradlew, and shows what it does.

use std::ffi::OsString;
use std::fs::File;
use std::io::{BufRead, BufReader, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use crate::error::{Error, Result};
use crate::locate::{wrapper_dir, wrapper_name};
use crate::model::{Cache, FILTER_SCRIPT, MODEL_SCRIPT, Model, RUN_SCRIPT};
use crate::output::render::{Renderer, Shown};
use crate::output::ui::{self, BAD, BUSY, DIM, errln};
use crate::plan::{Call, Env, Goal, Program};

/// 128 + SIGINT, as shells report it.
pub const EXIT_CANCELLED: u8 = 130;

static CANCELLED: AtomicBool = AtomicBool::new(false);
static ASKING: AtomicBool = AtomicBool::new(false);

/// Ctrl-C reaches Gradle too, which stops the build. gradly waits for that
/// instead of leaving first.
pub fn wait_on_ctrl_c() {
    let _ = ctrlc::set_handler(|| {
        if ASKING.load(Ordering::Relaxed) {
            errln!();
            std::process::exit(EXIT_CANCELLED.into());
        }
        CANCELLED.store(true, Ordering::Relaxed);
    });
}

/// From here on Ctrl-C leaves at once: gradly itself is waiting for an answer,
/// and there is no Gradle to wait for.
pub fn leave_on_ctrl_c() {
    ASKING.store(true, Ordering::Relaxed);
}

pub fn is_cancelled() -> bool {
    CANCELLED.load(Ordering::Relaxed)
}

pub struct Gradle<'a> {
    pub root: &'a Path,
    pub cwd: &'a Path,
    pub cache: &'a Cache,
    /// Added to every call: properties, and the Android SDK if it is not set.
    pub properties: Vec<String>,
    pub env: Env,
    pub raw: bool,
}

impl Gradle<'_> {
    /// The wrapper, or an installed Gradle for a build without one.
    fn command(&self, args: &[String], env: &Env) -> Result<Command> {
        let mut command = match wrapper_dir(self.root).map(|dir| dir.join(wrapper_name())) {
            None => Command::new("gradle"),
            Some(wrapper) if is_executable(&wrapper) => Command::new(wrapper),
            Some(wrapper) => {
                let mut shell = Command::new("sh");
                shell.arg(wrapper);
                shell
            }
        };
        command
            .args(args)
            .args(&self.properties)
            .envs(&self.env)
            .envs(env)
            .current_dir(self.root);
        Ok(command)
    }

    fn cannot_start(&self, error: &std::io::Error) -> Error {
        if wrapper_dir(self.root).is_some() {
            Error::new(format!("could not start gradlew: {error}"))
        } else {
            Error::new("this build has no gradlew, and `gradle` could not be started")
                .help("run `gradle wrapper` once, with an installed Gradle, to add gradlew")
        }
    }

    /// The exact call, to copy into a terminal.
    pub fn describe(&self, args: &[String], env: &Env) -> String {
        let mut line = String::new();
        for (name, value) in self.env.iter().chain(env) {
            line += &format!("{name}={} ", quote(value));
        }
        line += &match wrapper_dir(self.root) {
            None => "gradle".to_owned(),
            Some(dir) if dir == self.root => "./gradlew".to_owned(),
            Some(dir) => {
                let up = self.root.strip_prefix(dir).unwrap_or(self.root);
                "../".repeat(up.components().count()) + "gradlew"
            }
        };
        for arg in args.iter().chain(&self.properties) {
            line += " ";
            line += &quote(arg);
        }
        if self.root == self.cwd {
            return line;
        }
        let root = ui::short(self.root, self.cwd);
        format!("(cd {} && {line})", quote(&root))
    }

    pub fn call_args(&self, call: &Call, watch: bool) -> Result<Vec<String>> {
        let mut args = Vec::new();
        if !self.raw {
            args.push("--console=plain".to_owned());
        }
        if watch {
            args.push("--continuous".to_owned());
        }
        if call.match_anywhere {
            let script = self.cache.script("filter.init.gradle", FILTER_SCRIPT)?;
            args.extend(["-I".to_owned(), script.display().to_string()]);
        }
        args.extend(call.args.iter().cloned());
        Ok(args)
    }

    pub fn program_args(&self, program: &Program) -> Result<Vec<String>> {
        let script = self.cache.script("run.init.gradle", RUN_SCRIPT)?;
        let mut args = Vec::new();
        if !self.raw {
            args.extend(["-q".to_owned(), "--console=plain".to_owned()]);
        }
        args.extend(["-I".to_owned(), script.display().to_string()]);
        args.push(program.task.clone());
        if let Some(quoted) = &program.args {
            args.push(format!("--args={quoted}"));
        }
        args.extend(program.extra.iter().cloned());
        Ok(args)
    }

    /// Runs a call to its end and shows it. Gives Gradle's exit code.
    pub fn call(&self, args: &[String], call: &Call, parts: Vec<Shown>, input: bool) -> Result<u8> {
        if self.raw {
            return self.unchanged(args, &call.env);
        }
        self.cache.create()?;
        // Not worth stopping a build for.
        let mut log = File::create(self.cache.log()).ok();

        let mut command = self.command(args, &call.env)?;
        if !input {
            command.stdin(Stdio::null());
        }
        let mut renderer = Renderer::new(parts, self.cwd.to_owned(), call.goal, is_live())
            .must_match(call.match_anywhere);
        let status = self.stream(command, |line| match line {
            Some(line) => {
                if let Some(log) = &mut log {
                    let _ = log.write_all(line);
                }
                let line = String::from_utf8_lossy(line);
                renderer.line(line.trim_end_matches(['\n', '\r']));
            }
            None => renderer.tick(),
        })?;
        renderer.clear();
        if is_cancelled() {
            ui::status(BAD, "Cancelled", "");
            return Ok(EXIT_CANCELLED);
        }
        let fine = renderer.finish(status.success());
        if !status.success() {
            log_hint();
        }
        Ok(match exit_code(status) {
            0 if !fine => 1,
            code => code,
        })
    }

    /// Runs a command to its end and hands over each line as it comes, or nothing
    /// when there was none for a moment.
    fn stream(
        &self,
        mut command: Command,
        mut each: impl FnMut(Option<&[u8]>),
    ) -> Result<ExitStatus> {
        // One pipe for both, so errors stay with the task they belong to.
        let (reader, writer) = std::io::pipe().map_err(|e| self.cannot_start(&e))?;
        command
            .stdout(writer.try_clone().map_err(|e| self.cannot_start(&e))?)
            .stderr(writer);
        let mut child = command.spawn().map_err(|e| self.cannot_start(&e))?;
        // It holds the writing ends, which must close for the reader to end.
        drop(command);

        let (send, lines) = mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(reader);
            loop {
                let mut line = Vec::new();
                match reader.read_until(b'\n', &mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) if send.send(line).is_err() => break,
                    Ok(_) => {}
                }
            }
        });

        loop {
            match lines.recv_timeout(Duration::from_millis(100)) {
                Ok(line) => each(Some(&line)),
                Err(RecvTimeoutError::Timeout) => each(None),
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        child.wait().map_err(|e| self.cannot_start(&e))
    }

    /// Gradle's own output, with nothing in between.
    pub fn unchanged(&self, args: &[String], env: &Env) -> Result<u8> {
        let status = self
            .command(args, env)?
            .status()
            .map_err(|e| self.cannot_start(&e))?;
        Ok(exit_code(status))
    }

    /// Starts a program and gives it the terminal. Gives the program's own
    /// exit code, which Gradle would only mention in a long message.
    pub fn program(&self, program: &Program) -> Result<u8> {
        let args = self.program_args(program)?;
        if self.raw {
            return self.unchanged(&args, &program.env);
        }
        ui::status(BUSY, "Running", &program.label);
        let mut child = self
            .command(&args, &program.env)?
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| self.cannot_start(&e))?;
        let stderr = child.stderr.take().expect("it is piped");
        let failure = forward(stderr, &mut std::io::stderr());
        let status = child.wait().map_err(|e| self.cannot_start(&e))?;
        if is_cancelled() {
            errln!();
            return Ok(EXIT_CANCELLED);
        }
        if let Some(code) = program_exit_code(&failure) {
            ui::error(&format!("{} ended with exit code {code}", program.label));
            return Ok(u8::try_from(code).unwrap_or(1));
        }
        // Gradle itself failed, so what it said matters.
        ui::to_stderr(format_args!("{failure}"));
        Ok(exit_code(status))
    }

    /// Asks Gradle what is in the build.
    pub fn model(&self) -> Result<Model> {
        self.cache.create()?;
        let script = self.cache.script("model.init.gradle", MODEL_SCRIPT)?;
        let out = script.with_file_name(format!("model.{}.out", std::process::id()));
        // Not `-q`: Gradle would not even say that it has to be downloaded.
        let args = [
            "--console=plain",
            // The script needs the build to be worked out again, every time.
            "--no-configuration-cache",
            "--no-configure-on-demand",
            "-I",
            &script.display().to_string(),
            "help",
        ]
        .map(String::from);
        let env = Env::from([("GRADLY_MODEL_OUT".into(), out.display().to_string())]);

        let name = self.root.file_name().unwrap_or_default().to_string_lossy();
        ui::status(BUSY, "Reading", &format!("the parts of {name}"));
        let mut command = self.command(&args, &env)?;
        command.stdin(Stdio::null());
        let mut renderer = Renderer::new(Vec::new(), self.cwd.to_owned(), Goal::Model, is_live());
        let mut text = Vec::new();
        let status = self.stream(command, |line| match line {
            Some(line) => {
                text.extend_from_slice(line);
                renderer.progress(String::from_utf8_lossy(line).trim_end());
            }
            None => renderer.tick(),
        })?;
        renderer.clear();
        let json = std::fs::read(&out);
        let _ = std::fs::remove_file(&out);
        if is_cancelled() {
            return Err(Error::silent(EXIT_CANCELLED));
        }
        if !status.success() {
            // The build is broken, and would be for any command.
            let _ = std::fs::write(self.cache.log(), &text);
            for line in String::from_utf8_lossy(&text).lines() {
                renderer.line(line);
            }
            renderer.finish(false);
            log_hint();
            return Err(Error::silent(exit_code(status)));
        }
        let json = json.map_err(|_| Error::new("Gradle did not say what is in this build"))?;
        serde_json::from_slice(&json).map_err(|e| {
            Error::new(format!(
                "could not read what Gradle says is in this build: {e}"
            ))
        })
    }
}

fn log_hint() {
    errln!("  {DIM}`gradly log` shows Gradle's full output{DIM:#}");
}

/// Whether to draw a line that changes.
fn is_live() -> bool {
    std::io::stderr().is_terminal()
        && std::env::var_os("CI").is_none()
        && std::env::var_os("TERM").is_none_or(|term| term != "dumb")
}

fn exit_code(status: ExitStatus) -> u8 {
    match status.code() {
        Some(code) => u8::try_from(code).unwrap_or(1),
        None => killed_by(status).unwrap_or(1),
    }
}

/// 128 and the signal, as shells report it.
#[cfg(unix)]
fn killed_by(status: ExitStatus) -> Option<u8> {
    use std::os::unix::process::ExitStatusExt;
    u8::try_from(128 + status.signal()?).ok()
}

#[cfg(not(unix))]
fn killed_by(_: ExitStatus) -> Option<u8> {
    None
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(_: &Path) -> bool {
    true
}

/// Quotes a word for a shell, if it needs it.
fn quote(word: &str) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || "-_=./:,@%+".contains(c);
    if !word.is_empty() && word.chars().all(safe) {
        return word.to_owned();
    }
    // `--args='a b'` is easier to read than `'--args=a b'`.
    let (name, value) = match word.split_once('=') {
        Some((name, value)) if name.starts_with('-') && name.chars().all(safe) => {
            (format!("{name}="), value)
        }
        _ => (String::new(), word),
    };
    format!("{name}'{}'", value.replace('\'', r"'\''"))
}

const FAILURE: &[u8] = b"FAILURE: Build failed with an exception.";

/// Copies a program's errors at once, a prompt without a line end included,
/// but keeps back Gradle's message about how the program ended.
fn forward(mut from: impl Read, to: &mut impl Write) -> String {
    let mut buffer = [0; 8192];
    // What may still turn out to be the start of Gradle's message: line ends,
    // then the text itself.
    let mut held: Vec<u8> = Vec::new();
    let mut line_start = true;
    loop {
        let n = match from.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        held.extend_from_slice(&buffer[..n]);
        loop {
            if line_start {
                let blank = held
                    .iter()
                    .take_while(|b| matches!(b, b'\n' | b'\r'))
                    .count();
                let text = &held[blank..];
                if text.starts_with(FAILURE) {
                    let _ = from.read_to_end(&mut held);
                    return String::from_utf8_lossy(&held).into_owned();
                }
                if !text.is_empty() && FAILURE.starts_with(text) {
                    break;
                }
                if text.is_empty() {
                    // Only line ends so far. Show them: a program may be
                    // waiting for an answer.
                    let _ = to.write_all(&held);
                    held.clear();
                    break;
                }
            }
            let end = held
                .iter()
                .enumerate()
                .skip_while(|(_, b)| line_start && matches!(b, b'\n' | b'\r'))
                .find(|(_, b)| **b == b'\n')
                .map(|(at, _)| at + 1);
            line_start = end.is_some();
            let rest = held.split_off(end.unwrap_or(held.len()));
            let _ = to.write_all(&held);
            held = rest;
            if held.is_empty() {
                break;
            }
        }
        let _ = to.flush();
    }
    let _ = to.write_all(&held);
    let _ = to.flush();
    String::new()
}

/// `Process 'command '/jdk/bin/java'' finished with non-zero exit value 3`
fn program_exit_code(failure: &str) -> Option<i32> {
    let (_, rest) = failure.split_once("finished with non-zero exit value ")?;
    let end = rest
        .find(|c: char| !c.is_ascii_digit() && c != '-')
        .unwrap_or(rest.len());
    rest[..end].parse().ok()
}

/// Where an executable on the PATH is.
pub fn on_path(name: &str) -> Option<PathBuf> {
    let name: OsString = if cfg!(windows) {
        format!("{name}.exe").into()
    } else {
        name.into()
    };
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(&name))
        .find(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A reader that gives its pieces one at a time, as a pipe does.
    struct Pieces(Vec<&'static [u8]>);

    impl Read for Pieces {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            if self.0.is_empty() {
                return Ok(0);
            }
            let n = self.0[0].len().min(buffer.len());
            buffer[..n].copy_from_slice(&self.0[0][..n]);
            self.0[0] = &self.0[0][n..];
            if self.0[0].is_empty() {
                self.0.remove(0);
            }
            Ok(n)
        }
    }

    fn forwarded(pieces: &[&'static [u8]]) -> (String, String) {
        let mut shown = Vec::new();
        let failure = forward(Pieces(pieces.to_vec()), &mut shown);
        (String::from_utf8(shown).unwrap(), failure)
    }

    #[test]
    fn a_programs_errors_are_shown_and_gradles_message_is_not() {
        let (shown, failure) = forwarded(&[
            b"one\ntwo\n",
            b"\nFAIL",
            b"URE: Build failed with an exception.\n\n* What went wrong:\n",
            b"> Process 'command '/jdk/bin/java'' finished with non-zero exit value 3\n",
        ]);
        assert_eq!(shown, "one\ntwo\n");
        assert_eq!(program_exit_code(&failure), Some(3));
    }

    #[test]
    fn a_prompt_is_shown_at_once_and_nothing_is_lost() {
        for pieces in [
            &[b"Name? " as &[u8]] as &[&[u8]],
            &[b"\n\nFAILURE is not an option\nmore"],
            &[b"FAIL"],
            &[b"a", b"\n", b"\n", b"b\n", b"FAILURE", b": other\n"],
            &[b"x FAILURE: Build failed with an exception.\n"],
        ] {
            let (shown, failure) = forwarded(pieces);
            assert_eq!(shown.as_bytes(), pieces.concat());
            assert_eq!(failure, "");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_signal_has_its_own_exit_code() {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(exit_code(ExitStatus::from_raw(9)), 137);
        assert_eq!(exit_code(ExitStatus::from_raw(2)), EXIT_CANCELLED);
        assert_eq!(exit_code(ExitStatus::from_raw(3 << 8)), 3);
    }

    #[test]
    fn quotes_for_a_shell() {
        assert_eq!(quote(":app:run"), ":app:run");
        assert_eq!(quote("*Pin*"), "'*Pin*'");
        assert_eq!(quote("--args=it's"), r"--args='it'\''s'");
        assert_eq!(quote(""), "''");
    }
}
