# Contributing

## Commits

Commit subjects follow [Conventional Commits](https://www.conventionalcommits.org/): a **type**, the **area** it touches
in brackets, and a plain summary.

```
feat(setup): offer a command for the formatter
fix(output): count errors for each part
docs: how to install gradly
```

| Type | For |
|---|---|
| `feat` | Something new a user can do |
| `fix` | A bug fixed |
| `docs` | README, CONTRIBUTING and comments only |
| `refactor` | Code changed, behaviour not |
| `perf` | Faster or smaller, behaviour not changed |
| `test` | Tests only |
| `build`, `ci` | Cargo, scripts, workflows |
| `chore`, `style` | Upkeep: dependency bumps, formatting |
| `revert` | Undoing an earlier commit |

| Area | What it is |
|---|---|
| `cli` | Commands and flags, and what they make Gradle do |
| `setup` | `gradly setup` and `gradly init` |
| `config` | `gradly.toml` |
| `detect` | Finding builds, parts, tasks and tools |
| `output` | How a build, its errors and its tests are shown |
| `android` | The SDK, devices and variants |
| `doctor` | `gradly doctor` |
| `completions` | Tab completion |
| `scripts`, `ci`, `deps`, `release` | The project itself |

- Several areas are separated by a comma: `fix(cli, config): …`. Leave the area out when none fits.
- **Breaking changes** get a `!`, as in `feat(config)!: …`, and a `BREAKING CHANGE:` line in the body saying what breaks.
  Anything that stops an existing `gradly.toml` or command line from working is breaking.
- The subject is at most 72 characters, with no full stop.
- **One concern per commit.** A change that fixes a bug and adds a feature is two commits.
- **The body says why,** and what a reader would not see in the diff.

`scripts/check-commits.sh` checks the subjects, and CI runs it on every pull request and push to `master`. To have each
commit checked as you make it, turn on the project's hook once in your clone:

```
git config core.hooksPath scripts/hooks
```

Commits up to `e0f2ec1` are from before this and are not checked.

## Before sending a change

```
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

The tests use a stand-in for gradlew, so they need no Java and no Gradle.
