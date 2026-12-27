//! What Gradle says is in a build, and the cache of it.

use std::collections::BTreeSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

pub const MODEL_SCRIPT: &str = include_str!("model.init.gradle");
pub const RUN_SCRIPT: &str = include_str!("run.init.gradle");
pub const FILTER_SCRIPT: &str = include_str!("filter.init.gradle");

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Model {
    pub gradle: String,
    /// The Java that runs Gradle.
    pub java: String,
    pub java_home: PathBuf,
    #[serde(default)]
    pub included: Vec<PathBuf>,
    pub projects: Vec<Project>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    /// `:samples:demo`, or `:` for the root project.
    pub path: String,
    pub name: String,
    pub dir: PathBuf,
    pub build_file: PathBuf,
    pub build_dir: PathBuf,
    /// The Java version it is built with, if it asks for one.
    pub java: Option<u32>,
    pub plugins: Vec<String>,
    pub tasks: BTreeSet<String>,
    /// The tasks that start a program, whatever they are called.
    pub runs: BTreeSet<String>,
    /// The tasks that run tests and take a filter.
    pub tests: BTreeSet<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    AndroidApp,
    AndroidLibrary,
    Multiplatform,
    Minecraft,
    Program,
    Library,
    /// Has tasks of its own, but nothing gradly recognizes.
    Other,
    /// Only a folder for the parts below it.
    Group,
}

impl Kind {
    pub fn describe(self) -> &'static str {
        match self {
            Kind::AndroidApp => "Android app",
            Kind::AndroidLibrary => "Android library",
            Kind::Multiplatform => "Kotlin Multiplatform library",
            Kind::Minecraft => "Minecraft mod",
            Kind::Program => "program",
            Kind::Library => "library",
            Kind::Other => "other",
            Kind::Group => "group",
        }
    }
}

/// Tasks that start a program and take `--args`, the most usual first.
const RUN_TASKS: [&str; 6] = [
    "run",
    "runClient",
    "bootRun",
    "runJvm",
    "runIde",
    "runServer",
];

/// How a build type ends the name of its variants.
const DEBUG: &str = "Debug";
const RELEASE: &str = "Release";

pub fn build_type(release: bool) -> &'static str {
    if release { RELEASE } else { DEBUG }
}

impl Project {
    pub fn has(&self, task: &str) -> bool {
        self.tasks.contains(task)
    }

    fn plugin(&self, id: &str) -> bool {
        self.plugins.iter().any(|p| p == id)
    }

    pub fn kind(&self) -> Kind {
        if !["assemble", "check", "test", "run", "clean"]
            .iter()
            .any(|task| self.has(task))
        {
            Kind::Group
        } else if self.plugin("com.android.application") {
            Kind::AndroidApp
        } else if self.plugin("com.android.library") {
            Kind::AndroidLibrary
        } else if self.has("runClient") {
            Kind::Minecraft
        } else if self.plugin("org.jetbrains.kotlin.multiplatform") && self.run_tasks().is_empty() {
            Kind::Multiplatform
        } else if !self.run_tasks().is_empty() {
            Kind::Program
        } else if self.plugin("java") {
            Kind::Library
        } else {
            Kind::Other
        }
    }

    pub fn is_group(&self) -> bool {
        self.kind() == Kind::Group
    }

    pub fn uses_android(&self) -> bool {
        self.plugins.iter().any(|p| p.starts_with("com.android."))
    }

    /// The tasks that start this part as a program on this computer: the usual
    /// one, or else every other one with a name that says so. A build may start
    /// programs for its own work too, and those are not meant here.
    pub fn run_tasks(&self) -> Vec<&str> {
        if let Some(usual) = RUN_TASKS.into_iter().find(|task| self.has(task)) {
            return vec![usual];
        }
        self.runs
            .iter()
            .map(String::as_str)
            .filter(|task| task.starts_with("run") || task.ends_with("Run"))
            .collect()
    }

    pub fn can_run(&self) -> bool {
        self.kind() == Kind::AndroidApp || !self.run_tasks().is_empty()
    }

    /// Whether Gradle accepts this name: a task, or `clean` and a task, which
    /// deletes what that task made.
    pub fn accepts(&self, task: &str) -> bool {
        self.has(task)
            || task
                .strip_prefix("clean")
                .filter(|rest| rest.starts_with(char::is_uppercase) && self.has("clean"))
                .is_some_and(|rest| self.has(rest) || self.has(&uncapitalize(rest)))
    }

    pub fn has_variant(&self, name: &str) -> bool {
        self.variants().iter().any(|v| {
            [name.to_owned(), format!("{name}{DEBUG}")]
                .iter()
                .any(|name| v.eq_ignore_ascii_case(name))
        })
    }

