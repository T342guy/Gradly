//! Errors gradly itself reports, as opposed to the ones Gradle does.

use std::fmt::{self, Display};

pub type Result<T> = std::result::Result<T, Error>;

/// Gradle fails with 1, so gradly's own errors use another code.
pub const EXIT_USAGE: u8 = 2;

#[derive(Debug)]
pub struct Error {
    pub message: String,
    pub help: Vec<String>,
    /// A name was not found. The cached model may be out of date, so this is
    /// worth one more try with a fresh one.
    pub not_found: bool,
    /// Everything there is to say is already on the screen.
    pub silent: bool,
    pub code: u8,
}

impl Error {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            help: Vec::new(),
            not_found: false,
            silent: false,
            code: EXIT_USAGE,
        }
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self {
            not_found: true,
            ..Self::new(message)
        }
    }

    pub fn silent(code: u8) -> Self {
        Self {
            silent: true,
            code,
            ..Self::new("")
        }
    }

    pub fn help(mut self, help: impl Into<String>) -> Self {
        self.help.push(help.into());
        self
    }

    /// Offers a name that is known. It is almost certainly what was meant, so
    /// there is no need to ask Gradle again.
    pub fn did_you_mean(mut self, name: &str) -> Self {
        self.not_found = false;
        self.help(format!("did you mean `{name}`?"))
    }
}

impl Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// "Did you mean" for a mistyped name.
pub fn closest<'a>(name: &str, known: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let lower = name.to_lowercase();
    known
        .into_iter()
        .map(|candidate| {
            let score = strsim::jaro_winkler(&lower, &candidate.to_lowercase());
            (candidate, score)
        })
        .filter(|(_, score)| *score > 0.84)
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(candidate, _)| candidate)
}

#[cfg(test)]
mod tests {
    use super::closest;

    #[test]
    fn suggests_only_close_names() {
        let known = ["build", "test", "server", "simphone"];
        assert_eq!(closest("biuld", known), Some("build"));
        assert_eq!(closest("Sever", known), Some("server"));
        assert_eq!(closest("zebra", known), None);
    }
}
