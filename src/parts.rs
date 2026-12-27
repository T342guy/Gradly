//! Turns the names people type into Gradle projects.

use std::path::{Path, PathBuf};

use crate::config::Config;
use crate::error::{Error, Result, closest};
use crate::locate::normalize;
use crate::model::{Model, Project};

pub struct Parts<'a> {
    pub model: &'a Model,
    pub config: &'a Config,
    pub cwd: &'a Path,
}

impl<'a> Parts<'a> {
    pub fn all(&self) -> Vec<&'a Project> {
        self.model
            .projects
            .iter()
            .filter(|p| !p.is_group())
            .collect()
    }

    /// The parts a name stands for: one, or every part of a group.
    pub fn find(&self, name: &str) -> Result<Vec<&'a Project>> {
        let project = if name == "." {
            self.here()?
        } else {
            self.find_project(name)?
        };
        if !project.is_group() {
            return Ok(vec![project]);
        }
        let below = if project.path == ":" {
            ":".to_owned()
        } else {
            format!("{}:", project.path)
        };
        let parts: Vec<_> = self
            .all()
            .into_iter()
            .filter(|p| p.path.starts_with(&below))
            .collect();
        if parts.is_empty() {
            return Err(Error::not_found(format!("`{name}` has no parts in it")));
        }
        Ok(parts)
    }

    /// Several names, without repeats, in the build's own order.
    pub fn find_all(&self, names: &[String]) -> Result<Vec<&'a Project>> {
        let mut found = Vec::new();
        for name in names {
            found.extend(self.find(name)?);
        }
        Ok(self
            .all()
            .into_iter()
            .filter(|part| found.iter().any(|f| f.path == part.path))
            .collect())
    }

    /// The project the current folder is in.
    fn here(&self) -> Result<&'a Project> {
        let cwd = real(self.cwd);
        self.model
            .projects
            .iter()
            .filter(|p| cwd.starts_with(real(&p.dir)))
            .max_by_key(|p| real(&p.dir).components().count())
            .ok_or_else(|| Error::new("this folder is not in a part of the build"))
    }

    fn find_project(&self, name: &str) -> Result<&'a Project> {
        if let Some(path) = self.config.parts.get(name) {
            return self.model.project(&colons(path)).ok_or_else(|| {
                Error::not_found(format!(
                    "gradly.toml says `{name}` is {path}, but the build has no such part"
                ))
            });
        }
        // `./demo` and `../core` are folders, as a shell would write them.
        if ["./", "../"].iter().any(|start| name.starts_with(start)) || name == ".." {
            let dir = real(&normalize(&self.cwd.join(name)));
            let found = self.model.projects.iter().find(|p| real(&p.dir) == dir);
            return found.ok_or_else(|| {
                Error::not_found(format!("the folder `{name}` is not a part of the build"))
                    .help("`gradly parts` lists the parts")
            });
        }
        let path = colons(name);
        if let Some(project) = self.model.project(&path) {
            return Ok(project);
        }
        let matches: Vec<_> = self
            .model
            .projects
            .iter()
            .filter(|p| p.path.ends_with(&path) || is_root_called(p, name))
            .collect();
        match matches.as_slice() {
            [project] => Ok(project),
            [] => Err(self.unknown(name)),
            several => {
                let names: Vec<_> = several.iter().map(|p| self.label(p)).collect();
                Err(Error::new(format!("`{name}` could be more than one part"))
                    .help(format!("use one of: {}", names.join(", "))))
            }
        }
    }

    fn unknown(&self, name: &str) -> Error {
        let labels: Vec<String> = self.names();
        let error = Error::not_found(format!("there is no part called `{name}`"));
        match closest(name, labels.iter().map(String::as_str)) {
            Some(close) => error.did_you_mean(close),
            None => error.help("`gradly parts` lists them"),
        }
    }

    /// Every name worth suggesting: parts, groups, and names from the config.
    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.config.parts.keys().cloned().collect();
        for project in &self.model.projects {
            if project.path != ":" || !project.is_group() {
                names.push(self.label(project));
            }
        }
        names.sort();
        names.dedup();
        names
    }

    /// The shortest name that means only this part.
    pub fn label(&self, project: &Project) -> String {
        if let Some((name, _)) = self
            .config
            .parts
            .iter()
            .find(|(_, path)| colons(path) == project.path)
        {
            return name.clone();
        }
        if project.path == ":" {
            let suffix = colons(&project.name);
            let clash = self
                .model
                .projects
                .iter()
                .any(|p| p.path.ends_with(&suffix));
            return if clash { ":" } else { &project.name }.to_owned();
        }
        let last = project.path.rsplit(':').next().unwrap_or(&project.path);
        let suffix = format!(":{last}");
        let clashes = self
            .model
            .projects
            .iter()
            .filter(|p| p.path.ends_with(&suffix) || is_root_called(p, last))
            .count();
        if clashes == 1 && !self.config.parts.contains_key(last) {
            last.to_owned()
        } else {
            slashes(&project.path)
        }
    }
}