    /// What an Android part can be built as, written as in its task names:
    /// `Debug` and `Release`, or `FreeDebug` and the like with product flavors.
    pub fn variants(&self) -> Vec<&str> {
        if !self.plugin("com.android.application") && !self.plugin("com.android.library") {
            return Vec::new();
        }
        self.tasks
            .iter()
            .filter_map(|task| task.strip_prefix("pre")?.strip_suffix("Build"))
            .filter(|name| !name.is_empty() && !name.ends_with("Test"))
            .filter(|name| self.has(&format!("assemble{name}")))
            .collect()
    }

    /// `:samples:demo` and `run` make `:samples:demo:run`.
    pub fn task(&self, name: &str) -> String {
        if self.path == ":" {
            format!(":{name}")
        } else {
            format!("{}:{name}", self.path)
        }
    }
}

/// `FreeDebug` is `freeDebug`, the way build files write it.
pub fn uncapitalize(name: &str) -> String {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => first.to_lowercase().chain(chars).collect(),
        None => String::new(),
    }
}

impl Model {
    /// How to call a task without a part: its bare name if several have it,
    /// which Gradle runs in all of them.
    pub fn reference(&self, task: &str) -> Option<String> {
        let mut with = self.projects.iter().filter(|p| p.accepts(task));
        let first = with.next()?;
        Some(match with.next() {
            None => first.task(task),
            Some(_) => task.to_owned(),
        })
    }

    pub fn uses_android(&self) -> bool {
        self.projects.iter().any(Project::uses_android)
    }

    pub fn project(&self, path: &str) -> Option<&Project> {
        self.projects.iter().find(|p| p.path == path)
    }

    /// The files that can change what is in the build.
    fn inputs(&self, root: &Path) -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = [
            "settings.gradle",
            "settings.gradle.kts",
            "gradle.properties",
            "local.properties",
        ]
        .iter()
        .map(|name| root.join(name))
        .collect();
        if let Some(home) = gradle_home() {
            files.push(home.join("gradle.properties"));
        }
        for project in &self.projects {
            files.push(project.build_file.clone());
            files.push(project.dir.join("gradle.properties"));
            scripts_beside(&project.dir, &mut files);
        }
        // Version catalogs, the wrapper's version, and shared build scripts.
        build_sources(&root.join("gradle"), &mut files);
        build_sources(&root.join("buildSrc"), &mut files);
        for dir in &self.included {
            build_sources(dir, &mut files);
        }
        files.sort();
        files.dedup();
        files
    }

    fn fingerprint(&self, root: &Path) -> u64 {
        let mut hasher = DefaultHasher::new();
        env!("CARGO_PKG_VERSION").hash(&mut hasher);
        MODEL_SCRIPT.hash(&mut hasher);
        for file in self.inputs(root) {
            file.hash(&mut hasher);
            std::fs::read(&file).ok().hash(&mut hasher);
        }
        hasher.finish()
    }
}

/// Where Gradle keeps its own settings and downloads.
pub fn gradle_home() -> Option<PathBuf> {
    std::env::var_os("GRADLE_USER_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| Some(std::env::home_dir()?.join(".gradle")))
}

/// Scripts that a build file may read with `apply from:`.
fn scripts_beside(dir: &Path, files: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.ends_with(".gradle") || name.ends_with(".gradle.kts") {
            // `.gradle` alone is Gradle's own folder.
            files.extend(Some(entry.path()).filter(|path| path.is_file()));
        }
    }
}

