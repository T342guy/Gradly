//! Test results, from the XML files Gradle's test tasks write.

use std::path::Path;
use std::time::SystemTime;

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Results {
    pub passed: usize,
    pub skipped: usize,
    pub failures: Vec<Failure>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Failure {
    pub class: String,
    pub name: String,
    pub message: String,
    /// The part of the stack trace that is the user's own code.
    pub trace: Vec<String>,
}

impl Results {
    pub fn total(&self) -> usize {
        self.passed + self.skipped + self.failures.len()
    }

    /// Reads a task's results. `since` leaves out files from an earlier run.
    pub fn read(dir: &Path, since: Option<SystemTime>) -> Option<Self> {
        let mut files: Vec<_> = std::fs::read_dir(dir)
            .ok()?
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|e| e == "xml"))
            .filter(|path| {
                since.is_none_or(|since| {
                    std::fs::metadata(path)
                        .and_then(|m| m.modified())
                        .is_ok_and(|modified| modified >= since)
                })
            })
            .collect();
        files.sort();
        let mut results = Self::default();
        let mut any = false;
        for file in files {
            if let Ok(text) = std::fs::read_to_string(&file) {
                any |= results.add(&text);
            }
        }
        any.then_some(results)
    }

    fn add(&mut self, xml: &str) -> bool {
        let Ok(document) = roxmltree::Document::parse(xml) else {
            return false;
        };
        for case in document
            .descendants()
            .filter(|n| n.has_tag_name("testcase"))
        {
            let child = |name: &str| case.children().find(|n| n.has_tag_name(name));
            if let Some(failure) = child("failure").or_else(|| child("error")) {
                let attribute = |name: &str| case.attribute(name).unwrap_or_default().to_owned();
                let text = failure.text().unwrap_or_default();
                let message = failure
                    .attribute("message")
                    .or_else(|| text.lines().next())
                    .unwrap_or_default();
                self.failures.push(Failure {
                    class: attribute("classname"),
                    name: attribute("name"),
                    message: message.trim_end().to_owned(),
                    trace: own_trace(text),
                });
            } else if child("skipped").is_some() {
                self.skipped += 1;
            } else {
                self.passed += 1;
            }
        }
        true
    }
}

/// Code that is in every stack trace of a test and never the cause.
const FRAMEWORK: [&str; 13] = [
    "java.",
    "javax.",
    "jdk.",
    "sun.",
    "com.sun.",
    "org.junit.",
    "junit.",
    "org.gradle.",
    "org.opentest4j.",
    "worker.org.gradle.",
    "kotlin.",
    "kotlinx.coroutines.",
    "org.robolectric.",
];

fn own_trace(trace: &str) -> Vec<String> {
    const MOST: usize = 12;
    let mut own: Vec<String> = Vec::new();
    // The first line is the message, which is shown already.
    for line in trace.lines().skip(1) {
        let line = line.trim();
        if let Some(frame) = line.strip_prefix("at ") {
            // `java.base/java.lang...`, `app//org.example...`
            let code = frame.split('(').next().unwrap_or(frame);
            let code = code.rsplit('/').next().unwrap_or(code);
            if !FRAMEWORK.iter().any(|prefix| code.starts_with(prefix)) {
                own.push(line.to_owned());
            }
        } else if line.starts_with("Caused by: ") {
            own.push(line.to_owned());
        }
    }
    if own.len() > MOST {
        let more = own.len() - MOST;
        own.truncate(MOST);
        own.push(format!("... {more} more"));
    }
    own
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<testsuite name="FailTest" tests="3" skipped="1" failures="1" errors="0">
  <properties/>
  <testcase name="works" classname="a.FailTest" time="0.01"/>
  <testcase name="later" classname="a.FailTest" time="0"><skipped/></testcase>
  <testcase name="adds up" classname="a.FailTest" time="0.011">
    <failure message="java.lang.AssertionError: maths expected:&lt;3&gt; but was:&lt;2&gt;" type="java.lang.AssertionError">java.lang.AssertionError: maths expected:&lt;3&gt; but was:&lt;2&gt;
	at org.junit.Assert.fail(Assert.java:89)
	at kotlin.test.AssertionsKt.assertEquals(Unknown Source)
	at app//a.FailTest.adds up(FailTest.kt:2)
	at java.base/java.lang.reflect.Method.invoke(Method.java:565)
Caused by: java.lang.IllegalStateException: boom
	at a.Thing.go(Thing.kt:9)
</failure>
  </testcase>
  <system-out><![CDATA[some output]]></system-out>
</testsuite>"#;

    #[test]
    fn reads_results() {
        let mut results = Results::default();
        assert!(results.add(XML));
        assert_eq!(
            (results.passed, results.skipped, results.total()),
            (1, 1, 3)
        );
        let failure = &results.failures[0];
        assert_eq!(failure.name, "adds up");
        assert!(failure.message.ends_with("expected:<3> but was:<2>"));
        assert_eq!(
            failure.trace,
            [
                "at app//a.FailTest.adds up(FailTest.kt:2)",
                "Caused by: java.lang.IllegalStateException: boom",
                "at a.Thing.go(Thing.kt:9)",
            ]
        );
    }

    #[test]
    fn leaves_out_results_from_before() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("TEST-a.xml"), XML).unwrap();
        assert!(Results::read(dir.path(), None).is_some());
        let later = SystemTime::now() + std::time::Duration::from_secs(60);
        assert!(Results::read(dir.path(), Some(later)).is_none());
        assert!(Results::read(&dir.path().join("none"), None).is_none());
    }
}
