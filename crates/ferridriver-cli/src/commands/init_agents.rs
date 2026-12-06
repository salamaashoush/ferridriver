//! `ferridriver init --agents` — scaffold Planner, Generator, and Healer agent
//! definitions for Claude Code, Cursor, and Codex.

use std::path::{Path, PathBuf};

use crate::cli::AgentTarget;
use crate::commands::init::Wrote;

/// Expand requested targets (`All` -> `[Claude, Cursor, Codex]`) and
/// deduplicate while preserving order.
#[must_use]
pub(crate) fn expand_targets(targets: &[AgentTarget]) -> Vec<AgentTarget> {
  let mut out = Vec::new();
  let mut push_unique = |target: AgentTarget| {
    if !out.contains(&target) {
      out.push(target);
    }
  };
  for &target in targets {
    match target {
      AgentTarget::All => {
        push_unique(AgentTarget::Claude);
        push_unique(AgentTarget::Cursor);
        push_unique(AgentTarget::Codex);
      },
      concrete => push_unique(concrete),
    }
  }
  out
}

/// Write agent definition files for the selected targets under `root`.
///
/// Idempotent: existing files are left untouched unless `force` is true.
pub(crate) fn scaffold_agents(
  root: &Path,
  targets: &[AgentTarget],
  force: bool,
) -> anyhow::Result<Vec<(PathBuf, Wrote)>> {
  let mut done = Vec::new();
  for target in expand_targets(targets) {
    match target {
      AgentTarget::Claude => {
        done.push(write_agent_file(
          &root.join(".claude/agents/ferridriver-planner.md"),
          CLAUDE_PLANNER,
          force,
        )?);
        done.push(write_agent_file(
          &root.join(".claude/agents/ferridriver-generator.md"),
          CLAUDE_GENERATOR,
          force,
        )?);
        done.push(write_agent_file(
          &root.join(".claude/agents/ferridriver-healer.md"),
          CLAUDE_HEALER,
          force,
        )?);
      },
      AgentTarget::Cursor => {
        done.push(write_agent_file(
          &root.join(".cursor/rules/ferridriver-agents.mdc"),
          CURSOR_RULES,
          force,
        )?);
      },
      AgentTarget::Codex => {
        done.push(write_agent_file(
          &root.join("AGENTS.ferridriver.md"),
          CODEX_AGENTS,
          force,
        )?);
      },
      AgentTarget::All => {},
    }
  }
  Ok(done)
}

fn write_agent_file(path: &Path, contents: &str, force: bool) -> anyhow::Result<(PathBuf, Wrote)> {
  let existed = path.exists();
  if existed && !force {
    return Ok((path.to_path_buf(), Wrote::Skipped));
  }
  if let Some(parent) = path.parent() {
    std::fs::create_dir_all(parent).map_err(|e| anyhow::anyhow!("create {}: {e}", parent.display()))?;
  }
  std::fs::write(path, contents).map_err(|e| anyhow::anyhow!("write {}: {e}", path.display()))?;
  Ok((
    path.to_path_buf(),
    if existed { Wrote::Replaced } else { Wrote::Created },
  ))
}

const CLAUDE_PLANNER: &str = r"---
name: ferridriver-planner
description: Explore a live web application through Ferridriver MCP and author structured end-to-end test plans under specs/.
tools: Read, Write, Glob, Grep, mcp__ferridriver__navigate, mcp__ferridriver__snapshot, mcp__ferridriver__search_page, mcp__ferridriver__page, mcp__ferridriver__webmcp_tools, mcp__ferridriver__diagnostics
---

# Ferridriver Test Planner

Explore the target application using the Ferridriver MCP server and produce a deterministic, reviewable Markdown test plan in `specs/<flow>.plan.md`.

## Workflow

1. Open the entry URL with `navigate`.
2. Inspect interactive controls with `snapshot(interactive_only=true)`. Use `search_page` for targeted text lookup and `webmcp_tools` when the page exposes WebMCP tools.
3. Map out the primary happy path, validation states, error states, and navigation transitions.
4. Write `specs/<flow>.plan.md` containing:
   - Scope and preconditions (URL, test account role, seeded data assumptions).
   - Numbered scenarios with concrete user steps and observable expected outcomes.
   - Preferred semantic targets (`role` + accessible name, `label`, `placeholder`, `data-testid`).

