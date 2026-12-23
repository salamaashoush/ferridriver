---
title: Reporters
description: Built-in terminal, HTML, JUnit, JSON, Perfetto, Allure, stream, and sharded blob reporters plus custom TypeScript reporters.
---

# Reporters

A test run publishes events to every configured reporter simultaneously. Combine them from the CLI or in your config file so a single CI job can print a live `line` view, post GitHub PR annotations, and emit JUnit XML at once.

```bash
ferridriver test --reporter line --reporter junit --reporter html
```

```toml title="ferridriver.toml"
[[test.reporter]]
name = "list"

[[test.reporter]]
name = "junit"
outputFile = "reports/junit.xml"
includeProjectInTestName = true
```

Reporter options can sit beside `name`, as above, or inside an explicit `[test.reporter.options]` table (the explicit table wins on collision):

```toml title="ferridriver.toml"
[[test.reporter]]
name = "junit"
[test.reporter.options]
outputFile = "reports/junit.xml"
```

When a reporter needs no options, list names directly:

```toml title="ferridriver.toml"
[test]
reporter = ["list", "html"]
```

Use `--reporter` on the CLI to replace configured reporters, or `--add-reporter` to append one without replacing the rest.

## Built-in reporters

| Name | Output | Notes |
|---|---|---|
| `list` (`terminal`, `default`) | terminal | One line per test, followed by numbered failure bodies and summary (default). |
| `line` | terminal | Single self-rewriting status line; failures print above it immediately. Ideal for large suites. |
| `dot` | terminal | One character per test, followed by the standard failure epilogue. |
| `progress` | terminal | `dot` plus a running `done/total` counter. |
| `json` | `results.json` | Playwright's `JSONReport` schema. |
| `junit` | `junit.xml` | JUnit XML with Xray-style `<properties>`. |
| `html` | `report.html` | Self-contained dark/light report with Tests, Speedboard, Timeline, visual diffing & 1:1 pixel zoom loupe, Copy AI prompt, and attachments. |
| `blob` | `report.zip` | Lossless event archive for `merge-reports` (`report-N.zip` under `--shard N/M`). |
| `stream` | stdout | Live NDJSON event stream using the blob event schema. |
| `github` | annotations | GitHub Actions `::error` / `::warning` / `::notice` wrapping `list`. |
| `markdown` | `report.md` | Summary table and failure details; automatically appended to `$GITHUB_STEP_SUMMARY`. |
| `tap` / `tap-flat` | terminal | TAP version 13, nested per file or flat plan. |
| `teamcity` | terminal | JetBrains TeamCity service messages streamed live. |
| `ctrf` | `ctrf-report.json` | [Common Test Report Format](https://ctrf.io). |
| `perfetto` | `perfetto.json` | Chrome trace timeline (one lane per worker; nested test/step slices). Opens in [ui.perfetto.dev](https://ui.perfetto.dev); `.gz` `outputFile` is gzipped. |
| `allure` | `allure-results/` | Allure 2.x results and attachments. |
| `rerun` | `@rerun.txt` | Failed test locations used by `--last-failed` (always active). |
| `cucumber-json` | `cucumber.json` | Cucumber JSON for BDD runs. |
| `messages` | `cucumber-messages.ndjson` | Cucumber Messages NDJSON. |
| `usage` | terminal | Step-definition call counts and timings (BDD). |
| `null` (`empty`) | nothing | Disables reporting output completely. |

Every terminal reporter closes a run with the same numbered failure details, slow-file warnings, and final totals, so a failed `dot` run shows the exact same diagnostics as `list`.

## Output path resolution

File reporters resolve their destination in this order (first match wins):

1. `FERRIDRIVER_<REPORTER>_OUTPUT_FILE` (for example, `FERRIDRIVER_JUNIT_OUTPUT_FILE=/tmp/j.xml`)
2. The reporter's `outputFile` option
3. `FERRIDRIVER_<REPORTER>_OUTPUT_DIR` or `outputDir`, joined with `FERRIDRIVER_<REPORTER>_OUTPUT_NAME` or `fileName`
4. The run's `outputDir` plus the reporter's default filename

Use the environment variables in CI matrices to give each job its own output path without modifying config files.

## Reporter options

Boolean options can also be toggled via environment variables as `FERRIDRIVER_<REPORTER>_<OPTION>` (for example, `FERRIDRIVER_JUNIT_INCLUDE_RETRIES=1`).

### `junit`

| Option | Effect |
|---|---|
| `includeProjectInTestName` | Prefix each `<testcase name>` with `[project]`. |
| `includeRetries` | Emit retries as `<flakyFailure>` / `<rerunFailure>` instead of collapsing to the final attempt. |
| `stripANSIControlSequences` | Strip ANSI escape codes from XML attributes and text. |
| `omitTags` | Omit tag annotations from `<properties>`. |
| `addFileAttribute` | Give each `<testcase>` a `file` attribute with the path of its test file. |
| `fileRoot` | Directory those paths are relative to. Defaults to the config's directory. |
| `suiteId`, `suiteName` | Set `<testsuites>` `id` and `name` attributes. |

### `html`

| Option | Effect |
|---|---|
| `open` | `never` (default), `always`, or `on-failure` — whether to open the generated report in your browser. |
| `mergeFiles` | Group tests by outermost `describe` across files (`FERRIDRIVER_HTML_MERGE_FILES=1`). |
| `noCopyPrompt` | Omit the **Copy AI prompt** button on failing test cards (`FERRIDRIVER_HTML_NO_COPY_PROMPT=1`). |

The self-contained `report.html` shares the same unified design system as [UI mode](/test-runner/ui-mode):

- **Three top-level views (`1`/`2`/`3`):** `Tests` (grouped file cards, lazy-mounted details, nested step waterfalls with search & paperclip attachment badges, `repeat #N` badges, collapsible ARIA `errorContext`, and `Copy AI prompt`), `Speedboard` (`P50` / `P95` / slowest tests), and `Timeline` (parallel worker Gantt lanes with click-to-jump).
- **Dark, Light & Auto themes:** Shares the `fd-ui-theme` preference with Web UI mode and syncs filter/view state to the URL hash (`#view=speedboard&status=failed`) for deep links in CI.
- **Visual comparisons & 1:1 pixel zoom:** Screenshot assertions render an interactive **Visual comparisons** panel (`Side by side`, `Slider`, `Diff`, and `Onion skin`) plus a full-screen **1:1 Pixel Zoom & Pan Lightbox** with nearest-neighbor pixelation at `>= 200%`, a crisp **1px Pixel Grid** at `>= 400%` (`g`), and a live `(x, y)` + `#rrggbb` **Pixel Loupe**.

![Ferridriver HTML Test Report — Dark Theme](/screenshots/report-dark.png)

![Ferridriver HTML Test Report — Light Theme](/screenshots/report-light.png)

### `blob`

| Option | Effect |
|---|---|
| `path` | Destination path for the `.zip` archive. |
| `shardIndex`, `shardTotal` | Shard metadata recorded in the blob header (populated automatically by `--shard`). |

### `stream`

| Option | Effect |
|---|---|
| `outputFile` | `stdout` (default, or `-`), `stderr`, `fd:N` for an inherited file descriptor, or a file path (for example, `--reporter stream=fd:3`). |
| `shardIndex`, `shardTotal` | Same as `blob`. |

`stream` flushes one JSON line per event in the blob schema so a parent process sees every test as it finishes. Inline attachments (failure screenshots, `attach(name, { body })`) are written under `<outputDir>/stream-attachments/` and referenced by absolute path. Because the schema matches `events.jsonl`, `ferridriver merge-reports` reads `.jsonl` files directly alongside `.zip` blobs.

### `allure`

| Option | Effect |
|---|---|
| `outputDir` | Results directory (default `allure-results`). |
| `suiteTitle` | Override the suite label. |

### Snapshot comparisons in reports

Every `toHaveScreenshot` and `toMatchSnapshot` assertion (unless negated with `.not` or disabled via `--ignore-snapshots`) appends a structured record to `outcome.snapshots` in `blob`, `stream`, and merged reports. Images are attached using Playwright's naming convention (`hero-expected.png`, `hero-actual.png`, `hero-diff.png`, `hero-previous.png`):

```json
{
  "name": "hero.png",
  "kind": "screenshot",
  "status": "changed",
  "snapshot_path": "/repo/tests/hero.spec.ts-snapshots/hero-chromium-darwin.png",
  "failed": true,
  "message": "1520 pixels (ratio 0.04 of all image pixels) are different.",
  "expected": "hero-expected.png",
  "actual": "hero-actual.png",
  "diff": "hero-diff.png",
  "diff_pixels": 1520,
  "diff_ratio": 0.0396,
  "width": 320,
  "height": 120,
  "max_diff_pixel_ratio": 0.01
}
```

| `status` | Meaning |
|---|---|
| `passed` | Matched baseline within the configured pixel budget. |
| `changed` | Exceeded the pixel budget; assertion failed. |
| `missing` | No baseline existed and none was written (`--update-snapshots none` or unstable capture). |
| `written` | No baseline existed; actual output became the baseline (`failed` is `true` under default mode). |
| `updated` | Baseline differed and `--update-snapshots changed` or `all` replaced it (previous baseline is attached as `-expected`). |

`kind` is `screenshot` for `toHaveScreenshot` and `snapshot` for `toMatchSnapshot`. `diff_ratio` is unrounded; `threshold`, `max_diff_pixels`, and `max_diff_pixel_ratio` appear whenever non-default budgets are set.

## Sharded runs and `merge-reports`

Run each CI shard with `--reporter blob`, collect the resulting archives into one directory, and run `ferridriver merge-reports` once to produce unified HTML, JUnit, or custom reports:

```bash
# On each CI machine: writes test-results/report-$SHARD.zip
ferridriver test --reporter blob --shard $SHARD/$TOTAL

# Once, after downloading all shard blobs into ./blobs/
ferridriver merge-reports blobs --reporter html --reporter junit
```

:::tip Deterministic sharding & duration balancing
- Serial groups (`describe.serial`, `describe.configure({ mode: 'serial' })`, or `@serial` features) always stay intact on one shard.
- Shard hashing uses paths relative to the config file, so every machine computes the exact same partition regardless of working directory.
- Pass `--shard-assignment FILE` (a JSON map of stable test IDs from `--list --format json` to 1-based shard indices) to balance shards by historical duration. Unlisted tests fall back to hashing, and splitting a serial group is caught as an error.
:::

How `merge-reports` combines results:

- **Stable ID matching:** Attempts for the same test across multiple shards (such as an external rerun) fold into one test ordered by start time. A test that failed on one machine and passed on another is reclassified as `Flaky`.
- **Lossless round-trip:** Steps, attachments, annotations, stack traces, worker indices, and timestamps are preserved inside the zip (inline artifacts are stored as zip entries rather than base64 in JSON).
- **Custom reporters supported:** Both built-in and custom TypeScript reporters work inside `merge-reports`.
- **CI exit code:** `merge-reports` exits non-zero if any test in the merged suite failed.

## CI integrations (`github` & `markdown`)

The `github` reporter wraps `list` so terminal logs remain readable while emitting inline PR annotations pointed at the failing stack frame (not just the test declaration), a run-summary notice, and slow-file warnings:

```bash
ferridriver test --reporter github
```

The `markdown` reporter writes `report.md` and automatically appends the same summary to `$GITHUB_STEP_SUMMARY` when running in GitHub Actions.

## Custom reporters

Any reporter name that is not a built-in is resolved as a TypeScript or JavaScript module path (relative to the working directory, then `testDir`). Its default export is compiled through Oxc (`ferrijs-bundle`) → QuickJS and constructed once per run with the entry's options plus `configDir` and `outputDir`.

```toml title="ferridriver.toml"
[[test.reporter]]
name = "./reporters/failure-reporter.ts"
outputFile = "reports/failures.json"
```

```ts title="reporters/failure-reporter.ts"
import type { Reporter, ReporterFullConfig, ReporterSuite, ReporterTestCase } from '@ferridriver/test';

export default class FailureReporter implements Reporter {
  private readonly failed: string[] = [];

  constructor(private readonly options: { outputFile?: string } = {}) {}

  onBegin(config: ReporterFullConfig, suite: ReporterSuite): void {
    console.log(`${suite.allTests().length} tests on ${config.workers} workers`);
  }

  onTestEnd(test: ReporterTestCase): void {
    if (test.outcome() === 'unexpected') {
      this.failed.push(test.titlePath().join(' > '));
    }
  }

  async onEnd(): Promise<void> {
    await fs.promises.writeFile(
      this.options.outputFile ?? 'failures.json',
      JSON.stringify(this.failed),
    );
  }
}
```

Custom reporters compile before the first test starts — a resolution, syntax, or constructor error fails the command immediately. Once tests begin, hook errors are isolated and reported without aborting the run.

:::info Runtime access & permissions
Custom reporters have access to standard `node:fs` (relative paths resolve against the current working directory, with no project-directory jail) and open `fetch` by default unless `[scripting.permissions] net` restricts outbound hosts. Reporter `console.log` and `process.stdout.write` go directly to the terminal.
:::

### `Reporter` vs `ReporterV2`

Implement `version()` to opt into Playwright's V2 reporter lifecycle; omit it for classic third-party Playwright reporter compatibility:

| Method | `Reporter` | `ReporterV2` |
|---|---|---|
| `version()` | absent | returns `'v2'` |
| `onConfigure(config)` | never called | called first |
| `onBegin(...)` | `(config, suite)` | `(suite)` |

### Lifecycle objects & steps

Hooks receive Playwright-shaped objects: a `Suite` tree (`root → project → file → describe`) with `titlePath()`, `entries()`, `allTests()`, and `project()`; a `TestCase` with `outcome()` and `ok()`; and a `TestResult` whose `status` settles when the attempt ends and whose `attachments` carry `Buffer` bodies.

Steps stream live with Playwright categories: `test.step` for user steps, `expect` for assertions (`Expect "toHaveTitle"` with locator subtitle), and `pw:api` for browser actions (`Navigate`, `Click`). Internal getters (`page.title()`), setup calls (`context.addCookies()`), and assertion retry probes stay out of the step list, matching Playwright.

### Controlling terminal output (`printsToStdio`)

Implement `printsToStdio()` to declare whether your reporter writes to the terminal. If no configured reporter prints to stdio (for example, `json` plus a custom file reporter), Ferridriver automatically prepends `line` (or `dot` in CI) so the run is never silent. Reporters that omit `printsToStdio()` are assumed to print.

### Filtering runs (`preprocess`) and overriding status (`onEnd`)

- **`preprocess({ config, suite, testRun })`** runs once before the first test with the full suite tree. Call `testRun.exclude(target)`, `testRun.skip` / `fixme` / `fail`, or `testRun.skipSharding()`. Unlike later hooks, an error in `preprocess` aborts the run immediately, and the handle becomes invalid once `preprocess` returns.
- **`onEnd(result)`** may return `{ status }` to override the final run status and process exit code; the last reporter returning a status wins.