fn real(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_owned())
}

/// The root project has no name in its path. If it holds no code its name means
/// nothing to anyone.
fn is_root_called(project: &Project, name: &str) -> bool {
    project.path == ":" && project.name == name && !project.is_group()
}

/// `samples/demo`, `samples:demo` and `:samples:demo` are the same part.
fn colons(name: &str) -> String {
    let name = name.replace(['/', '\\'], ":");
    format!(":{}", name.trim_matches(':'))
}

pub fn slashes(path: &str) -> String {
    path.trim_start_matches(':').replace(':', "/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testing::*;

    fn check(config: &str, test: impl Fn(&Parts)) {
        let model = model(vec![
            project(":", &[], &["help"]),
            library(":core"),
            program(":server"),
            project(":samples", &[], &["help"]),
            program(":samples:demo"),
            android(":samples:app", "com.android.application"),
            android(":app", "com.android.application"),
            library(":legacy:core"),
        ]);
        let config = Config::parse(config).unwrap();
        test(&Parts {
            model: &model,
            config: &config,
            cwd: Path::new("/work/samples/demo/src"),
        });
    }

    fn paths(parts: Result<Vec<&Project>>) -> Vec<String> {
        parts.unwrap().iter().map(|p| p.path.clone()).collect()
    }

    #[test]
    fn a_part_has_several_names() {
        check("[parts]\nshow = \"samples/demo\"", |parts| {
            for name in [
                "demo",
                "samples/demo",
                "samples:demo",
                ":samples:demo",
                "show",
                ".",
            ] {
                assert_eq!(paths(parts.find(name)), [":samples:demo"], "{name}");
            }
        });
    }

    #[test]
    fn a_full_path_wins_over_a_last_name() {
        check("", |parts| {
            assert_eq!(paths(parts.find("core")), [":core"]);
            assert_eq!(paths(parts.find("legacy/core")), [":legacy:core"]);
        });
    }

    #[test]
    fn a_folder_is_a_part_as_seen_from_here() {
        check("", |parts| {
            // From /work/samples/demo/src.
            assert_eq!(paths(parts.find("../../app")), [":samples:app"]);
            assert_eq!(paths(parts.find("..")), [":samples:demo"]);
            assert_eq!(paths(parts.find("../../../server/")), [":server"]);
            assert!(parts.find("./server").is_err());
        });
    }

    #[test]
    fn a_group_is_every_part_in_it() {
        check("", |parts| {
            assert_eq!(
                paths(parts.find("samples")),
                [":samples:demo", ":samples:app"]
            );
            assert_eq!(parts.find(":").unwrap().len(), parts.all().len());
        });
    }

    #[test]
    fn several_names_give_each_part_once() {
        check("", |parts| {
            let names = ["demo", "samples", "core"].map(String::from);
            assert_eq!(
                paths(parts.find_all(&names)),
                [":core", ":samples:demo", ":samples:app"]
            );
        });
    }

    #[test]
    fn a_wrong_name_gets_a_suggestion() {
        check("", |parts| {
            let error = parts.find("sevrer").unwrap_err();
            assert!(!error.not_found);
            assert_eq!(error.help, ["did you mean `server`?"]);
            assert!(parts.find("zebra").unwrap_err().not_found);
        });
    }

    #[test]
    fn never_guesses_between_parts() {
        let model = model(vec![library(":a:util"), library(":b:util")]);
        let config = Config::default();
        let parts = Parts {
            model: &model,
            config: &config,
            cwd: Path::new("/"),
        };
        let error = parts.find("util").unwrap_err();
        assert_eq!(error.help, ["use one of: a/util, b/util"]);
        assert_eq!(parts.label(&model.projects[0]), "a/util");
    }

    #[test]
    fn a_root_project_has_its_own_name_unless_a_part_has_it() {
        let config = Config::default();
        for (below, label) in [(":core", "demo"), (":demo", ":")] {
            let model = model(vec![library(":"), library(below)]);
            let parts = Parts {
                model: &model,
                config: &config,
                cwd: Path::new("/"),
            };
            assert_eq!(parts.label(&model.projects[0]), label);
            assert_eq!(paths(parts.find(label)), [":"]);
        }
    }

    #[test]
    fn labels_are_short_but_never_ambiguous() {
        check("[parts]\nweb = \":server\"", |parts| {
            let label = |path| parts.label(parts.model.project(path).unwrap());
            assert_eq!(label(":server"), "web");
            assert_eq!(label(":samples:demo"), "demo");
            assert_eq!(label(":samples:app"), "samples/app");
            assert_eq!(label(":core"), "core");
            assert_eq!(label(":legacy:core"), "legacy/core");
        });
    }
}
