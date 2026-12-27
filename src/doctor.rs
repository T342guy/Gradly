//! Looks for problems and says what to do about them. Changes nothing.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::android;
use crate::cli::parse_step;
use crate::error::Result;
use crate::gradle::on_path;
use crate::locate::{Location, wrapper_dir};
use crate::model::{Model, gradle_home};
use crate::output::ui::{self, BAD, GOOD, WARN};
use crate::parts::Parts;
use crate::plan::{check_default, plan};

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
        let wrapper = wrapper_dir(root);
        let version = wrapper.and_then(wrapper_version);
        match &version {
            Some(version) if wrapper == Some(root) => {
                self.good("Wrapper", &format!("Gradle {version}"));
            }
            Some(version) => {
                let dir = wrapper.unwrap_or(root).display();
                self.good("Wrapper", &format!("Gradle {version}, from {dir}"));
            }
            None if wrapper.is_some() => self.bad(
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
        if version.is_some()
            && wrapper.is_some_and(|dir| !dir.join("gradle/wrapper/gradle-wrapper.jar").is_file())
        {
            self.bad(
                "Wrapper",
                "gradle/wrapper/gradle-wrapper.jar is missing",
                "it belongs in the repository; check that .gitignore does not leave out *.jar",
            );
        }

        self.java(root, version.as_deref().and_then(numbers));
    }

    /// The Java that starts gradlew, and the one that then runs the build: the
    /// build can ask for another.
    fn java(&mut self, root: &Path, gradle: Option<(u32, u32)>) {
        let (path, java) = match java() {
            None => {
                return self.bad(
                    "Java",
                    "none found in JAVA_HOME or on the PATH, and Gradle needs one to start",
                    "install a JDK, version 17 or newer",
                );
            }
            Some((path, None)) => {
                return self.bad(
                    "Java",
                    &format!("{} does not run", path.display()),
                    "set JAVA_HOME to a JDK, or unset it to use the one on the PATH",
                );
            }
            Some((path, Some(java))) => (path.display().to_string(), java),
        };
        match java_of_the_build(root) {
            None => self.java_version(java, &format!("at {path}"), gradle),
            Some(Asked::Version(asked)) => {
                self.good("Java", &format!("{java}, at {path}, starts gradlew"));
                let about = format!("asked for in {DAEMON_JVM}, runs the build");
                self.java_version(asked, &about, gradle);
            }
            Some(Asked::Home(home)) => {
                self.good("Java", &format!("{java}, at {path}, starts gradlew"));
                let home_java = home.join("bin/java");
                let home = home.display();
                match java_version(&home_java) {
                    Some(asked) => {
                        let about = format!("at {home} (org.gradle.java.home), runs the build");
                        self.java_version(asked, &about, gradle);
                    }
                    None => self.bad(
                        "Java",
                        &format!("org.gradle.java.home is {home}, and there is none that runs"),
                        "correct it in gradle.properties, here or in ~/.gradle",
                    ),
                }
            }
        }
    }

    /// Whether this Java can run this Gradle.
    fn java_version(&mut self, java: u32, about: &str, gradle: Option<(u32, u32)>) {
        let text = format!("{java}, {about}");
        let Some(gradle) = gradle else {
            return self.good("Java", &text);
        };
        let name = format!("Gradle {}.{}", gradle.0, gradle.1);
        if gradle.0 >= 9 && java < 17 {
            self.bad("Java", &text, "Gradle 9 needs Java 17 or newer to run");
        } else if let Some((major, minor)) = too_new(java, gradle) {
            let newest = newest_java(gradle);
            self.bad(
                "Java",
                &format!("{text}: too new for {name}, which runs on Java {newest} at most"),
                &format!(
                    "set JAVA_HOME to Java {newest} or older, or ask for Gradle {major}.{minor} \
                     or newer in gradle/wrapper/gradle-wrapper.properties"
                ),
            );
        } else {
            self.good("Java", &text);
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
                "none, and none is needed (`gradly setup` makes one)",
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
        let run = config.defaults.run.iter().map(|name| ("run", name));
        let lists = ["build", "test", "check", "clean"]
            .into_iter()
            .filter_map(|command| Some((command, config.defaults.parts(command)?)))
            .flat_map(|(command, names)| names.iter().map(move |name| (command, name)));
        for (command, name) in run.chain(lists) {
            if let Err(e) = check_default(command, name, parts) {
                wrong(format!("[defaults] {command}"), e);
            }
        }
        if let Some(variant) = &config.defaults.variant
            && !parts.all().iter().any(|p| p.has_variant(variant))
        {
            let error = crate::error::Error::new(format!("no part has the variant `{variant}`"));
            wrong("[defaults] variant".into(), error);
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
                    let project = parts.model.project(project);
                    if !project.is_some_and(|p| p.accepts(short)) {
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

/// The first Gradle that runs on each Java, from
/// <https://docs.gradle.org/current/userguide/compatibility.html>. A Java that is
/// newer than this list may work or not: gradly says nothing about it.
const FIRST_GRADLE: [(u32, (u32, u32)); 11] = [
    (17, (7, 3)),
    (18, (7, 5)),
    (19, (7, 6)),
    (20, (8, 3)),
    (21, (8, 5)),
    (22, (8, 8)),
    (23, (8, 10)),
    (24, (8, 14)),
    (25, (9, 1)),
    (26, (9, 4)),
    (27, (9, 8)),
];

/// The Gradle this Java needs, if this one is older.
fn too_new(java: u32, gradle: (u32, u32)) -> Option<(u32, u32)> {
    let (_, needed) = FIRST_GRADLE.into_iter().find(|(known, _)| *known == java)?;
    (gradle < needed).then_some(needed)
}

fn newest_java(gradle: (u32, u32)) -> u32 {
    FIRST_GRADLE
        .into_iter()
        .rfind(|(_, first)| *first <= gradle)
        .map_or(16, |(java, _)| java)
}

const DAEMON_JVM: &str = "gradle/gradle-daemon-jvm.properties";

/// The Java a build asks for, whichever one started gradlew.
#[derive(Debug, PartialEq, Eq)]
enum Asked {
    Version(u32),
    Home(PathBuf),
}

fn java_of_the_build(root: &Path) -> Option<Asked> {
    if let Some(version) = property(&root.join(DAEMON_JVM), "toolchainVersion") {
        return Some(Asked::Version(version.parse().ok()?));
    }
    // The user's own settings win over the build's.
    let own = gradle_home().map(|home| home.join("gradle.properties"));
    own.into_iter()
        .chain([root.join("gradle.properties")])
        .find_map(|file| property(&file, "org.gradle.java.home"))
        .map(|home| Asked::Home(home.into()))
}

/// A value in a properties file.
fn property(file: &Path, name: &str) -> Option<String> {
    let text = std::fs::read_to_string(file).ok()?;
    let value = text.lines().find_map(|line| {
        let rest = line.trim().strip_prefix(name)?.trim_start();
        rest.strip_prefix(['=', ':'])
    })?;
    // `C\:\\jdk` is `C:\jdk`.
    let mut out = String::new();
    let mut chars = value.trim().chars();
    while let Some(c) = chars.next() {
        out.push(if c == '\\' { chars.next()? } else { c });
    }
    Some(out)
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
    let version = java_version(&path);
    Some((path, version))
}

fn java_version(java: &Path) -> Option<u32> {
    let output = Command::new(java).arg("-version").output().ok()?;
    let text = String::from_utf8_lossy(&output.stderr).into_owned();
    major(text.split('"').nth(1)?)
}

/// `8.10.2` is 8 and 10, and so is `8.10-rc-1`.
fn numbers(version: &str) -> Option<(u32, u32)> {
    let mut numbers = version.split(|c: char| !c.is_ascii_digit());
    let major = numbers.next()?.parse().ok()?;
    Some((
        major,
        numbers.next().and_then(|n| n.parse().ok()).unwrap_or(0),
    ))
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
    places.extend(gradle_home().map(|home| home.join("jdks")));
    if let Some(home) = std::env::home_dir() {
        for place in [".sdkman/candidates/java", ".jdks"] {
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
    fn knows_which_java_is_too_new() {
        let gradle = |version| numbers(version).unwrap();
        assert_eq!(gradle("8.10.2"), (8, 10));
        assert_eq!(gradle("10-rc-1"), (10, 0));
        assert_eq!(too_new(25, gradle("8.10.2")), Some((9, 1)));
        assert_eq!(newest_java(gradle("8.10.2")), 23);
        assert_eq!(newest_java(gradle("7.0")), 16);
        assert_eq!(too_new(25, gradle("9.1.0")), None);
        // 8.10 is newer than 8.9.
        assert_eq!(too_new(23, gradle("8.9")), Some((8, 10)));
        assert_eq!(too_new(23, gradle("8.10")), None);
        // Nobody knows yet.
        assert_eq!(too_new(40, gradle("9.9")), None);
    }

    #[test]
    fn reads_which_java_a_build_asks_for() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("gradle")).unwrap();
        let file = dir.path().join(DAEMON_JVM);
        std::fs::write(&file, "#This file is generated\ntoolchainVersion=21\n").unwrap();
        assert_eq!(java_of_the_build(dir.path()), Some(Asked::Version(21)));
        let file = dir.path().join("gradle.properties");
        std::fs::write(&file, "a=b\norg.gradle.java.home = C\\:\\\\jdk\n").unwrap();
        let home = property(&file, "org.gradle.java.home");
        assert_eq!(home.as_deref(), Some("C:\\jdk"));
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