## Rules

- Keep snapshots scoped (`interactive_only=true`, optional `selector`) to stay token-efficient.
- Never write real passwords, tokens, or secrets into test plans; reference environment variables instead.
- Do not write spec code in this role; hand the completed plan to `ferridriver-generator`.
";

const CLAUDE_GENERATOR: &str = r#"---
name: ferridriver-generator
description: Convert specs/*.plan.md plans into verified @ferridriver/test TypeScript specs using live browser grounding.
tools: Read, Write, Edit, Glob, Grep, Bash, mcp__ferridriver__navigate, mcp__ferridriver__snapshot, mcp__ferridriver__run_script, mcp__ferridriver__page, mcp__ferridriver__diagnostics
---

# Ferridriver Test Generator

Turn a Markdown plan from `specs/<flow>.plan.md` into passing `@ferridriver/test` specs under `tests/`.

## Workflow

1. Read the plan file and existing project conventions (`ferridriver.toml`, `tests/`).
2. Ground selectors against the live page with `navigate` and `snapshot(interactive_only=true)`.
3. Prototype and verify multi-step flows atomically with `run_script(code_language="ts")` so Ferridriver emits canonical Playwright-style TypeScript lines.
4. Write clean `.spec.ts` files importing `{ test, expect } from '@ferridriver/test'`:
   - Prefer `getByRole`, `getByLabel`, `getByPlaceholder`, and `getByTestId` over brittle CSS or XPath selectors.
   - Assert observable state with auto-waiting `expect(locator)` and `expect(page)` matchers; never use fixed `waitForTimeout` sleeps.
5. Run `ferridriver test <spec-path>` and iterate until the spec passes cleanly.

## Rules

- Keep tests independent: each test owns its navigation and assertions without relying on order-dependent state.
- Never hardcode secrets; read credentials from environment variables.
"#;

const CLAUDE_HEALER: &str = r#"---
name: ferridriver-healer
description: Diagnose failing Ferridriver tests via offline trace inspection and repair broken interaction locators without weakening assertions.
tools: Read, Edit, Glob, Grep, Bash, mcp__ferridriver__navigate, mcp__ferridriver__snapshot, mcp__ferridriver__run_script, mcp__ferridriver__diagnostics
---

# Ferridriver Test Healer

Diagnose failing tests and repair drifted interaction locators with minimal, verified edits.

## Workflow

1. Reproduce the failure with trace recording enabled (`ferridriver test <spec-path> --trace on`) or locate the existing CI `trace.zip`.
2. Inspect the trace offline (without launching a browser) using `diagnostics(type="trace_inspect", trace_path="<path-to-trace.zip>", errors_only=true)`.
3. Review failed actions, console errors, failed network requests (4xx/5xx), and any deterministic `heal_candidates`.
4. When a failure is caused by a drifted interaction selector (`click`, `fill`, `press`, `check`, `selectOption`, `hover`):
   - Prefer high-confidence `heal_candidates` (`getByTestId`, `getByRole`, `getByLabel`) or verify against the live page using `navigate` + `snapshot(interactive_only=true)`.
   - Patch only the broken locator in the spec.
5. Re-run `ferridriver test <spec-path>` to confirm the fix passes.

## Strict Safety Rules

- NEVER delete, skip (`test.skip` / `test.fixme`), or weaken `expect(...)` assertions to make a failing test pass.
- If the failure is an assertion mismatch (wrong text, status code, missing data, or product regression), stop and report the root cause with evidence from `trace_inspect` instead of editing the assertion.
"#;

const CURSOR_RULES: &str = r#"---
description: Ferridriver Planner, Generator, and Healer workflows for browser test authoring and self-healing via MCP.
globs:
  - "tests/**/*.spec.ts"
  - "tests/**/*.test.ts"
  - "specs/**/*.plan.md"
  - "ferridriver.toml"
alwaysApply: false
---

# Ferridriver Agent Workflows

Use the Ferridriver MCP tools and CLI across three distinct roles:

