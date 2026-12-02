---
title: Capabilities
description: Declarative default-deny allow.commands and allow.net capability manifests enforced in Rust for Ferridriver extensions and scripts.
---

# Capabilities

`allow` is a declarative, **default-deny** capability manifest enforced in Rust at the binding boundary. An extension handler cannot escalate beyond the authority declared in its manifest.

```ts title="extensions/git-sha.ts"
import { tool } from "ferridriver";

tool({
  name: "git.sha",
  allow: {
    commands: {
      headSha: "git -C ${repo} rev-parse HEAD",
      clone: {
        run: ["git", "clone", "${url}", "${dest}"],
        timeoutMs: 60000,
        env: ["SSH_AUTH_SOCK"],
        cwd: "/tmp",
        output: "text",
      },
    },
    net: ["api.github.com", "*.github.io"],
  },
  handler: async ({ commands }) => {
    const sha = await commands.run("headSha", { repo: "/srv/app" });
    return { sha: sha.trim() };
  },
});
```

| Field | Default | Meaning |
|-------|---------|---------|
| `commands` | `{}` | Map of command name -> shell string or spec object (`persistent` opt-in). Alias: `exec`. |
| `net` | `[]` | Host allow-list for `request` and `fetch`. Empty = unrestricted (backwards-compatible default). |

## `allow.commands` (alias `allow.exec`)

Handlers may execute only the named commands declared in their own `allow.commands` map. Each entry is either a shorthand shell string (`sh -c <string>`) or a spec object.

First-party scripts and BDD steps can declare commands using the same schema in `ferridriver.toml`:

```toml title="ferridriver.toml"
[scripting.allow.commands]
headSha = { run = ["git", "rev-parse", "HEAD"], output = "text" }
```

```ts title="scripts/check-sha.ts"
import { commands } from "ferridriver";

const sha = await commands.run("headSha");
```

Extension tool handlers never inherit `[scripting.allow.commands]` automatically — every tool must declare its own `allow.commands`.

### Spec object fields

| Field | Default | Meaning |
|-------|---------|---------|
| `run` | required | String (`sh -c <string>`) or string array (direct exec without a shell). |
| `timeoutMs` | — | Per-call timeout in milliseconds. Kills the entire process group on expiry. |
| `env` | `[]` | Host environment variable names to forward (otherwise only `PATH` is inherited). |
| `cwd` | — | Working directory for the command. |
| `output` | `"text"` | Stdout parser: `"text"` (trimmed string), `"json"` (parsed JSON; invalid throws), or `"lines"` (array of non-empty trimmed lines). |
| `persistent` | `false` | Run as a long-lived session process (see below). |

### Invocation rules

```ts title="scripts/run-command.ts"
const out = await commands.run("name", { var1: "value1", var2: 42 });
```

- Calling an undeclared command name throws.
- Output exceeding 8 MiB, a non-zero exit status, or a timeout throws (and kills the whole process group on timeout).
- `${name}` placeholders are substituted strictly: every placeholder must be supplied, and every value must be a string, number, or boolean. Missing keys or object/array values throw.
- **Argv form** (`run: [...]`) passes each value directly as a literal OS argument — shell metacharacters are completely inert. **Shell form** (`run: "..."`) single-quote-escapes each interpolated value. Prefer argv form unless you genuinely need shell pipelines.

:::warning Shell-form trust boundary
A shell-form `run` string is author-supplied code executing with the server process's authority — `$(...)`, `&&`, `|`, and redirections are active, and only `${values}` are escaped.

- **Template** = trusted code you commit; **values** = untrusted data.
- Never write a shell template that re-evaluates an interpolated value (such as `sh -c "${x}"` or `eval ${x}`), as that defeats escaping.
- Prefer argv arrays whenever possible to eliminate the shell entirely.
:::

### Persistent commands (servers & watchers)

Set `persistent: true` for long-running processes such as dev servers or watchers. Their lifetime is tied to the **session**, not a single call:

```ts title="extensions/dev-server.ts"
tool({
  name: "app.dev",
  allow: {
    commands: {
      dev: { run: "npm run dev", persistent: true },
    },
  },
  handler: async ({ commands }) => {
    await commands.start("dev");            // { name, pid }; idempotent if running
    const s = await commands.status("dev"); // { running, pid, exitCode, uptimeMs, stdout, stderr }
    await commands.stop("dev");             // SIGKILLs the process group
    return s;
  },
});
```

- Mixing one-shot `run` with `persistent: true` (or `start` / `status` / `stop` with one-shot specs) throws.
- Persistent processes survive script-VM rebuilds (timeouts, OOMs, browser relaunches) and stop automatically when the session closes, idles out, or the server exits.
- `status` returns the trailing ~64 KiB of stdout and stderr from a bounded ring buffer. Each session supports up to 16 concurrent persistent processes.

## `allow.net`

`allow.net` restricts outbound HTTP made through both `request` and WHATWG `fetch` (they share one Rust HTTP core, so neither can bypass the other).

| Configuration | Behavior |
|---------------|----------|
| Empty or omitted | Outbound HTTP is unrestricted (default for backwards compatibility). |
| Non-empty list | `request` and `fetch` flip to **default-deny**, allowing only matching hosts. |

Entries match either an **exact host** (`api.acme.com`) or a **leading-wildcard suffix** (`*.acme.com`, which also matches the apex `acme.com`). Any non-matching host throws before any network I/O occurs.

The active policy follows the running handler: nested tool calls and concurrent handlers each see only their own declared `allow.net` list.

### What `allow.net` does not cover

:::warning Scope of `allow.net`
`allow.net` governs runner-side HTTP (`request` and `fetch`) only. Browser navigation via `page` and `context` is deliberately ungated so automation tools can navigate freely. Because extension handler contexts do not expose a separate filesystem handle, there is no `allow.fs` capability; use `[scripting.permissions]` in `ferridriver.toml` to restrict script filesystem access.
:::

## Auditing loaded capabilities

Call the built-in `ferridriver_extensions` MCP tool with `{ "include_schema": true }` to inspect every loaded extension, its tools, `exposeAsMcpTool` flags, timeouts, declared `allow.commands` / `allow.net` manifests, load errors, and operator policy warnings before deploying a server.
