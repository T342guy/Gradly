//! Runs gradly itself against a stand-in for gradlew, which writes down how it
//! was called and replays output recorded from Gradle 9.9.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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
        let part = |path: &str, plugins: &str, tasks: &str, runs: &str, tests: &str| {
            let dir = path.replace(':', "/");
            let list = |s: &str| {
                let quoted: Vec<_> = s.split_whitespace().map(|w| format!("\"{w}\"")).collect();
                quoted.join(",")
            };
            format!(
                r#"{{"path":"{path}","name":"{}","dir":"@ROOT@{dir}","buildFile":"@ROOT@{dir}/build.gradle.kts",
                "buildDir":"@ROOT@{dir}/build","java":null,"plugins":[{}],"tasks":[{}],
                "runs":[{}],"tests":[{}]}}"#,
                path.rsplit(':').next().unwrap(),
                list(plugins),
                list(&format!("{tasks} {runs} {tests}")),
                list(runs),
                list(tests)
            )
        };
        let usual = "assemble check classes clean";
        let android = "assembleDebug assemble check clean installDebug";
        let app = "com.android.application";
        let parts = [
            part(
                ":app",
                "java application",
                &format!("{usual} hello bad spotlessApply"),
                "run",
                "test",
            ),
            part(":tools:jlib", "java", usual, "", "test"),
            part(":phone", app, android, "", "testDebugUnitTest"),
            part(":keyboard", app, android, "", "testDebugUnitTest"),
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

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_gradly"));
        command
            .args(args)
            .current_dir(self.root())
            .stdin(Stdio::null())
            .env("HOME", self.root().join("home"))
            .env("SHELL", "/bin/bash")
            .env("XDG_CACHE_HOME", self.root().join("cache"))
            .env("ANDROID_HOME", self.root().join("sdk"))
            .env_remove("GRADLE_USER_HOME")
            .env_remove("FORCE_COLOR")
            .env_remove("CLICOLOR_FORCE");
        command
    }

    fn gradly(&self, args: &[&str]) -> Ran {
        Self::ran(&mut self.command(args))
    }

    fn ran(command: &mut Command) -> Ran {
        let output = command.output().unwrap();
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

#[test]
fn a_property_before_watch_is_no_crash() {
    let build = Build::new();
    let ran = build.gradly(&["-n", "-P", "a=1", "watch", "test", "app"]);
    assert_eq!(ran.code, 0, "{}", ran.err);
    has(
        &ran.out,
        "./gradlew --console=plain --continuous :app:test -Pa=1\n",
    );
}

#[test]
fn a_closed_pipe_is_no_crash() {
    let build = Build::new();
    build.gradly(&["parts"]);
    build.replay("custom", 0);
    for args in [
        &["parts"] as &[&str],
        &["hello"],
        &["completions", "bash"],
        &["-n", "build"],
    ] {
        let closed = || {
            let (reader, writer) = std::io::pipe().unwrap();
            drop(reader);
            writer
        };
        let ran = Build::ran(build.command(args).stdout(closed()));
        assert_eq!(ran.code, 0, "{args:?}: {}", ran.err);
        has_not(&ran.err, "panicked");
        // `2>&1 | head -1` closes both.
        let ran = Build::ran(build.command(args).stdout(closed()).stderr(closed()));
        assert_eq!(ran.code, 0, "{args:?}");
    }
}

#[test]
fn help_needs_no_build() {
    let build = Build::new();
    let nowhere = tempfile::tempdir().unwrap();
    let ran = Build::ran(build.command(&["help"]).current_dir(nowhere.path()));
    assert_eq!(ran.code, 0, "{}", ran.err);
    has(&ran.out, "Usage: gradly");
    has(&build.gradly(&["help", "test"]).out, "FILTER");
    assert!(build.calls().is_empty());
}

#[test]
fn each_part_that_fails_has_its_own_count() {
    let build = Build::new();
    build.replay("two_compile_failures", 1);
    let ran = build.gradly(&["build", "app", "jlib", "--keep-going"]);
    has(&ran.err, "error: could not compile app: 1 error\n");
    has(&ran.err, "error: could not compile jlib: 2 errors\n");
    has(&build.calls()[1], "--continue");
}

#[test]
fn the_end_of_watching_repeats_nothing() {
    let build = Build::new();
    build.replay("watch", 0);
    let ran = build.gradly(&["watch", "build", "app"]);
    assert_eq!(ran.code, 0);
    has(&ran.err, "Watching for changes");
    assert_eq!(ran.err.matches("Finished").count(), 1, "{}", ran.err);
}

#[test]
fn a_build_inside_another_uses_the_gradlew_above() {
    let build = Build::new();
    build.write(".git/HEAD", "");
    build.write("build-logic/settings.gradle", "");
    let inner = build.root().join("build-logic");
    let ran = Build::ran(build.command(&["-v", "gradle", "help"]).current_dir(&inner));
    has(&ran.err, "../gradlew help");
    assert_eq!(build.read("build-logic/calls.txt"), "help\n");
}

#[test]
fn the_sdk_in_local_properties_wins() {
    let build = Build::new();
    has(&build.gradly(&["doctor"]).err, "/sdk\n");
    let other = build.root().join("other-sdk");
    fs::create_dir(&other).unwrap();
    build.write(
        "local.properties",
        &format!("sdk.dir={}\n", other.display()),
    );
    has(&build.gradly(&["doctor"]).err, "/other-sdk\n");
}

#[test]
fn the_default_part_is_marked_however_it_is_written() {
    let build = Build::new();
    for name in ["app", ":app", "app:run"] {
        build.write("gradly.toml", &format!("[defaults]\nrun = \"{name}\"\n"));
        let ran = build.gradly(&["parts"]);
        has(&ran.out, "(`gradly run` starts it)");
        assert_eq!(ran.out.matches("starts it").count(), 1, "{name}");
        has(&build.gradly(&["doctor"]).err, "gradly.toml is valid");
    }
}

#[test]
fn doctor_knows_when_java_is_too_new() {
    let build = Build::new();
    let java = "#!/bin/sh\necho 'openjdk version \"25.0.1\" 2025-10-21' >&2\n";
    build.program("jdk/bin/java", java);
    build.write("gradle/wrapper/gradle-wrapper.jar", "");
    let doctor = |gradle: &str| {
        let url = format!("distributionUrl=https\\://x/gradle-{gradle}-bin.zip\n");
        build.write("gradle/wrapper/gradle-wrapper.properties", &url);
        let jdk = build.root().join("jdk");
        Build::ran(build.command(&["doctor"]).env("JAVA_HOME", jdk))
    };
    let ran = doctor("8.10.2");
    assert_eq!(ran.code, 1);
    has(
        &ran.err,
        "too new for Gradle 8.10, which runs on Java 23 at most",
    );
    has(&ran.err, "Gradle 9.1 or newer");
    assert_eq!(doctor("9.9.4").code, 0);
    // The build can ask for another Java than the one that starts gradlew.
    build.write(
        "gradle/gradle-daemon-jvm.properties",
        "toolchainVersion=21\n",
    );
    let ran = doctor("8.10.2");
    assert_eq!(ran.code, 0, "{}", ran.err);
    has(&ran.err, "Java 21, asked for in gradle/gradle-daemon-jvm");
}

#[test]
fn a_filter_has_to_match_somewhere() {
    let build = Build::new();
    build.write("replay.txt", "> Task :app:test\n\nBUILD SUCCESSFUL in 1s\n");
    // Where the results are is not known, so nothing can be said about them.
    let ran = build.gradly(&["test", "--", "Pin"]);
    assert_eq!(ran.code, 0, "{}", ran.err);
    has(
        &build.calls()[1],
        "filter.init.gradle :app:test --tests *Pin* ",
    );

    let results = "app/build/test-results/test";
    fs::create_dir_all(build.root().join(results)).unwrap();
    let ran = build.gradly(&["test", "--", "Pin"]);
    assert_eq!(ran.code, 1);
    has(&ran.err, "error: no test matches the filter in any part");

    let passed = "<testsuite><testcase name=\"works\" classname=\"a.Pin\"/></testsuite>";
    build.write(&format!("{results}/TEST-a.xml"), passed);
    let ran = build.gradly(&["test", "--", "Pin"]);
    assert_eq!(ran.code, 0, "{}", ran.err);
    has(&ran.err, "Tested app: 1 passed");
}

#[test]
fn steps_go_on_if_they_are_told_to() {
    let build = Build::new();
    build.write(
        "gradly.toml",
        "[commands.check]\nsteps = [\"bad\", \"build app -Pa=1\"]\n",
    );
    build.replay("unknown_failure", 7);
    assert_eq!(build.gradly(&["check", "--keep-going"]).code, 7);
    assert_eq!(
        build.calls()[1..],
        [
            "--console=plain :app:bad --continue",
            "--console=plain :app:assemble --continue -Pa=1"
        ]
    );
}

#[test]
fn setup_writes_a_file_that_works() {
    let build = Build::new();
    // Nobody is there to answer.
    let ran = build.gradly(&["setup"]);
    assert_eq!(ran.code, 2);
    has(&ran.err, "gradly setup --yes");
    assert_eq!(build.read("gradly.toml"), "");

    let shown = build.gradly(&["setup", "--yes", "--dry-run"]);
    assert_eq!(shown.code, 0, "{}", shown.err);
    has(&shown.out, "[commands.fmt]");
    assert_eq!(build.read("gradly.toml"), "");

    let ran = build.gradly(&["setup", "--yes"]);
    assert_eq!(ran.code, 0, "{}", ran.err);
    assert_eq!(build.read("gradly.toml"), shown.out);
    // Several parts can be run, and gradly does not choose.
    has(&ran.err, "several parts can be run");
    has_not(&shown.out, "[defaults]");
    // The shell's own files are not touched without a yes.
    has(&ran.err, "for Tab completion, add this to ");
    assert_eq!(build.read("home/.bashrc"), "");

    has(&build.gradly(&["doctor"]).err, "gradly.toml is valid");
    has(&build.gradly(&["-n", "fmt"]).out, " :app:spotlessApply\n");
}

#[test]
fn setup_changes_nothing_that_is_there() {
    let build = Build::new();
    // No line end, as some editors leave it.
    let old = "# mine\n[commands.fmt]\ntasks = [\"hello\"]";
    build.write("gradly.toml", old);
    let ran = build.gradly(&["setup", "--yes"]);
    assert_eq!(ran.code, 0, "{}", ran.err);
    let new = build.read("gradly.toml");
    assert!(new.starts_with(old), "{new}");
    has(&new, "[commands.ci]");
    assert_eq!(new.matches("commands.fmt").count(), 1);
    has(
        &build.gradly(&["setup", "--yes"]).err,
        "everything there is to add",
    );
    assert_eq!(build.read("gradly.toml"), new);

    // A file that cannot take more tables is left alone.
    let odd = "commands = { fmt = { tasks = [\"hello\"] } }\n";
    build.write("gradly.toml", odd);
    let ran = build.gradly(&["setup", "--yes"]);
    assert_eq!(ran.code, 2);
    has(&ran.err, "add it by hand");
    assert_eq!(build.read("gradly.toml"), odd);
}
