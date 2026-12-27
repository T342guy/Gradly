//! Writes a `gradly.toml` to start from.

use std::fmt::Write;
use std::io::Write as _;

use crate::config::{self, Config};
use crate::error::{Error, Result};
use crate::locate::Location;
use crate::output::ui::{self, GOOD};
use crate::parts::Parts;

pub fn write(location: &Location, parts: &Parts) -> Result<()> {
    create(location, &starter(location, parts), parts)
}

/// Never replaces a file, even one made since we looked.
pub fn create(location: &Location, text: &str, parts: &Parts) -> Result<()> {
    let path = location.config_dir.join(config::FILE_NAME);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                Error::new(format!("{} already exists", path.display()))
            } else {
                Error::new(format!("could not write {}: {e}", path.display()))
            }
        })?;
    file.write_all(text.as_bytes())
        .map_err(|e| Error::new(format!("could not write {}: {e}", path.display())))?;
    ui::status(GOOD, "Created", &ui::short(&path, parts.cwd));
    Ok(())
}

/// The line that says where the build is, if it is not beside the file.
pub fn root(location: &Location) -> String {
    match location.root.strip_prefix(&location.config_dir) {
        Ok(below) if !below.as_os_str().is_empty() => {
            let below = below.display().to_string().replace('\\', "/");
            format!(
                "\n# Where the Gradle build is, from here.\nroot = {}\n",
                quoted(&below)
            )
        }
        _ => String::new(),
    }
}

/// Text as TOML writes it.
pub fn quoted(text: &str) -> String {
    toml::Value::from(text).to_string()
}

fn starter(location: &Location, parts: &Parts) -> String {
    let mut out = String::from(
        "# Settings for gradly. Everything here is optional.\n\
         # `gradly parts` lists the parts, and the commands made below.\n",
    );
    out += &root(location);

    let all = parts.all();
    let can_run: Vec<String> = all
        .iter()
        .filter(|p| p.can_run())
        .map(|p| parts.label(p))
        .collect();
    let example = all.first().map_or("app".into(), |p| parts.label(p));
    let example_path = all.first().map_or(":app", |p| p.path.as_str());

    out += "\n[defaults]\n";
    match can_run.as_slice() {
        [] => {}
        [only] => {
            let _ = writeln!(out, "# run = {only:?}");
        }
        several => {
            let _ = writeln!(
                out,
                "# What `gradly run` starts. One of: {}\n# run = {:?}",
                several.join(", "),
                several[0]
            );
        }
    }
    let _ = write!(
        out,
        "# What `gradly build` builds, if not everything. Also: test, check, clean.\n\
         # build = [{example:?}]\n\
         \n[parts]\n\
         # Your own short names.\n\
         # short = {example_path:?}\n\
         \n# A new command: `gradly ci` does these in order.\n\
         # [commands.ci]\n\
         # about = \"Everything that must pass\"\n\
         # steps = [\"check\", \"build\"]\n\
         \n# Gradle tasks under one name.\n\
         # [commands.publish]\n\
         # tasks = [\"publishToMavenLocal\"]\n"
    );
    if let Some(program) = all.iter().find(|p| !p.run_tasks().is_empty()) {
        let _ = write!(
            out,
            "\n# A program with arguments that are always the same.\n\
             # [commands.start]\n\
             # run = {:?}\n\
             # args = [\"--port\", \"8080\"]\n\
             # env = {{ FORCE_COLOR = \"1\" }}\n",
            parts.label(program)
        );
    }
    out += "\n# Changes a built-in command. {part} is filled in for each part.\n\
            # [commands.build]\n\
            # tasks = [\"{part}:build\"]\n";
    debug_assert!(Config::parse(&out).is_ok(), "{out}");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testing::*;
    use std::path::Path;

    #[test]
    fn the_starter_is_valid_with_and_without_its_comments() {
        let model = model(vec![library(":core"), program(":server"), program(":cli")]);
        let config = Config::default();
        let parts = Parts {
            model: &model,
            config: &config,
            cwd: Path::new("/"),
        };
        let location = Location {
            root: "/repo/android".into(),
            config_dir: "/repo".into(),
            has_config: false,
            config: Config::default(),
        };
        let text = starter(&location, &parts);
        assert_eq!(
            Config::parse(&text).unwrap().root.as_deref(),
            Some(Path::new("android"))
        );
        // Every example works once its `# ` is taken away.
        let examples: String = text
            .lines()
            .map(|line| match line.strip_prefix("# ") {
                Some(code) if code.contains(" = ") || code.starts_with('[') => code,
                _ => line,
            })
            .collect::<Vec<_>>()
            .join("\n");
        let config = Config::parse(&examples).unwrap();
        assert_eq!(config.defaults.run.as_deref(), Some("server"));
        assert_eq!(config.commands.len(), 4);
    }
}
