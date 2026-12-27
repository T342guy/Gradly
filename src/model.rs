//! What Gradle says is in a build, and the cache of it.

use std::collections::BTreeSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

pub const MODEL_SCRIPT: &str = include_str!("model.init.gradle");
pub const RUN_SCRIPT: &str = include_str!("run.init.gradle");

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

/// Tasks that start a program and take `--args`, the most usual first. Not
/// `jvmRun`: every multiplatform part has one, libraries too.
pub const RUN_TASKS: [&str; 4] = ["run", "runClient", "bootRun", "runJvm"];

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
        } else if self.plugin("org.jetbrains.kotlin.multiplatform") && self.run_task().is_none() {
            Kind::Multiplatform
        } else if self.run_task().is_some() {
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

    /// The task that starts this part as a program on this computer.
    pub fn run_task(&self) -> Option<&'static str> {
        RUN_TASKS.into_iter().find(|task| self.has(task))
    }

    pub fn can_run(&self) -> bool {
        self.kind() == Kind::AndroidApp || self.run_task().is_some()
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

impl Model {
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
        if let Some(home) = std::env::home_dir() {
            files.push(home.join(".gradle/gradle.properties"));
        }
        for project in &self.projects {
            files.push(project.build_file.clone());
            files.push(project.dir.join("gradle.properties"));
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
        }
    }

    pub fn library(path: &str) -> Project {
        project(
            path,
            &["java"],
            &["assemble", "check", "classes", "clean", "test"],
        )
    }

    pub fn program(path: &str) -> Project {
        let mut project = library(path);
        project.plugins.push("application".into());
        project.tasks.insert("run".into());
        project
    }

    pub fn android(path: &str, plugin: &str) -> Project {
        let mut project = project(
            path,
            &[plugin],
            &[
                "assemble",
                "assembleDebug",
                "assembleRelease",
                "check",
                "clean",
                "test",
                "testDebugUnitTest",
            ],
        );
        if plugin.ends_with("application") {
            project.tasks.insert("installDebug".into());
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
