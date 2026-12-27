//! Looks for problems and says what to do about them. Changes nothing.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::android;
use crate::cli::parse_step;
use crate::error::Result;
use crate::gradle::on_path;
use crate::locate::Location;
use crate::model::Model;
use crate::output::ui::{self, BAD, GOOD, WARN};
use crate::parts::Parts;
use crate::plan::plan;

#[derive(Default)]
pub struct Doctor {
    problems: usize,
}

impl Doctor {
    fn good(&self, about: &str, text: &str) {
        ui::status(GOOD, about, text);
    }

    fn warn(&self, about: &str, text: &str, help: &str) {
        ui::status(WARN, about, text);
        ui::help(help);
    }

    fn bad(&mut self, about: &str, text: &str, help: &str) {
        self.problems += 1;
        ui::status(BAD, about, text);
        ui::help(help);
    }

    /// What can be checked before Gradle is started.
    pub fn before(&mut self, location: &Location) {
        let root = &location.root;
        self.good("Build", &root.display().to_string());
        let version = wrapper_version(root);
        match &version {
            Some(version) => self.good("Wrapper", &format!("Gradle {version}")),
            None if root.join("gradlew").is_file() => self.bad(
                "Wrapper",
                "gradle/wrapper/gradle-wrapper.properties is missing or names no version",
                "run `gradle wrapper` with an installed Gradle to make it again",
            ),
            None => self.warn(
                "Wrapper",
                "none, so the installed `gradle` is used",
                "run `gradle wrapper` once, so everyone builds with the same version",
            ),
        }
        if version.is_some() && !root.join("gradle/wrapper/gradle-wrapper.jar").is_file() {
            self.bad(
                "Wrapper",
                "gradle/wrapper/gradle-wrapper.jar is missing",
                "it belongs in the repository; check that .gitignore does not leave out *.jar",
            );
        }

        match java() {
            None => self.bad(
                "Java",
                "none found in JAVA_HOME or on the PATH, and Gradle needs one to start",
                "install a JDK, version 17 or newer",
            ),
            Some((path, None)) => self.bad(
                "Java",
                &format!("{} does not run", path.display()),
                "set JAVA_HOME to a JDK, or unset it to use the one on the PATH",
            ),
            Some((path, Some(java))) => {
                let modern = version
                    .as_deref()
                    .and_then(major)
                    .is_some_and(|gradle| gradle >= 9);
                if modern && java < 17 {
                    self.bad(
                        "Java",
                        &format!("{java}, at {}", path.display()),
                        "Gradle 9 needs Java 17 or newer to start",
                    );
                } else {
                    self.good("Java", &format!("{java}, at {}", path.display()));
                }
            }
        }
    }

    /// What needs to know the parts.
    pub fn after(&mut self, location: &Location, model: &Model, parts: &Parts) {
        self.good(
            "Parts",
            &format!("{}, run by Java {}", parts.all().len(), model.java),
        );
        self.toolchains(model);
        if model.uses_android() {
            self.android(location, parts);
        }
        self.config(location, parts);
    }

    fn toolchains(&self, model: &Model) {
        let mut wanted: Vec<u32> = model.projects.iter().filter_map(|p| p.java).collect();
        wanted.sort_unstable();
        wanted.dedup();
        let own = major(&model.java);
        for version in wanted {
            let text = format!("Java {version}");
            if own == Some(version) || installed(version) {
                self.good("Toolchain", &format!("{text}, installed"));
            } else {
                self.warn(
                    "Toolchain",
                    &format!("{text} is needed, but was not found in the usual places"),
                    "install that JDK; Gradle downloads it if the build uses the foojay plugin",
                );
            }
        }
    }

    fn android(&mut self, location: &Location, parts: &Parts) {
        match android::sdk(&location.root) {
            None => {
                self.bad(
                    "Android",
                    "no SDK found",
                    "install Android Studio, or set ANDROID_HOME to the SDK",
                );
                return;
            }
            Some(sdk) if !sdk.dir.is_dir() => {
                self.bad(
                    "Android",
                    &format!(
                        "the SDK is set to {}, which is not there",
                        sdk.dir.display()
                    ),
                    "correct ANDROID_HOME, or sdk.dir in local.properties",
                );
                return;
            }
            Some(sdk) => {
                let note = if sdk.needs_env {
                    " (ANDROID_HOME is not set; gradly sets it for gradlew)"
                } else {
                    ""
                };
                self.good("Android", &format!("SDK at {}{note}", sdk.dir.display()));
            }
        }
        if !parts.all().iter().any(|p| p.has("installDebug")) {
            return;
        }
        let Some(adb) = android::adb(&location.root) else {
            self.warn(
                "Devices",
                "adb was not found",
                "install platform-tools in the SDK to use `gradly run` with Android apps",
            );
            return;
        };
        match android::devices(&adb) {
            Err(e) => self.warn("Devices", &e.message, "try `adb kill-server`"),
            Ok(devices) if devices.is_empty() => self.good("Devices", "none connected"),
            Ok(devices) => {
                for device in devices {
                    let name = device.describe();
                    if device.state == "device" {
                        self.good("Device", &name);
                    } else {
                        self.warn(
                            "Device",
                            &format!("{name} is {}", device.state),
                            "unlock it, allow USB debugging, or connect it again",
                        );
                    }
                }
            }
        }
    }