fn build_sources(dir: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        // `file_type` does not follow links, so a link cannot make a loop.
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => {
                if !name.starts_with('.') && !matches!(&*name, "build" | "node_modules") {
                    build_sources(&path, files);
                }
            }
            Ok(_) => {
                let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("");
                if matches!(
                    extension,
                    "gradle" | "kts" | "kt" | "java" | "groovy" | "properties" | "toml"
                ) {
                    files.push(path);
                }
            }
            Err(_) => {}
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Cached {
    fingerprint: u64,
    model: Model,
}

/// The folder in the user's cache that belongs to one build.
#[derive(Debug, Clone)]
pub struct Cache {
    dir: PathBuf,
}

impl Cache {
    pub fn for_build(root: &Path) -> Result<Self> {
        let base = cache_home()
            .ok_or_else(|| Error::new("could not find a folder for gradly's cache"))?
            .join("gradly");
        let root = root.canonicalize().unwrap_or_else(|_| root.to_owned());
        let mut hasher = DefaultHasher::new();
        root.hash(&mut hasher);
        let name = root.file_name().unwrap_or_default().to_string_lossy();
        Ok(Self {
            dir: base.join(format!("{name}-{:016x}", hasher.finish())),
        })
    }

    pub fn log(&self) -> PathBuf {
        self.dir.join("last.log")
    }

    pub fn create(&self) -> Result<()> {
        std::fs::create_dir_all(&self.dir)
            .map_err(|e| Error::new(format!("could not create {}: {e}", self.dir.display())))
    }

    /// Puts a file where Gradle can read it.
    pub fn script(&self, name: &str, text: &str) -> Result<PathBuf> {
        self.create()?;
        let path = self.dir.join(name);
        if std::fs::read_to_string(&path).is_ok_and(|old| old == text) {
            return Ok(path);
        }
        write(&path, text.as_bytes())?;
        Ok(path)
    }

    pub fn model_file(&self) -> PathBuf {
        self.dir.join("model.json")
    }

    /// The model as last seen, even if the build has changed since.
    pub fn stale(&self) -> Option<Model> {
        Some(self.read()?.model)
    }

    pub fn fresh(&self, root: &Path) -> Option<Model> {
        let cached = self.read()?;
        (cached.model.fingerprint(root) == cached.fingerprint).then_some(cached.model)
    }

    fn read(&self) -> Option<Cached> {
        serde_json::from_slice(&std::fs::read(self.model_file()).ok()?).ok()
    }

    pub fn store(&self, root: &Path, model: &Model) -> Result<()> {
        let cached = Cached {
            fingerprint: model.fingerprint(root),
            model: model.clone(),
        };
        let json = serde_json::to_vec(&cached).expect("a model is always valid JSON");
        write(&self.model_file(), &json)
    }
}

/// Never leaves half a file for another gradly to read.
fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&temporary, bytes)
        .and_then(|()| std::fs::rename(&temporary, path))
        .map_err(|e| Error::new(format!("could not write {}: {e}", path.display())))
}

fn cache_home() -> Option<PathBuf> {
    let absolute = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    if let Some(dir) = absolute("XDG_CACHE_HOME") {
        return Some(dir);
    }
    if cfg!(windows) {
        return absolute("LOCALAPPDATA");
    }
    let home = std::env::home_dir()?;
    Some(if cfg!(target_os = "macos") {
        home.join("Library/Caches")
    } else {
        home.join(".cache")
    })
}

#[cfg(test)]
pub mod testing {
    use super::{Model, Project};
    use std::collections::BTreeSet;

    pub fn project(path: &str, plugins: &[&str], tasks: &[&str]) -> Project {
        let name = path.rsplit(':').next().unwrap();
        let dir = format!("/work{}", path.replace(':', "/"));
        Project {
            path: path.to_owned(),
            name: if name.is_empty() { "demo" } else { name }.to_owned(),
            dir: dir.trim_end_matches('/').into(),
            build_file: format!("{dir}/build.gradle.kts").into(),
            build_dir: format!("{dir}/build").into(),
            java: None,
            plugins: plugins.iter().map(|s| (*s).to_owned()).collect(),
            tasks: tasks.iter().map(|s| (*s).to_owned()).collect(),
            runs: BTreeSet::new(),
            tests: BTreeSet::new(),
        }
    }

    /// Adds tasks that start programs.
    pub fn with_runs(mut project: Project, tasks: &[&str]) -> Project {
        let tasks = || tasks.iter().map(|s| (*s).to_owned());
        project.tasks.extend(tasks());
        project.runs.extend(tasks());
        project
    }

    /// Adds tasks that run tests.
    pub fn with_tests(mut project: Project, tasks: &[&str]) -> Project {
        let tasks = || tasks.iter().map(|s| (*s).to_owned());
        project.tasks.extend(tasks());
        project.tests.extend(tasks());
        project
    }

    pub fn library(path: &str) -> Project {
        let tasks = ["assemble", "check", "classes", "clean"];
        with_tests(project(path, &["java"], &tasks), &["test"])
    }

    pub fn program(path: &str) -> Project {
        let mut project = library(path);
        project.plugins.push("application".into());
        with_runs(project, &["run"])
    }

    pub fn android(path: &str, plugin: &str) -> Project {
        variants(path, plugin, &["Debug", "Release"])
    }

