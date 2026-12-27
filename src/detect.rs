//! Finds tools that a build has set up, such as a formatter, and names a command
//! for each. `gradly setup` offers them.

use crate::parts::Parts;

/// A command worth adding to gradly.toml.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub name: &'static str,
    pub about: &'static str,
    pub body: Body,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    /// Gradle tasks, as gradlew takes them.
    Tasks(Vec<String>),
    /// Other gradly commands.
    Steps(Vec<String>),
}

impl Suggestion {
    /// What the command stands for, in a few words.
    pub fn does(&self) -> String {
        let (Body::Tasks(list) | Body::Steps(list)) = &self.body;
        let quoted: Vec<_> = list.iter().map(|item| format!("`{item}`")).collect();
        quoted.join(", ")
    }
}

enum Uses {
    /// The first of these that the build has: they do the same.
    First,
    /// All that the build has: each looks for something else.
    All,
}

struct Tool {
    name: &'static str,
    uses: Uses,
    /// A task, and what it does.
    tasks: &'static [(&'static str, &'static str)],
}

const LINT: &str = "Look for mistakes and bad style";
const DOCKER: &str = "Build the Docker image";
const COVERAGE: &str = "Report what the tests cover";

const TOOLS: [Tool; 10] = [
    Tool {
        name: "fmt",
        uses: Uses::First,
        tasks: &[
            ("spotlessApply", "Format the code"),
            ("ktlintFormat", "Format the code"),
            ("ktfmtFormat", "Format the code"),
            ("formatKotlin", "Format the code"),
            ("googleJavaFormat", "Format the code"),
        ],
    },
    Tool {
        name: "lint",
        uses: Uses::All,
        tasks: &[
            ("detekt", LINT),
            ("ktlintCheck", LINT),
            ("lintKotlin", LINT),
            ("checkstyleMain", LINT),
            ("pmdMain", LINT),
            ("spotbugsMain", LINT),
            // Android's own.
            ("lint", LINT),
        ],
    },
    Tool {
        name: "docker",
        uses: Uses::First,
        tasks: &[
            ("jibDockerBuild", DOCKER),
            ("bootBuildImage", DOCKER),
            ("dockerBuildImage", DOCKER),
            ("dockerBuild", DOCKER),
        ],
    },
    Tool {
        name: "coverage",
        uses: Uses::First,
        tasks: &[
            ("koverHtmlReport", COVERAGE),
            ("jacocoTestReport", COVERAGE),
        ],
    },
    Tool {
        name: "docs",
        uses: Uses::First,
        tasks: &[
            ("dokkaGenerate", "Write the API documentation"),
            ("dokkaHtmlMultiModule", "Write the API documentation"),
            ("dokkaHtml", "Write the API documentation"),
        ],
    },
    Tool {
        name: "publish-local",
        uses: Uses::First,
        tasks: &[(
            "publishToMavenLocal",
            "Publish to this computer's Maven repository",
        )],
    },
    Tool {
        name: "package",
        uses: Uses::First,
        tasks: &[
            (
                "packageDistributionForCurrentOS",
                "Make an installer for this system",
            ),
            ("shadowJar", "Make one jar with everything in it"),
            (
                "installDist",
                "Put the program and its start script in one folder",
            ),
        ],
    },
    Tool {
        // Not `bundle`: every Android app has a task of that name.
        name: "aab",
        uses: Uses::First,
        tasks: &[("bundleRelease", "Make the app bundle for Google Play")],
    },
    Tool {
        name: "outdated",
        uses: Uses::First,
        tasks: &[(
            "dependencyUpdates",
            "List dependencies with a newer version",
        )],
    },
    Tool {
        name: "api-dump",
        uses: Uses::First,
        tasks: &[
            ("apiDump", "Write down the public API"),
            ("updateKotlinAbi", "Write down the public API"),
            ("updateLegacyAbi", "Write down the public API"),
        ],
    },
];

/// The commands this build could have and does not have yet.
pub fn suggestions(parts: &Parts) -> Vec<Suggestion> {
    let model = parts.model;
    let mut found: Vec<Suggestion> = TOOLS
        .iter()
        .filter_map(|tool| {
            let mut present: Vec<_> = tool
                .tasks
                .iter()
                .filter(|(task, _)| model.projects.iter().any(|p| p.has(task)))
                .collect();
            if let Uses::First = tool.uses {
                present.truncate(1);
            }
            let (_, about) = present.first()?;
            // A task of that name is a command already, and a command would
            // hide it, unless it does that task's work as well.
            let taken = model.projects.iter().any(|p| p.has(tool.name));
            let covered = present.len() > 1 && present.iter().any(|(task, _)| *task == tool.name);
            if taken && !covered {
                return None;
            }
            let tasks = present
                .iter()
                .filter_map(|(task, _)| model.reference(task))
                .collect();
            Some(Suggestion {
                name: tool.name,
                about,
                body: Body::Tasks(tasks),
            })
        })
        .collect();

    let all = parts.all();
    let has = |task: &str| all.iter().any(|part| part.has(task));
    if has("check") && has("assemble") && !has("ci") {
        found.push(Suggestion {
            name: "ci",
            about: "Everything that must pass",
            body: Body::Steps(vec!["check".into(), "build".into()]),
        });
    }
    found.retain(|suggestion| !parts.config.commands.contains_key(suggestion.name));
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::model::Project;
    use crate::model::testing::*;
    use std::path::Path;

    fn found(projects: Vec<Project>, config: &str) -> Vec<(&'static str, String)> {
        let model = model(projects);
        let config = Config::parse(config).unwrap();
        let parts = Parts {
            model: &model,
            config: &config,
            cwd: Path::new("/"),
        };
        let found = suggestions(&parts);
        found.iter().map(|s| (s.name, s.does())).collect()
    }

    fn with(mut project: Project, tasks: &[&str]) -> Project {
        project.tasks.extend(tasks.iter().map(|t| (*t).to_owned()));
        project
    }

    #[test]
    fn finds_the_tools_of_a_build() {
        let tools = ["spotlessApply", "ktlintFormat", "publishToMavenLocal"];
        let found = found(
            vec![
                with(library(":core"), &tools),
                with(program(":server"), &["spotlessApply", "shadowJar"]),
            ],
            "",
        );
        assert_eq!(
            found,
            [
                ("fmt", "`spotlessApply`".to_owned()),
                ("publish-local", "`:core:publishToMavenLocal`".to_owned()),
                ("package", "`:server:shadowJar`".to_owned()),
                ("ci", "`check`, `build`".to_owned()),
            ]
        );
    }

    #[test]
    fn a_task_is_not_offered_under_its_own_name() {
        let names = |tasks: &[&str]| -> Vec<&str> {
            let found = found(vec![with(library(":a"), tasks)], "");
            found.iter().map(|(name, _)| *name).collect()
        };
        assert_eq!(names(&["lint"]), ["ci"]);
        assert_eq!(names(&["lint", "detekt"]), ["lint", "ci"]);
        // The build's own `docs` is something else.
        assert_eq!(names(&["docs", "dokkaGenerate"]), ["ci"]);
        assert!(names(&["ci"]).is_empty());
        assert_eq!(names(&["bundle", "bundleRelease"]), ["aab", "ci"]);
    }

    #[test]
    fn a_command_that_is_there_is_not_offered_again() {
        let config = "[commands.fmt]\ntasks = [\"x\"]\n[commands.ci]\nsteps = [\"check\"]";
        let build = vec![with(library(":a"), &["spotlessApply"])];
        assert!(found(build, config).is_empty());
    }
}