    fn config(&mut self, location: &Location, parts: &Parts) {
        if !location.has_config {
            self.good(
                "Config",
                "none, and none is needed (`gradly init` makes one)",
            );
            return;
        }
        let before = self.problems;
        let config = &location.config;
        let mut wrong = |place: String, error: crate::error::Error| {
            let help = error.help.first().cloned();
            self.bad(
                "Config",
                &format!("{place}: {}", error.message),
                &help.unwrap_or_else(|| "correct it in gradly.toml".into()),
            );
        };
        for name in config.parts.keys() {
            if let Err(e) = parts.find(name) {
                wrong(format!("[parts] {name}"), e);
            }
        }
        let run = config.defaults.run.iter();
        let lists = ["build", "test", "check", "clean"]
            .into_iter()
            .filter_map(|command| config.defaults.parts(command))
            .flatten();
        for name in run.chain(lists) {
            if let Err(e) = parts.find(name) {
                wrong("[defaults]".into(), e);
            }
        }
        for (name, command) in &config.commands {
            // Working it out finds every wrong name in it.
            let planned: Result<_> = parse_step(name).and_then(|request| plan(&request, parts));
            if let Err(e) = planned {
                wrong(format!("[commands.{name}]"), e);
                continue;
            }
            for task in command.tasks.iter().flatten() {
                let full = task
                    .starts_with(':')
                    .then(|| task.rsplit_once(':'))
                    .flatten();
                if let Some((project, short)) = full {
                    let project = if project.is_empty() { ":" } else { project };
                    if !parts.model.project(project).is_some_and(|p| p.has(short)) {
                        wrong(
                            format!("[commands.{name}]"),
                            crate::error::Error::new(format!("no task `{task}` in this build")),
                        );
                    }
                }
            }
        }
        if self.problems == before {
            self.good("Config", "gradly.toml is valid");
        }
    }

    /// The last line, and whether everything is well.
    pub fn end(self) -> bool {
        if self.problems == 0 {
            ui::status(GOOD, "Finished", "no problems found");
            true
        } else {
            let problems = ui::count(self.problems, "problem");
            ui::status(BAD, "Finished", &format!("{problems} found"));
            false
        }
    }

    pub fn build_is_broken(&mut self) {
        self.bad(
            "Parts",
            "Gradle could not read this build, for the reason above",
            "correct that first; every command needs it",
        );
    }
}

/// `9.9.4` from `.../gradle-9.9.4-bin.zip`.
fn wrapper_version(root: &Path) -> Option<String> {
    let text =
        std::fs::read_to_string(root.join("gradle/wrapper/gradle-wrapper.properties")).ok()?;
    let url = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("distributionUrl"))?;
    let name = url.rsplit('/').next()?.strip_prefix("gradle-")?;
    let version = name.trim_end_matches(".zip");
    let version = version
        .strip_suffix("-bin")
        .or_else(|| version.strip_suffix("-all"))
        .unwrap_or(version);
    Some(version.to_owned())
}

/// The Java that gradlew starts, and its version if it runs.
fn java() -> Option<(PathBuf, Option<u32>)> {
    let path = match std::env::var_os("JAVA_HOME").filter(|home| !home.is_empty()) {
        Some(home) => PathBuf::from(home).join("bin/java"),
        None => on_path("java")?,
    };
    let version = Command::new(&path)
        .arg("-version")
        .output()
        .ok()
        .and_then(|output| {
            let text = String::from_utf8_lossy(&output.stderr).into_owned();
            major(text.split('"').nth(1)?)
        });
    Some((path, version))
}

/// `25.0.5` is 25, and `1.8.0_402` is 8.
fn major(version: &str) -> Option<u32> {
    let mut numbers = version.split(|c: char| !c.is_ascii_digit());
    match numbers.next()?.parse().ok()? {
        1 => numbers.next()?.parse().ok(),
        major => Some(major),
    }
}

/// Whether a JDK is in one of the places Gradle looks. Only its folder's name
/// is read, so this can miss one.
fn installed(version: u32) -> bool {
    let mut places: Vec<PathBuf> = vec![
        "/usr/lib/jvm".into(),
        "/usr/java".into(),
        "/Library/Java/JavaVirtualMachines".into(),
        "C:/Program Files/Java".into(),
        "C:/Program Files/Eclipse Adoptium".into(),
    ];
    if let Some(home) = std::env::home_dir() {
        for place in [".gradle/jdks", ".sdkman/candidates/java", ".jdks"] {
            places.push(home.join(place));
        }
    }
    places
        .iter()
        .filter_map(|place| std::fs::read_dir(place).ok())
        .flatten()
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .any(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.split(|c: char| !c.is_ascii_digit())
                .find(|n| !n.is_empty())
                .is_some_and(|n| n.parse() == Ok(version))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_versions() {
        assert_eq!(major("25.0.5.1"), Some(25));
        assert_eq!(major("1.8.0_402"), Some(8));
        assert_eq!(major("9.9.4"), Some(9));
        assert_eq!(major("nope"), None);
    }

    #[test]
    fn reads_the_wrappers_version() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("gradle/wrapper");
        std::fs::create_dir_all(&folder).unwrap();
        for (name, version) in [("9.9.4-bin", "9.9.4"), ("10.0-rc-1-all", "10.0-rc-1")] {
            let url = format!(r"distributionUrl=https\://services.gradle.org/x/gradle-{name}.zip");
            std::fs::write(folder.join("gradle-wrapper.properties"), url).unwrap();
            assert_eq!(wrapper_version(dir.path()).as_deref(), Some(version));
        }
    }
}
