# gradly

> Gradly making gradle pretty!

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

```
cargo install --path .
```

For Tab completion, add one of these to your shell's startup file:

```
eval "$(gradly completions bash)"          # ~/.bashrc
source <(gradly completions zsh)           # ~/.zshrc, after compinit
gradly completions fish | source           # ~/.config/fish/config.fish
```

## Commands

| Command | What it does |
|---|---|
| `build [PART...] [--release]` | Compiles and packages. Runs no tests. |
| `test [PART...] [-- FILTER]` | Runs tests. A filter needs one part. |
| `check [PART...]` | Runs every test and check. |
| `run [PART] [-- ARGS...]` | Starts a program, or installs and opens an Android app. |
| `clean [PART...]` | Deletes what was built. |
| `watch COMMAND` | Repeats a command when a source file changes: `gradly watch test core`. |
| `parts`, `tasks [PART]` | Lists what is in the build. |
| `init` | Writes a `gradly.toml` to start from. |
| `doctor` | Looks for problems with Java, Gradle, Android and `gradly.toml`. |
| `log` | Shows Gradle's full output from the last command. |
| `gradle ARGS...` | Passes everything to gradlew unchanged. |

**Any Gradle task is a command too:** `gradly publishToMavenLocal`, `gradly server:installDist`.

These work with every command:

- `-n`, `--dry-run` prints the gradlew command instead of running it. `-v` prints it, then runs it.
- `--raw` shows Gradle's own output.
- `-P name=value` sets a Gradle property.

### Parts

A part is a Gradle subproject. With `:samples:demo`, all of `demo`, `samples/demo` and `:samples:demo` work.
`samples` means every part in it, and `.` means the part you are in. Without a part, a command works on all of
them, whichever folder you are in. If a name could be two parts, gradly asks for the longer one.

## gradly.toml

Optional. It goes beside `settings.gradle`, or above it with `root` set.

```toml
root = "android"              # only if the Gradle build is not beside this file

[defaults]
run = "server"                # what plain `gradly run` starts
build = ["server", "app"]     # what plain `gradly build` builds; also test, check, clean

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

`build`, `test`, `check`, `run` and `clean` can be changed. A name is looked up here first, then among the
built-in commands, then among Gradle's tasks.

## Good to know

- **The first command in a project takes a few seconds longer.** gradly asks Gradle once what is in the build, and
  again when a build file changes. The answer is kept in `~/.cache/gradly`.
- **gradly hides only lines it knows to be noise.** Anything else is shown as it is, and `gradly log` has all of it.
- **Exit codes:** Gradle's own, or the program's own for `run`. 2 means that gradly could not work out what to do.
- **Android:** `build` makes the debug variant unless you add `--release`. Product flavors have no short form yet;
  use the task's name, such as `gradly app:assembleFreeDebug`.
- **`run` gives a program no real terminal**, because Gradle doesn't. Keyboard input works, but many programs leave
  out their colors. Set `FORCE_COLOR` or the like if a program supports it.
- **`watch run` does not work:** Gradle waits for a program to end before it looks for changes.
- gradly is tested on Linux with Gradle 9. macOS and Windows should work, but nobody has tried.

## License

MIT or Apache-2.0, as you prefer.

gradly is not affiliated with Gradle, Inc. "Gradle" is their trademark.
