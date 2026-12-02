---
title: Plain scripts
description: Run zero-boilerplate TypeScript and JavaScript browser checks via scriptMatch with page, expect, and test already in scope.
---

# Plain scripts

Any file matched by `[test] scriptMatch` runs as a plain script: no imports, no `test()` wrapper — just top-level `await` steps.

```ts title="checks/signup.ts"
await page.goto('https://example.com/');
await page.getByRole('link', { name: 'Learn more' }).click();
await expect(page).toHaveURL(/iana/);
```

```toml title="ferridriver.toml"
[test]
scriptMatch = ["checks/*.ts"]
```

## Globals in scope

Each script executes as a single test titled after its filename without extensions (so `checks/signup.ts` becomes `signup`). The top-level body has these globals pre-bound:

- `page`, `context`, `browser`, and `request` — configured by `use` identically to standard specs.
- `expect` — every built-in assertion and matcher.
- `test` — the base test object for `test.step()` and `test.info()`.

## Runner integration

Plain scripts participate in the entire runner lifecycle: configured traces, video, screenshots, retries, `--repeat-each`, projects, reporters, and automatic fixtures contributed by extensions via `defineFixtures`. Every browser call records a `pw:api` step, and `test.step()` groups steps cleanly in reports and traces.

Each script compiles independently with Oxc (`ferrijs-bundle`), so stack traces and steps point directly to your source file and line numbers. Scripts are evaluated fresh on each attempt and repetition — never during collection — so `ferridriver test --list` compiles scripts without executing them.

## Discovery rules

- Calling `test('...', ...)` inside a plain script fails the run with a clear diagnostic.
- If a file matches both `testMatch` and `scriptMatch`, it runs as a plain script.
- A config setting only `scriptMatch` discovers no spec files; a config setting neither defaults to `**/*.spec.ts` and `**/*.test.ts`.

## TypeScript editor types

`@ferridriver/test/script` declares the script globals separately from `@ferridriver/test` (because standard spec files receive fixtures via test parameters rather than globals). Reference it at the top of a script or include it in `tsconfig.json`:

```ts title="checks/signup.ts"
/// <reference types="@ferridriver/test/script" />

await page.goto('https://example.com/');
await expect(page).toHaveTitle(/Example/);
```

:::tip Need hooks, `describe`, or custom fixtures?
Graduate to standard spec files with `import { test, expect } from '@ferridriver/test'` — see [TypeScript & JS specs](/test-runner/typescript) and [Configuration](/test-runner/config).
:::
