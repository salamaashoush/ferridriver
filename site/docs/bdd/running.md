---
title: Running BDD Tests
description: Run Gherkin features via ferridriver bdd or cargo test, with CLI selection flags, interactive UI and debug modes, sharding, and 20+ built-in reporters.
---

# Running BDD tests

Gherkin features run through either the `ferridriver bdd` CLI or a Rust `cargo test` binary. Both execute on the same `TestRunner` with the same worker pool, retries, sharding, and reporters.

## `ferridriver bdd` (CLI)

This is the primary way to run `.feature` files with built-in steps, TypeScript/JavaScript steps, or a `playwright.config.ts` suite—with no Node.js or Bun required:

```bash title="terminal"
# Built-in steps or auto-discovered playwright.config.ts / ferridriver.toml
ferridriver bdd tests/features/

# Explicit step files, tag filters, parallelism, and multiple reporters
ferridriver bdd \
  --steps 'steps/**/*.{js,ts}' \
  --tags '@smoke and not @wip' \
  --workers 4 \
  --reporter terminal \
  --reporter junit=junit.xml \
  tests/features/

# Run a single scenario or Examples row by line number
ferridriver bdd tests/features/checkout.feature:14
```

`--steps` is repeatable and overrides `[test].steps` from config. When `--steps` is omitted:

- Ferridriver uses `[test].steps` from `ferridriver.toml` (or `defineBddConfig` / `defineBddProject` in `playwright.config.*`).
- If neither `steps` nor `extensions` are configured, Ferridriver runs directly on the Rust/built-in step registry (163 built-in steps) without starting a JS VM.
- When `extensions` are configured without explicit `steps`, it falls back to `steps/**/*.{js,ts}` and `step_definitions/**/*.{js,ts}`.

To scaffold a new BDD workspace with sample features, steps, and config, run:

```bash title="terminal"
ferridriver init --bdd
```

### Selection and inspection flags

| Flag | Description |
| --- | --- |
| `--steps GLOB` | JS/TS step definition globs (repeatable) |
| `--tags EXPR` | Boolean tag filter expression (e.g. `@smoke and not @wip`) |
| `-g`, `--grep`, `--name PATTERN` | Run only scenarios whose full title matches the substring or regex |
| `-G`, `--grep-invert PATTERN` | Skip scenarios whose full title matches the substring or regex |
| `--last-failed` | Re-run only scenarios that failed in the previous run |
| `--test-id ID` | Run only the scenario matching this stable ID from `--list --format json` (repeatable) |
| `--test-list FILE` | Run only scenarios whose stable IDs appear in `FILE` |
| `--dry-run` | Match every step without launching a browser or web server; undefined and ambiguous steps fail (undefined is pending under `--no-strict`) |
| `--list` | List matched scenarios along with any undefined or ambiguous steps (`--format json` emits JSON) |
| `--list-steps` | List every registered step definition (built-in and custom) with kind, expression, and source location (`--format json` emits JSON) |

### Execution, debugging, and Gherkin flags

| Flag | Description |
| --- | --- |
| `--fully-parallel` | Run the scenarios of each feature in parallel too |
| `-j`, `--workers N` | Parallel worker count or CPU percentage (e.g. `4` or `50%`) |
| `--project NAME` | Run only the named `[test.projects]` entries (repeatable) |
| `--retries N` | Retry count for failing scenarios |
| `--timeout MS` | Per-scenario timeout in milliseconds |
| `--step-timeout MS` | What one step or hook may take in milliseconds. The scenario keeps the test timeout, which is also the default for a step |
| `--max-failures N` | Stop the run after `N` failures |
| `--fail-fast` | Stop immediately after the first failure |
| `--pass-with-no-tests` | Succeed when no scenario matches, which otherwise fails the run |
| `--repeat-each N` | Run each scenario `N` times |
| `--forbid-only` | Fail the run when any scenario is tagged `@only` (CI guard) |
| `--shuffle [SEED]` | Run scenarios in random order, optionally with a reproducible seed |
| `--order MODE` | Execution order: `defined`, `reverse`, `random`, or `random:SEED` |
| `--shard X/N` | Run shard `X` of `N` across CI machines (supports `--shard-assignment FILE`) |
| `--strict` / `--no-strict` | Fail on undefined or pending steps (`--strict`, default) or report them without failing (`--no-strict`) |
| `--language LANG` | Default Gherkin keyword language (`en`, `de`, `fr`, ...) |
| `--world-parameters JSON` | JSON object exposed as `this.parameters` in every scenario |
| `-u`, `--update-snapshots [MODE]` | Update visual/ARIA snapshots (`all`, `changed`, `missing`, `none`, or `default`; bare `-u` defaults to `changed`) |
| `--ignore-snapshots` | Skip screenshot and snapshot comparisons |
| `--watch` | Re-run automatically when feature or step files change |
| `--ui` | Launch the interactive localhost UI app with live results and trace links (`--ui-port PORT` sets the port) |
| `--debug [start\|fail]` | Pause before the first action (`--debug`) or on first failure (`--debug=fail`) and expose a live browser session for inspection |
| `--reporter NAME[=TARGET]` | Replace configured reporters (repeatable; `--add-reporter` appends instead) |

All shared browser flags (`--browser`, `--backend`, `--cdp-transport`, `--headless`, `--headed`, `--executable-path`, `--connect`, `--auto-connect`, `--user-data-dir`) also apply.

## Rust / `cargo test`

Create a harness-free integration test with `bdd_main!()`:

```rust title="tests/bdd.rs"
ferridriver_bdd::bdd_main!();
```

```toml title="Cargo.toml"
[[test]]
name = "bdd"
path = "tests/bdd.rs"
harness = false

[dev-dependencies]
ferridriver-bdd  = "0.9"
ferridriver-test = "0.9"
```