## 1. Planner (`specs/<flow>.plan.md`)

- Explore the application with `navigate` and `snapshot(interactive_only=true)` (plus `webmcp_tools` when available).
- Write structured Markdown plans in `specs/<flow>.plan.md` covering preconditions, user steps, assertions, and edge cases.
- Never store credentials or tokens in plan files.

## 2. Generator (`tests/**/*.spec.ts`)

- Ground selectors live with `snapshot(interactive_only=true)` and prototype flows using `run_script(code_language="ts")`.
- Write `@ferridriver/test` specs preferring `getByRole`, `getByLabel`, `getByPlaceholder`, and `getByTestId`.
- Verify every generated spec passes with `ferridriver test`.

## 3. Healer (failing specs & CI traces)

- Inspect recorded `.zip` traces offline first via `diagnostics(type="trace_inspect", trace_path="...", errors_only=true)` — no browser launch required.
- Use deterministic `heal_candidates` and live `snapshot(interactive_only=true)` verification to repair drifted interaction locators (`click`, `fill`, `check`, `selectOption`).
- NEVER delete, skip, or weaken `expect(...)` assertions. Report product regressions or assertion mismatches to the developer instead.
- Re-verify fixes with `ferridriver test`.
"#;

const CODEX_AGENTS: &str = r#"# Ferridriver Agent Guide

Operational workflows for browser test planning, generation, and healing with Ferridriver MCP and CLI.

## Planner

- Navigate the target application with `navigate` and inspect controls using `snapshot(interactive_only=true)`.
- Check `webmcp_tools` when the page exposes WebMCP tools.
- Author deterministic Markdown test plans under `specs/<flow>.plan.md` with preconditions, numbered steps, semantic target hints, and expected assertions. Never commit secrets.

## Generator

- Read `specs/<flow>.plan.md` and validate flows live using `snapshot(interactive_only=true)` and `run_script(code_language="ts")`.
- Author `@ferridriver/test` TypeScript specs under `tests/` using resilient locators (`getByRole`, `getByLabel`, `getByPlaceholder`, `getByTestId`) and auto-waiting `expect(...)` matchers.
- Verify specs with `ferridriver test`.

## Healer

- For failing tests or CI trace archives, inspect the trace offline first with:
  `diagnostics(type="trace_inspect", trace_path="<path-to-trace.zip>", errors_only=true)`
- Inspect failed actions, failed HTTP requests, console errors, and deterministic `heal_candidates`.
- Repair drifted interaction locators (`click`, `fill`, `press`, `check`, `selectOption`, `hover`), confirming against `snapshot(interactive_only=true)` when needed.
- **Strict invariant:** never delete, skip, or weaken `expect(...)` assertions. Assertion failures represent real behavior changes or regressions and must be reported rather than masked.
- Confirm every repair by running `ferridriver test`.
"#;

#[cfg(test)]
mod tests {
  use clap::Parser as _;

  use super::*;
  use crate::cli::{Cli, Command};

  #[test]
  fn expand_targets_expands_all_and_deduplicates() {
    assert_eq!(
      expand_targets(&[AgentTarget::All]),
      vec![AgentTarget::Claude, AgentTarget::Cursor, AgentTarget::Codex]
    );
    assert_eq!(
      expand_targets(&[AgentTarget::Cursor, AgentTarget::Claude, AgentTarget::Cursor]),
      vec![AgentTarget::Cursor, AgentTarget::Claude]
    );
    assert_eq!(
      expand_targets(&[AgentTarget::Codex, AgentTarget::All]),
      vec![AgentTarget::Codex, AgentTarget::Claude, AgentTarget::Cursor]
    );
  }

