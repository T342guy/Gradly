//! Runs gradly itself against a stand-in for gradlew, which writes down how it
//! was called and replays output recorded from Gradle 9.9.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const GRADLEW: &str = r#"#!/bin/sh
if [ -n "$GRADLY_MODEL_OUT" ]; then
    echo "model" >> calls.txt
    sed "s|@ROOT@|$PWD|g" model.json > "$GRADLY_MODEL_OUT"
    exit 0
fi
echo "$@" >> calls.txt
echo "$ANDROID_SERIAL" > serial.txt
case "$*" in *classes*) cat ok.txt; exit 0;; esac
sed "s|@ROOT@|$PWD|g" replay.txt >&$(cat stream.txt)
exit "$(cat code.txt)"
"#;

const ADB: &str = r#"#!/bin/sh
echo "$@" >> "$(dirname "$0")/adb.txt"
case "$*" in
    "devices -l") printf 'List of devices attached\nPHONE1 device model:Pixel_6\n\n' ;;
    *resolve-activity*org.demo.app.dev) printf 'priority=0\norg.demo.app.dev/org.demo.Main\n' ;;
    *resolve-activity*) echo 'No activity found' ;;
    *) echo "Starting: Intent" ;;
esac
"#;

struct Build {
    dir: tempfile::TempDir,
}

struct Ran {
    code: i32,
    out: String,
    err: String,
}