Pass a closure to serve the app under test in process, as [`ferridriver_test::main!`](/test-runner/rust#harness) does. Relative URLs in steps resolve against it:

```rust title="tests/bdd.rs"
use ferridriver_test::AppServer;

ferridriver_bdd::bdd_main!(|harness| {
    harness
        .serve(|| AppServer::spawn_tcp(|listener, shutdown| async move {
            axum::serve(listener, my_app::router(my_app::AppState::default()))
                .with_graceful_shutdown(shutdown)
                .await
        }))
        .run()
});
```

Leave `harness = false` out and `cargo test` fails with one test, `harness_is_not_disabled`, that says so.

```bash title="terminal"
cargo test --test bdd -- -j 4 --tags '@smoke and not @wip'
```

Tests run headless by default; pass `--headed` to watch execution in a visible browser window.

`cargo nextest run --test bdd` works too: each scenario is a test named `<Feature>::<Scenario>` with a process and a browser of its own, and a `@serial` feature is one test, `<Feature> (serial)`. See [cargo nextest](/test-runner/rust#cargo-nextest) for what separate processes change.

## Reporters

Ferridriver supports all core test-runner reporters alongside BDD-specific formatters:

| Reporter | Output |
| --- | --- |
| `terminal` / `list` | Gherkin-formatted hierarchy with colors (default) |
| `line` | Single-line live progress updating in place |
| `dot` | One status character per scenario |
| `progress` | Compact progress summary |
| `json` | Machine-readable JSON (`results.json`) |
| `junit` | JUnit XML for CI dashboards (`junit.xml`) |
| `html` | Self-contained HTML report (`report.html`) |
| `blob` | Sharded run archive for merging (`report.zip`) |
| `stream` | Live NDJSON event stream (`stdout`, `stderr`, `fd:3`, or a file path) |
| `markdown` | Markdown test summary (`report.md`) |
| `tap` / `tap-flat` | Test Anything Protocol output (nested or flat) |
| `teamcity` | TeamCity service messages |
| `ctrf` | Common Test Report Format JSON (`ctrf-report.json`) |
| `cucumber-json` / `cucumber` | Cucumber JSON document for Cucumber dashboards (`cucumber.json`) |
| `messages` / `ndjson` | Cucumber Messages NDJSON stream (`cucumber-messages.ndjson`) |
| `perfetto` | Perfetto timeline trace (`perfetto.json`) |
| `allure` | Allure results directory (`allure-results/`) |
| `usage` | Step expression call counts and duration statistics |
| `rerun` | Failed scenario `file:line` list (`@rerun.txt`) |
| `github` | GitHub Actions inline annotations |
| `null` / `empty` | Suppress reporter output |

Repeat `--reporter` to combine multiple formatters, and use `name=target` syntax to direct any file or stream reporter to a specific path or sink:

```bash title="terminal"
ferridriver bdd \
  --reporter line \
  --reporter junit=reports/junit.xml \
  --reporter cucumber-json=reports/cucumber.json \
  --reporter stream=stderr
```

Without an explicit target, file reporters write into the run's output directory. You can also configure output paths and reporter options with `[[test.reporter]]` in [test configuration](/test-runner/config), via `FERRIDRIVER_<NAME>_OUTPUT_FILE`, or with [custom reporters](/test-runner/reporters).

### The `messages` stream

`messages` writes [Cucumber Messages](https://github.com/cucumber/messages), the format Cucumber's own tools read: the features and their source, the scenarios made of them, every definition and hook, and for each attempt the result of each hook and step with what it attached. It is tested against Cucumber's [Compatibility Kit](https://github.com/cucumber/compatibility-kit).

### The `cucumber-json` document

`cucumber-json` emits the standard Cucumber JSON schema consumed by ecosystem tools: each feature includes `id`, `line`, `description`, and `tags[]` (with line numbers); each element carries `id` (`feature;rule;scenario`), `keyword`, `line`, and `description`; and each step includes `line`, `arguments` (data tables as `{rows:[{cells}]}`, doc strings as `{content, line}`), and `result.duration` in nanoseconds. Hooks appear as `hidden` steps with keyword `Before` or `After`.

Feature entries are keyed on both the file and the project, so a multi-project run emits one entry per project (with the project name in `id`) rather than merging them.

| Option | Default | Effect |
| --- | --- | --- |
| `skipAttachments` | `true` | Set `false` to embed attachment bodies as base64 `embeddings` |
| `addProjectToFeatureName` | `false` | Include the project name in the feature's `name` in addition to its `id` |
| `addMetadata` | unset | `"object"` or `"list"` — attach `{Project, Browser}` metadata to each feature |

:::info Rendering Cucumber HTML reports
There is no built-in `cucumber-html` reporter. Emit `cucumber-json` and pass the generated `cucumber.json` directly to `cucumber-html-reporter` or `multiple-cucumber-html-reporter`.
:::

## Environment variables

BDD-specific environment variables:

| Variable | Description |
| --- | --- |
| `FERRIDRIVER_FEATURES` | Comma-separated feature file globs (default: `features/**/*.feature`) |
| `FERRIDRIVER_TAGS` | Tag filter expression (e.g. `@smoke and not @wip`) |
| `FERRIDRIVER_EXTENSIONS` | Comma-separated extension paths/specs used when `--extension` flags are omitted |

Shared runner environment variables (`FERRIDRIVER_DEBUG`, `FERRIDRIVER_PROFILE`, `RUST_LOG`, and per-reporter `FERRIDRIVER_<NAME>_OUTPUT_FILE`) also apply to `ferridriver bdd` runs. See the [CLI reference](/cli/ferridriver) for the full list.
