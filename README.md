# Gradly

<img width="1280" height="320" alt="gradly-banner-wash" src="https://github.com/user-attachments/assets/2469f35b-8fd9-4488-bbe2-930ac2792ecd" />

A cargo-style command line for Gradle. It works in any Gradle project, with no setup.

| With gradlew | With gradly |
|---|---|
| `./gradlew :server:assemble` | `gradly build server` |
| `./gradlew :core:test --tests '*Pin*'` | `gradly test core -- Pin` |
| `./gradlew -q --console=plain :client:run --args="localhost 'Sam S'"` | `gradly run client -- localhost "Sam S"` |
| `./gradlew :app:installDebug`, then open the app by hand | `gradly run app` |

```
$ gradly build app
error: Unresolved reference 'foo'.
 --> app/src/main/kotlin/Main.kt:3:5
  |
3 |     foo.bar()
  |     ^^^

error: could not compile app: 1 error
      Failed in 0.7s
```

## Install

With [Rust](https://rustup.rs) installed, get gradly and install it from its own folder:

```
git clone https://github.com/T342guy/Gradly
cd Gradly
cargo install --path .
```

This puts `gradly` in `~/.cargo/bin`, so it works in every project. To update, run `git pull` and the last line again.

Then, in a Gradle project, `gradly setup` finds out what is there, asks a few questions, and writes a
[gradly.toml](#gradlytoml). This is optional: everything below works without it.

`gradly setup` can also turn on Tab completion. To do that by hand, add one of these to your shell's startup file:

```
eval "$(gradly completions bash)"          # ~/.bashrc
source <(gradly completions zsh)           # ~/.zshrc, after compinit
gradly completions fish | source           # ~/.config/fish/config.fish
```

## Commands

| Command | What it does |
|---|---|
| `build [PART...] [--release]` | Compiles and packages. Runs no tests. |
| `test [PART...] [-- FILTER]` | Runs tests. With a filter, only those with it in their name. |
| `check [PART...]` | Runs every test and check. |
| `run [PART] [-- ARGS...]` | Starts a program, or installs and opens an Android app. |
| `clean [PART...]` | Deletes what was built. |
| `watch COMMAND` | Repeats a command when a source file changes: `gradly watch test core`. |
| `parts`, `tasks [PART]` | Lists what is in the build. |
| `setup [--yes]` | Writes a `gradly.toml` that fits the build. `--yes` asks no questions. |
| `init` | Writes a `gradly.toml` with examples to start from. |
| `doctor` | Looks for problems with Java, Gradle, Android and `gradly.toml`. |
| `log` | Shows Gradle's full output from the last command. |
| `gradle ARGS...` | Passes everything to gradlew unchanged. |

**Any Gradle task is a command too:** `gradly publishToMavenLocal`, `gradly server:installDist`.

These work with every command:

- `-n`, `--dry-run` prints the gradlew command instead of running it. `-v` prints it, then runs it.
- `--raw` shows Gradle's own output.
- `-P name=value` sets a Gradle property.

`build`, `test` and `check` stop at the first failure. With `-k`, `--keep-going` they carry on, and show everything that
failed.

### Parts

A part is a Gradle subproject. With `:samples:demo`, all of `demo`, `samples/demo` and `:samples:demo` work.
`samples` means every part in it, and `.` means the part you are in. Without a part, a command works on all of
them, whichever folder you are in. If a name could be two parts, gradly asks for the longer one.

### Programs and tests under other names

gradly asks Gradle which tasks start a program and which run tests, so they can have any name. `gradly run` starts the
usual one, such as `run`, `runClient`, `bootRun` or `runIde`, or else the only one there is. To choose another, name the
task: `gradly run server:runWorker`, `gradly test server:integrationTest`. If only one part has it, `gradly run runWorker`
is enough.

### Android product flavors

`--variant` chooses one for `build`, `test` and `run`: `gradly run app --variant freeDebug`. `free` alone means its debug
variant, or with `--release` its release variant. Without it, `build` and `test` do every flavor, and `run` asks for one.

## gradly.toml

Optional. It goes beside `settings.gradle`, or above it with `root` set.

```toml
root = "android"              # only if the Gradle build is not beside this file

[defaults]
run = "server"                # what plain `gradly run` starts
build = ["server", "app"]     # what plain `gradly build` builds; also test, check, clean
variant = "freeDebug"         # the usual variant, if an Android app has product flavors

[parts]
phone = ":simphone"           # a short name of your own

[commands.container]          # a new command, made of Gradle tasks
about = "Files for the Docker image"
tasks = [":server:container"]

[commands.admin-link]         # a program with fixed arguments
run = "server"
args = ["admin-link"]
env = { FORCE_COLOR = "1" }

[commands.ci]                 # other commands in order; stops at the first failure
steps = ["check", "container"]

[commands.build]              # changes a built-in command; {part} is filled in for each part
tasks = ["{part}:build"]
```

`gradly setup` writes this file. It looks for tools that the build has set up, such as Spotless, ktlint, detekt, Jib,
Kover, Dokka or Shadow, and offers a command for each: `fmt`, `lint`, `docker`, `coverage`, `docs`, `package` and so on. If
there is a gradly.toml already, it only adds commands at the end.

`build`, `test`, `check`, `run` and `clean` can be changed. A name is looked up here first, then among the
built-in commands, then among Gradle's tasks.

## Good to know

- **The first command in a project takes a few seconds longer.** gradly asks Gradle once what is in the build, and
  again when a build file changes. The answer is kept in `~/.cache/gradly`.
- **gradly hides only lines it knows to be noise.** Anything else is shown as it is, and `gradly log` has all of it.
- **Exit codes:** Gradle's own, or the program's own for `run`. 2 means that gradly could not work out what to do.
- **Android:** `build` makes the debug variant unless you add `--release`.
- **`run` gives a program no real terminal**, because Gradle doesn't. Keyboard input works, but many programs leave
  out their colors. Set `FORCE_COLOR` or the like if a program supports it.
- **`watch run` does not work:** Gradle waits for a program to end before it looks for changes.
- **A build inside another**, such as `build-logic`, uses the gradlew of the outer one.
- gradly is tested on Linux with Gradle 9. macOS and Windows should work, but nobody has tried.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Commit messages follow [Conventional Commits](https://www.conventionalcommits.org/).

## License

MIT or Apache-2.0, as you prefer.

gradly is not affiliated with Gradle, Inc. "Gradle" is their trademark.