impl Build {
    fn new() -> Self {
        let build = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        let part = |path: &str, plugins: &str, tasks: &str| {
            let dir = path.replace(':', "/");
            let list = |s: &str| {
                let quoted: Vec<_> = s.split_whitespace().map(|w| format!("\"{w}\"")).collect();
                quoted.join(",")
            };
            format!(
                r#"{{"path":"{path}","name":"{}","dir":"@ROOT@{dir}","buildFile":"@ROOT@{dir}/build.gradle.kts",
                "buildDir":"@ROOT@{dir}/build","java":null,"plugins":[{}],"tasks":[{}]}}"#,
                path.rsplit(':').next().unwrap(),
                list(plugins),
                list(tasks)
            )
        };
        let usual = "assemble check classes clean test";
        let android = "assembleDebug assemble check clean installDebug testDebugUnitTest";
        let parts = [
            part(
                ":app",
                "java application",
                &format!("{usual} run hello bad"),
            ),
            part(":tools:jlib", "java", usual),
            part(":phone", "com.android.application", android),
            part(":keyboard", "com.android.application", android),
        ];
        let model = format!(
            r#"{{"gradle":"9.9.1","java":"25","javaHome":"/jdk","projects":[{}]}}"#,
            parts.join(",")
        );
        build.write("settings.gradle.kts", "include(\":app\", \":tools:jlib\")");
        build.write("model.json", &model);
        build.program("gradlew", GRADLEW);
        build.program("sdk/platform-tools/adb", ADB);
        build.write("ok.txt", &fixture("ok"));
        build.replay("ok", 0);
        build
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    fn write(&self, file: &str, text: &str) {
        let path = self.root().join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn program(&self, file: &str, text: &str) {
        self.write(file, text);
        let path = self.root().join(file);
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn read(&self, file: &str) -> String {
        fs::read_to_string(self.root().join(file)).unwrap_or_default()
    }

    /// What gradlew will print next, and how it ends.
    fn replay(&self, name: &str, code: i32) {
        self.write("replay.txt", &fixture(name));
        self.write("code.txt", &code.to_string());
        self.write("stream.txt", "1");
    }

    fn calls(&self) -> Vec<String> {
        self.read("calls.txt").lines().map(str::to_owned).collect()
    }

    fn gradly(&self, args: &[&str]) -> Ran {
        let output = Command::new(env!("CARGO_BIN_EXE_gradly"))
            .args(args)
            .current_dir(self.root())
            .env("XDG_CACHE_HOME", self.root().join("cache"))
            .env("ANDROID_HOME", self.root().join("sdk"))
            .env_remove("FORCE_COLOR")
            .env_remove("CLICOLOR_FORCE")
            .output()
            .unwrap();
        Ran {
            code: output.status.code().unwrap(),
            out: String::from_utf8(output.stdout).unwrap(),
            err: String::from_utf8(output.stderr).unwrap(),
        }
    }
}

fn fixture(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/fixtures/{name}.txt"));
    fs::read_to_string(path).unwrap()
}

#[track_caller]
fn has(text: &str, expected: &str) {
    assert!(text.contains(expected), "no {expected:?} in:\n{text}");
}

#[track_caller]
fn has_not(text: &str, unwanted: &str) {
    assert!(!text.contains(unwanted), "{unwanted:?} is in:\n{text}");
}

#[test]
fn a_build_is_one_line_when_all_is_well() {
    let build = Build::new();
    let ran = build.gradly(&["build", "app", "jlib"]);
    assert_eq!((ran.code, ran.out.as_str()), (0, ""));
    has(&ran.err, "Finished in ");
    has(&ran.err, "3 tasks");
    assert_eq!(
        build.calls(),
        [
            "model",
            "--console=plain :app:assemble :tools:jlib:assemble"
        ]
    );
}

#[test]
fn kotlin_errors_are_shown_once_with_their_source() {
    let build = Build::new();
    let source = "fun broken() {\n    val unused: String? = null\n    foo.bar()\n    val x: Int = \"a\"\n}\n";
    build.write("app/src/main/kotlin/Broken.kt", source);
    build.replay("kotlin_err", 1);
    let ran = build.gradly(&["build", "app"]);
    assert_eq!(ran.code, 1);
    has(
        &ran.err,
        "error: Unresolved reference 'foo'.\n --> app/src/main/kotlin/Broken.kt:3:5\n  |\n\
         3 |     foo.bar()\n  |     ^^^\n",
    );
    has(&ran.err, "error: could not compile app: 2 errors");
    has(&ran.err, "Failed in ");
    assert_eq!(ran.err.matches("Unresolved reference").count(), 1);
    has_not(&ran.err, "What went wrong");

    // Nothing is lost for good.
    let log = build.gradly(&["log"]);
    has(&log.out, "BuildToolsApiCompilationWork");
}

#[test]
fn java_errors_keep_their_notes() {
    let build = Build::new();
    let source = "public class Bad { int x() { return \"s\"; }\n  void y() { undefined(); }\n}\n";
    build.write("tools/jlib/src/main/java/Bad.java", source);
    build.replay("java_err", 1);
    let ran = build.gradly(&["build", "jlib"]);
    has(&ran.err, " --> tools/jlib/src/main/java/Bad.java:2:14\n");
    has(
        &ran.err,
        "2 |   void y() { undefined(); }\n  |              ^^^^^^^^^\n",
    );
    has(&ran.err, "= symbol:   method undefined()");
    has(&ran.err, "error: could not compile jlib: 2 errors");
}

#[test]
fn a_failure_gradly_does_not_know_is_shown_whole() {
    let build = Build::new();
    build.replay("unknown_failure", 1);
    let ran = build.gradly(&["bad"]);
    assert_eq!(ran.code, 1);
    has(&ran.err, "Execution failed for task ':app:bad'.");
    has(&ran.err, "> the disk is on fire");
    has(&ran.err, "> and so is the printer");
    has(&ran.err, "help: Buy a new disk.");
    has_not(&ran.err, "--stacktrace");
}

#[test]
fn failed_tests_come_from_the_result_files() {
    let build = Build::new();
    build.replay("test_fail", 1);
    // Without result files, Gradle's own lines are the best there is.
    let ran = build.gradly(&["test", "app"]);
    has(&ran.err, "FailTest > adds up FAILED");

    build.write(
        "app/build/test-results/test/TEST-FailTest.xml",
        r#"<testsuite><testcase name="works" classname="a.FailTest"/>
        <testcase name="adds up" classname="a.FailTest"><failure message="maths expected:&lt;3&gt;">x
	at a.FailTest.adds up(FailTest.kt:2)
	at org.junit.Assert.fail(Assert.java:89)</failure></testcase>
        <testcase name="boom" classname="a.FailTest"><failure message="boom">x</failure></testcase>
        </testsuite>"#,
    );
    let ran = build.gradly(&["test", "app"]);
    assert_eq!(ran.code, 1);
    has(&ran.err, "Tested app: 1 passed, 2 failed");
    has(
        &ran.err,
        "error: test failed: FailTest > adds up\n  maths expected:<3>\n  \
         at a.FailTest.adds up(FailTest.kt:2)\n",
    );
    has(&ran.err, "error: 2 tests failed in app");
    has_not(&ran.err, "adds up FAILED");
}

#[test]
fn a_tasks_own_output_goes_to_stdout() {
    let build = Build::new();
    build.replay("custom", 0);
    let ran = build.gradly(&["hello"]);
    assert_eq!(ran.out, "hello from a custom task\n");
    has(&ran.err, "Running app:hello");
    has_not(&ran.err, "configuration cache");
}

#[test]
fn gradle_is_asked_about_the_build_only_when_it_changed() {
    let build = Build::new();
    let asked = || build.calls().iter().filter(|c| *c == "model").count();
    build.gradly(&["build", "app"]);
    build.gradly(&["test", "app"]);
    assert_eq!(asked(), 1);
    // A typing mistake is not worth asking again; an unknown name is.
    has(&build.gradly(&["biuld"]).err, "did you mean `build`?");
    assert_eq!(asked(), 1);
    assert_eq!(build.gradly(&["zebra"]).code, 2);
    assert_eq!(asked(), 2);
    build.write("settings.gradle.kts", "// changed");
    build.gradly(&["build", "app"]);
    assert_eq!(asked(), 3);
}

#[test]
fn a_programs_exit_code_is_passed_on() {
    let build = Build::new();
    build.replay("program_failure", 1);
    build.write("stream.txt", "2");
    let ran = build.gradly(&["run", "app", "--", "a b"]);
    assert_eq!(ran.code, 3);
    has(&ran.err, "oops\n");
    has(&ran.err, "error: app ended with exit code 3");
    has_not(&ran.err, "What went wrong");
    let calls = build.calls();
    assert_eq!(calls[1], "--console=plain :app:classes");
    assert!(
        calls[2].ends_with(":app:run --args=\"a b\""),
        "{}",
        calls[2]
    );
}

#[test]
fn an_android_app_is_installed_and_opened() {
    let build = Build::new();
    let metadata = |id: &str| {
        format!(r#"{{"applicationId":"{id}","elements":[{{"outputFile":"x-debug.apk"}}]}}"#)
    };
    build.write(
        "phone/build/outputs/apk/debug/output-metadata.json",
        &metadata("org.demo.app.dev"),
    );
    build.write(
        "keyboard/build/outputs/apk/debug/output-metadata.json",
        &metadata("org.demo.keyboard"),
    );
    let ran = build.gradly(&["run", "phone"]);
    assert_eq!(ran.code, 0, "{}", ran.err);
    has(&ran.err, "Installed phone on PHONE1 (Pixel 6)");
    has(&ran.err, "Opened org.demo.app.dev");
    assert_eq!(build.read("serial.txt"), "PHONE1\n");
    has(
        &build.read("sdk/platform-tools/adb.txt"),
        "-s PHONE1 shell am start -n 'org.demo.app.dev/org.demo.Main'",
    );

    let ran = build.gradly(&["run", "keyboard"]);
    assert_eq!(ran.code, 0);
    has(&ran.err, "org.demo.keyboard has no screen to open");

    let before = build.calls().len();
    assert_eq!(build.gradly(&["run", "phone", "--device", "X"]).code, 2);
    assert_eq!(build.calls().len(), before, "built without a device");
}

#[test]
fn a_dry_run_runs_nothing() {
    let build = Build::new();
    let ran = build.gradly(&["-n", "test", "app", "--", "Pin"]);
    has(
        &ran.out,
        "./gradlew --console=plain :app:test --tests '*Pin*'\n",
    );
    assert_eq!(build.calls(), ["model"]);
}

#[test]
fn steps_stop_at_the_first_failure() {
    let build = Build::new();
    build.write(
        "gradly.toml",
        "[commands.ci]\nabout = \"All of it\"\nsteps = [\"bad\", \"build app\"]\n",
    );
    build.replay("unknown_failure", 1);
    assert_eq!(build.gradly(&["ci"]).code, 1);
    assert_eq!(build.calls(), ["model", "--console=plain :app:bad"]);
    has(&build.gradly(&["parts"]).out, "ci        All of it");
}

#[test]
fn a_mistake_in_the_config_is_explained() {
    let build = Build::new();
    build.write("gradly.toml", "[defaults]\nrnu = \"app\"\n");
    let ran = build.gradly(&["build"]);
    assert_eq!(ran.code, 2);
    has(&ran.err, "line 2");
    build.write("gradly.toml", "[parts]\nweb = \":sevrer\"\n");
    let ran = build.gradly(&["doctor"]);
    assert_eq!(ran.code, 1);
    has(&ran.err, "[parts] web");
}

#[test]
fn init_never_replaces_a_file() {
    let build = Build::new();
    assert_eq!(build.gradly(&["init"]).code, 0);
    let text = build.read("gradly.toml");
    has(&text, "[defaults]");
    let ran = build.gradly(&["init"]);
    assert_eq!(ran.code, 2);
    has(&ran.err, "already exists");
    assert_eq!(build.read("gradly.toml"), text);
}

#[test]
fn completion_never_starts_gradle() {
    let build = Build::new();
    let offers = |words: &[&str]| -> Vec<String> {
        let ran = build.gradly(&[&["__complete"], words].concat());
        let first = |line: &str| line.split('\t').next().unwrap().to_owned();
        ran.out.lines().map(first).collect()
    };
    assert_eq!(offers(&["bu"]), ["build"]);
    // From the settings file, then from what Gradle said.
    assert_eq!(offers(&["build", ""]), ["app", "tools/jlib"]);
    assert!(build.calls().is_empty());
    build.gradly(&["parts"]);
    assert_eq!(offers(&["build", ""]), ["app", "jlib", "keyboard", "phone"]);
    assert_eq!(offers(&["watch", "test", "j"]), ["jlib"]);
    assert_eq!(build.calls(), ["model"]);
}

#[test]
fn gradle_gets_everything_unchanged() {
    let build = Build::new();
    build.gradly(&["gradle", "-q", ":app:run", "--args=a b", "--help"]);
    assert_eq!(build.calls(), ["-q :app:run --args=a b --help"]);
}
