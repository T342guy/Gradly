//! Finds the Gradle build and its `gradly.toml` from wherever gradly is started.

use std::path::{Component, Path, PathBuf};

use crate::config::{self, Config};
use crate::error::{Error, Result};

#[derive(Debug)]
pub struct Location {
    /// The folder with the settings file and, usually, `gradlew`.
    pub root: PathBuf,
    /// The folder where `gradly.toml` is, or would go.
    pub config_dir: PathBuf,
    pub has_config: bool,
    pub config: Config,
}

pub fn locate(cwd: &Path) -> Result<Location> {
    let mut build: Option<PathBuf> = None;
    let mut top = cwd;
    for dir in cwd.ancestors() {
        top = dir;
        let config_file = dir.join(config::FILE_NAME);
        if config_file.is_file() {
            let config = Config::read(&config_file)?;
            let root = configured_root(dir, &config, build.as_deref())?;
            // A gradly.toml further up may be for another build than the one
            // we are in.
            if build.as_ref().is_none_or(|found| same(found, &root)) {
                return Ok(Location {
                    root,
                    config_dir: dir.to_owned(),
                    has_config: true,
                    config,
                });
            }
        }
        if build.is_none() && is_build(dir) {
            build = Some(dir.to_owned());
        }
        if dir.join(".git").exists() {
            break;
        }
    }

    let (root, config_dir) = match build {
        Some(root) => (root.clone(), root),
        None => {
            // Not in a repository: looking below `/` would make no sense.
            let above = if top.join(".git").exists() { top } else { cwd };
            (one_level_down(above)?, above.to_owned())
        }
    };
    Ok(Location {
        root,
        config_dir,
        has_config: false,
        config: Config::default(),
    })
}

fn configured_root(dir: &Path, config: &Config, inside: Option<&Path>) -> Result<PathBuf> {
    if let Some(root) = &config.root {
        let root = normalize(&dir.join(root));
        if !is_build(&root) {
            return Err(Error::new(format!(
                "{} sets root = {:?}, but there is no Gradle build there",
                dir.join(config::FILE_NAME).display(),
                config.root.as_ref().unwrap(),
            )));
        }
        return Ok(root);
    }
    if is_build(dir) {
        return Ok(dir.to_owned());
    }
    match inside {
        Some(build) => Ok(build.to_owned()),
        None => one_level_down(dir),
    }
}

/// The folder with the wrapper for a build. A build inside another one, such as
/// `build-logic`, has none of its own, so the folders above are searched too, but
/// never outside the repository.
pub fn wrapper_dir(root: &Path) -> Option<&Path> {
    let name = wrapper_name();
    if root.join(name).is_file() {
        return Some(root);
    }
    let top = root.ancestors().find(|dir| dir.join(".git").exists())?;
    root.ancestors()
        .take_while(|dir| dir.starts_with(top))
        .find(|dir| dir.join(name).is_file())
}

pub fn wrapper_name() -> &'static str {
    if cfg!(windows) {
        "gradlew.bat"
    } else {
        "gradlew"
    }
}

fn is_build(dir: &Path) -> bool {
    let has = |name: &str| dir.join(name).is_file();
    has("settings.gradle.kts")
        || has("settings.gradle")
        || (has("gradlew") && (has("build.gradle.kts") || has("build.gradle")))
}

fn one_level_down(dir: &Path) -> Result<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| Error::new(format!("could not read {}: {e}", dir.display())))?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| path.is_dir() && is_build(path))
        .collect();
    found.sort();
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => Err(Error::new(format!(
            "there is no Gradle build in {} or above it",
            dir.display()
        ))
        .help("a Gradle build has a settings.gradle or settings.gradle.kts file")),
        _ => {
            let names: Vec<_> = found
                .iter()
                .filter_map(|path| path.file_name())
                .map(|name| name.to_string_lossy())
                .collect();
            Err(Error::new(format!(
                "there are several Gradle builds in {}: {}",
                dir.display(),
                names.join(", ")
            ))
            .help("go into one of them, or set `root` in a gradly.toml here"))
        }
    }
}

fn same(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Removes `.` and `..` without following links, so paths stay as the user knows them.
pub fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{locate, wrapper_dir, wrapper_name};
    use std::fs;
    use std::path::Path;

    fn write(root: &Path, file: &str, text: &str) {
        let path = root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join(".git")).unwrap();
        dir
    }

    #[test]
    fn finds_the_build_from_a_subfolder() {
        let repo = repo();
        write(repo.path(), "settings.gradle.kts", "");
        write(repo.path(), "server/src/Main.kt", "");
        let found = locate(&repo.path().join("server/src")).unwrap();
        assert_eq!(found.root, repo.path());
        assert!(!found.has_config);
    }

    #[test]
    fn finds_a_nested_build_from_the_top_and_from_a_sibling() {
        let repo = repo();
        write(repo.path(), "android/settings.gradle.kts", "");
        write(repo.path(), "desktop/Cargo.toml", "");
        for cwd in [repo.path().to_owned(), repo.path().join("desktop")] {
            assert_eq!(locate(&cwd).unwrap().root, repo.path().join("android"));
        }
    }

    #[test]
    fn a_config_above_the_build_is_used_inside_it() {
        let repo = repo();
        write(repo.path(), "gradly.toml", "root = \"./android\"");
        write(repo.path(), "android/settings.gradle.kts", "");
        write(repo.path(), "android/core/x", "");
        let found = locate(&repo.path().join("android/core")).unwrap();
        assert!(found.has_config);
        assert_eq!(found.config_dir, repo.path());
        assert_eq!(found.root, repo.path().join("android"));
    }

    #[test]
    fn a_config_for_another_build_is_not_used() {
        let repo = repo();
        write(repo.path(), "gradly.toml", "root = \"one\"");
        write(repo.path(), "one/settings.gradle", "");
        write(repo.path(), "two/settings.gradle", "");
        let found = locate(&repo.path().join("two")).unwrap();
        assert!(!found.has_config);
        assert_eq!(found.root, repo.path().join("two"));
    }

    #[test]
    fn does_not_choose_between_several_builds() {
        let repo = repo();
        write(repo.path(), "one/settings.gradle", "");
        write(repo.path(), "two/settings.gradle", "");
        let error = locate(repo.path()).unwrap_err();
        assert!(error.message.contains("one, two"), "{}", error.message);
    }

    #[test]
    fn a_build_inside_another_uses_the_wrapper_above() {
        let repo = repo();
        let inner = repo.path().join("build-logic");
        write(&inner, "settings.gradle", "");
        assert_eq!(wrapper_dir(&inner), None);
        write(repo.path(), wrapper_name(), "");
        assert_eq!(wrapper_dir(&inner), Some(repo.path()));
        write(&inner, wrapper_name(), "");
        assert_eq!(wrapper_dir(&inner), Some(inner.as_path()));
        // A wrapper above the repository is someone else's.
        fs::create_dir_all(repo.path().join("other/.git")).unwrap();
        assert_eq!(wrapper_dir(&repo.path().join("other")), None);
    }

    #[test]
    fn says_when_there_is_no_build() {
        assert!(locate(repo().path()).is_err());
    }
}