    /// An Android part with the variants of its product flavors. `test` only
    /// groups other tasks there.
    pub fn variants(path: &str, plugin: &str, variants: &[&str]) -> Project {
        let tasks = ["assemble", "check", "clean", "test", "preBuild"];
        let mut project = project(path, &[plugin], &tasks);
        project.tasks.extend(
            ["assembleDebug", "assembleRelease", "preDebugUnitTestBuild"].map(String::from),
        );
        for variant in variants {
            project.tasks.insert(format!("pre{variant}Build"));
            project.tasks.insert(format!("assemble{variant}"));
            if variant.ends_with("Debug") {
                project = with_tests(project, &[&format!("test{variant}UnitTest")]);
                if plugin.ends_with("application") {
                    project.tasks.insert(format!("install{variant}"));
                }
            }
        }
        project
    }

    pub fn model(projects: Vec<Project>) -> Model {
        Model {
            gradle: "9.9.4".into(),
            java: "25.0.5".into(),
            java_home: "/jdk".into(),
            included: vec![],
            projects,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;

    #[test]
    fn recognizes_what_a_part_is() {
        assert_eq!(project(":samples", &[], &["help"]).kind(), Kind::Group);
        assert_eq!(library(":core").kind(), Kind::Library);
        assert_eq!(program(":server").kind(), Kind::Program);
        let shared = project(
            ":shared",
            &["org.jetbrains.kotlin.multiplatform"],
            &["assemble", "allTests", "jvmRun"],
        );
        assert_eq!(shared.kind(), Kind::Multiplatform);
        let app = android(":app", "com.android.application");
        assert_eq!(app.kind(), Kind::AndroidApp);
        let mod_ = project(":", &["java"], &["assemble", "runClient", "runServer"]);
        assert_eq!(mod_.kind(), Kind::Minecraft);
        assert_eq!(mod_.task("runClient"), ":runClient");
    }

    #[test]
    fn finds_programs_under_any_name() {
        let tool = with_runs(library(":tool"), &["generateThings", "runFoo"]);
        assert_eq!(tool.run_tasks(), ["runFoo"]);
        assert_eq!(tool.kind(), Kind::Program);
        // A program the build needs for itself does not make a part a program.
        let codegen = with_runs(library(":codegen"), &["generateThings"]);
        assert_eq!(codegen.kind(), Kind::Library);
        assert!(!codegen.can_run());
        // The usual task wins over the others.
        let mod_ = with_runs(
            library(":"),
            &["runData", "runServer", "runClient", "runGameTestServer"],
        );
        assert_eq!(mod_.run_tasks(), ["runClient"]);
        let shared = with_runs(
            project(
                ":shared",
                &["org.jetbrains.kotlin.multiplatform"],
                &["check"],
            ),
            &["desktopRun"],
        );
        assert_eq!(shared.kind(), Kind::Program);
    }

    #[test]
    fn finds_the_variants_of_an_android_part() {
        let app = "com.android.application";
        assert_eq!(android(":app", app).variants(), ["Debug", "Release"]);
        let names = ["FreeDebug", "FreeRelease", "PaidDebug"];
        assert_eq!(variants(":app", app, &names).variants(), names);
        assert!(library(":core").variants().is_empty());
    }

    #[test]
    fn accepts_clean_and_a_task_as_gradle_does() {
        let core = library(":core");
        assert!(core.accepts("cleanTest") && core.accepts("test"));
        assert!(!core.accepts("cleanNothing") && !core.accepts("cleantest"));
        let one = model(vec![program(":a"), library(":b")]);
        assert_eq!(one.reference("run").as_deref(), Some(":a:run"));
        assert_eq!(one.reference("cleanTest").as_deref(), Some("cleanTest"));
        assert_eq!(one.reference("nothing"), None);
    }

    #[test]
    fn a_script_beside_a_build_file_is_part_of_the_build() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join(".gradle")).unwrap();
        let mut one = library(":");
        one.dir = root.to_owned();
        one.build_file = root.join("build.gradle");
        let one = model(vec![one]);
        let before = one.fingerprint(root);
        std::fs::write(root.join("notes.txt"), "x").unwrap();
        assert_eq!(one.fingerprint(root), before);
        std::fs::write(root.join("versions.gradle"), "x").unwrap();
        assert_ne!(one.fingerprint(root), before);
    }

    #[test]
    fn the_cache_is_used_until_a_build_file_changes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("build");
        std::fs::create_dir_all(root.join("gradle")).unwrap();
        std::fs::write(root.join("settings.gradle"), "a").unwrap();
        let cache = Cache {
            dir: dir.path().join("cache"),
        };
        cache.create().unwrap();
        cache.store(&root, &model(vec![library(":core")])).unwrap();
        assert!(cache.fresh(&root).is_some());

        std::fs::write(root.join("gradle/libs.versions.toml"), "new file").unwrap();
        assert!(cache.fresh(&root).is_none());
        assert!(cache.stale().is_some());
    }
}