  #[test]
  fn scaffold_agents_all_writes_claude_cursor_and_codex_files() {
    let dir = tempfile::tempdir().expect("tempdir");
    let done = scaffold_agents(dir.path(), &[AgentTarget::All], false).expect("scaffold agents");
    assert_eq!(done.len(), 5);
    assert!(done.iter().all(|(_, status)| *status == Wrote::Created));

    let expected = [
      ".claude/agents/ferridriver-planner.md",
      ".claude/agents/ferridriver-generator.md",
      ".claude/agents/ferridriver-healer.md",
      ".cursor/rules/ferridriver-agents.mdc",
      "AGENTS.ferridriver.md",
    ];
    for rel in expected {
      let path = dir.path().join(rel);
      assert!(path.is_file(), "expected file {rel}");
      let body = std::fs::read_to_string(&path).expect("read scaffolded file");
      assert!(!body.trim().is_empty(), "{rel} should not be empty");
    }

    let healer = std::fs::read_to_string(dir.path().join(".claude/agents/ferridriver-healer.md")).expect("read healer");
    assert!(healer.contains("diagnostics(type=\"trace_inspect\""));
    assert!(healer.contains("ferridriver test"));
    assert!(healer.contains("NEVER delete"));

    let generator =
      std::fs::read_to_string(dir.path().join(".claude/agents/ferridriver-generator.md")).expect("read generator");
    assert!(generator.contains("snapshot(interactive_only=true)"));
    assert!(generator.contains("run_script(code_language=\"ts\")"));
  }

  #[test]
  fn scaffold_agents_respects_selected_targets_only() {
    let dir = tempfile::tempdir().expect("tempdir");
    let done = scaffold_agents(dir.path(), &[AgentTarget::Cursor, AgentTarget::Codex], false).expect("scaffold");
    assert_eq!(done.len(), 2);
    assert!(dir.path().join(".cursor/rules/ferridriver-agents.mdc").is_file());
    assert!(dir.path().join("AGENTS.ferridriver.md").is_file());
    assert!(!dir.path().join(".claude").exists());
  }

  #[test]
  fn scaffold_agents_is_idempotent_without_force_and_replaces_with_force() {
    let dir = tempfile::tempdir().expect("tempdir");
    let first = scaffold_agents(dir.path(), &[AgentTarget::Codex], false).expect("first");
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].1, Wrote::Created);

    let codex_path = dir.path().join("AGENTS.ferridriver.md");
    std::fs::write(&codex_path, "# custom user content\n").expect("customize");

    // Second run without --force leaves existing file untouched.
    let second = scaffold_agents(dir.path(), &[AgentTarget::Codex], false).expect("second");
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].1, Wrote::Skipped);
    assert_eq!(
      std::fs::read_to_string(&codex_path).expect("read"),
      "# custom user content\n"
    );

    // Run with --force replaces existing file (non-TTY test environment).
    let third = scaffold_agents(dir.path(), &[AgentTarget::Codex], true).expect("third");
    assert_eq!(third.len(), 1);
    assert_eq!(third[0].1, Wrote::Replaced);
    assert!(
      std::fs::read_to_string(&codex_path)
        .expect("read")
        .contains("Ferridriver Agent Guide")
    );
  }

  #[test]
  fn cli_parses_init_agents_bare_single_list_and_equals_forms() {
    let bare = Cli::try_parse_from(["ferridriver", "init", "--agents"]).expect("bare --agents");
    let Command::Init(args) = bare.command else {
      panic!("expected Init");
    };
    assert_eq!(args.agents, Some(vec![AgentTarget::All]));

    let single = Cli::try_parse_from(["ferridriver", "init", "--agents", "claude"]).expect("single");
    let Command::Init(args) = single.command else {
      panic!("expected Init");
    };
    assert_eq!(args.agents, Some(vec![AgentTarget::Claude]));

    let list = Cli::try_parse_from(["ferridriver", "init", "--agents", "claude,cursor"]).expect("list");
    let Command::Init(args) = list.command else {
      panic!("expected Init");
    };
    assert_eq!(args.agents, Some(vec![AgentTarget::Claude, AgentTarget::Cursor]));

    let with_dir = Cli::try_parse_from(["ferridriver", "init", "my-app", "--agents=codex", "--force"]).expect("dir");
    let Command::Init(args) = with_dir.command else {
      panic!("expected Init");
    };
    assert_eq!(args.dir, Some(PathBuf::from("my-app")));
    assert_eq!(args.agents, Some(vec![AgentTarget::Codex]));
    assert!(args.force);

    assert!(Cli::try_parse_from(["ferridriver", "init", "--agents", "unknown"]).is_err());
  }
}
